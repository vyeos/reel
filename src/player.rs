//! The player: what is open, what it is doing, and how it answers keys and the
//! pointer. What it looks like is in [`crate::ui`].

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{prelude::*, *};

use crate::clip;
use crate::crop::{self, Aspect, Handle, Rect, Region};
use crate::engine::{self, Command, CommandSender, Engine, Snapshot, Status};
use crate::family::panel::{Closed, Page, Settings};
use crate::frame::{frame_path, with_png_extension, write_png};
use crate::keys;
use crate::prefs::Playback;
use crate::theme;
use crate::times::{at_most, format_exact};

pub(crate) const SPEEDS: [f64; 9] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0];
pub(crate) const VOLUME_STEP: f64 = 0.05;
/// How long the pointer rests before the controls hide.
const CHROME_HIDE_AFTER: Duration = Duration::from_millis(2200);
/// Once the pointer has left the window. Not at once: Windows also says it
/// left when it moves onto the title bar.
const CHROME_HIDE_LEFT: Duration = Duration::from_millis(350);
#[cfg(windows)]
pub(crate) const FORMATS: &str = "MP4  MKV  MOV  WEBM  AVI  WMV  M4V  MP3  FLAC";
#[cfg(target_os = "macos")]
pub(crate) const FORMATS: &str = "MP4  MOV  M4V  MP3  M4A  WAV  FLAC";
#[cfg(target_os = "linux")]
pub(crate) const FORMATS: &str = "MP4  MKV  MOV  WEBM  AVI  OGG  MP3  FLAC";

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Drag {
    Seek,
    Volume,
    ClipStart,
    ClipEnd,
}

/// The marked part of the file, in seconds.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct ClipRange {
    pub(crate) start: f64,
    pub(crate) end: f64,
}

impl ClipRange {
    pub(crate) fn len(&self) -> f64 {
        self.end - self.start
    }

    pub(crate) fn valid(&self) -> bool {
        self.len() >= clip::MIN_LENGTH
    }

    /// Moves one end to `at`, pushing the other out of the way if they would cross.
    pub(crate) fn set(&mut self, end: bool, at: f64, duration: f64) {
        let at = at.clamp(0.0, duration);
        if end {
            self.end = at;
            if !self.valid() {
                self.start = 0.0;
            }
        } else {
            self.start = at;
            if !self.valid() {
                self.end = duration;
            }
        }
    }
}

pub(crate) enum ExportKind {
    Save,
    /// Replace `original` with the clip, saved as `target` (the same path unless
    /// the original's container can't be written).
    Trim { original: PathBuf, target: PathBuf },
}

pub(crate) struct Export {
    pub(crate) job: clip::Job,
    pub(crate) kind: ExportKind,
    dest: PathBuf,
}

/// A trim waiting for the user to confirm it.
pub(crate) struct TrimConfirm {
    pub(crate) headline: SharedString,
    pub(crate) detail: SharedString,
    request: clip::Request,
    pub(crate) original: PathBuf,
    target: PathBuf,
}

/// How far from a crop edge or corner (logical pixels) the pointer still grabs it.
const HANDLE_REACH: f32 = 10.;

/// Crop mode: the rectangle being drawn over the whole picture (in video
/// pixels, as shown) and how it is held.
#[derive(Clone, Copy)]
pub(crate) struct CropEdit {
    pub(crate) rect: Rect,
    pub(crate) aspect: Aspect,
    pub(crate) portrait: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum CropDrag {
    /// Moving the rectangle or one of its edges or corners.
    Resize { handle: Handle, start: Rect, from: Point<Pixels> },
    /// Drawing a new rectangle from a corner, in video pixels.
    New { anchor: (f32, f32) },
}

/// What the clip row says after an export.
pub(crate) enum ClipNote {
    Saved(PathBuf),
    Trimmed,
    Failed(SharedString),
}

pub struct Player {
    pub(crate) engine: Engine,
    pub(crate) commands: CommandSender,
    pub focus_handle: FocusHandle,

    pub(crate) title: SharedString,
    pub(crate) window_title: SharedString,
    /// The open file.
    pub(crate) source: Option<PathBuf>,
    pub(crate) snap: Snapshot,
    pub(crate) image: Option<Arc<RenderImage>>,
    /// Whether a render has drawn `image` since it came in.
    pub(crate) image_painted: bool,
    /// Frames replaced since the last render that were on screen; removed from
    /// the GPU atlas on the next render. At most one (see [`Player::let_go`]).
    pub(crate) retired: Vec<Arc<RenderImage>>,

    pub(crate) rate: f64,
    pub(crate) volume: f64,
    pub(crate) muted: bool,
    pub(crate) rotation: u16,

    pub(crate) drag: Option<Drag>,
    scrub: Option<f64>,
    pub(crate) seek_hover: Option<f32>,
    pub(crate) seek_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(crate) volume_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(crate) viewport: Rc<Cell<(u32, u32)>>,

    pub(crate) speed_menu: bool,
    /// The file-info panel under the name in the title bar.
    pub(crate) info_open: bool,
    /// The look, Reel's own settings, shortcuts and updates (shared with Still and Leaf, see [`crate::family`]).
    pub(crate) settings: Entity<Settings>,
    pub(crate) settings_open: bool,
    _settings_events: [Subscription; 3],
    /// Reel's own settings, a page of the Settings window.
    pub(crate) playback: Entity<Playback>,
    /// Clip marks; `Some` while the clip row is shown.
    pub(crate) clip: Option<ClipRange>,
    pub(crate) export: Option<Export>,
    pub(crate) trim_confirm: Option<TrimConfirm>,
    /// A trim has been written and is waiting to replace the original.
    pub(crate) replacing: bool,
    pub(crate) clip_note: Option<ClipNote>,
    /// The applied crop, kept on the picture's own orientation (see [`Region`]).
    pub(crate) crop: Option<Region>,
    pub(crate) crop_edit: Option<CropEdit>,
    pub(crate) crop_drag: Option<CropDrag>,
    pub(crate) crop_hover: Option<Handle>,
    /// Where the picture was painted last, for pointer math in crop mode.
    pub(crate) picture: Rc<Cell<Bounds<Pixels>>>,
    pub(crate) osd: Option<SharedString>,
    pub(crate) osd_gen: usize,
    osd_task: Option<Task<()>>,
    pub(crate) flash: Option<&'static str>,
    pub(crate) flash_gen: usize,
    flash_task: Option<Task<()>>,

    pub(crate) fullscreen: bool,
    /// The controls that float over the picture are shown (and in full screen
    /// the title with them).
    pub(crate) chrome_visible: bool,
    pub(crate) chrome_gen: usize,
    /// They could hide as of the last render (see [`Player::can_hide`]).
    could_hide: bool,
    /// Where the pointer was last, while it is over the window.
    pointer: Option<Point<Pixels>>,
    /// Where the controls were drawn last, and the two ends of the title in full screen.
    pub(crate) controls_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(crate) title_bounds: [Rc<Cell<Bounds<Pixels>>>; 2],
    hide_task: Option<Task<()>>,
    last_poke: Instant,

    _pump: Task<()>,
    _driver: Task<()>,
}

impl Player {
    pub fn new(initial: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let settings = cx.new(|cx| Settings::new(&crate::APP, keys::shortcuts(), cx));
        let playback = cx.new(|_| Playback::load());
        settings.update(cx, |s, cx| s.set_app_page("Playback", "play", playback.clone().into(), cx));
        let settings_events = [
            cx.subscribe(&settings, |this, _, _: &Closed, cx| {
                this.settings_open = false;
                cx.notify();
            }),
            // The title bar shows the update button.
            cx.observe(&settings, |_, _, cx| cx.notify()),
            // Tooltips name the seek step.
            cx.observe(&playback, |_, _, cx| cx.notify()),
        ];
        let (wake_tx, wake_rx) = flume::bounded::<()>(1);
        let engine = Engine::spawn(wake_tx);
        let commands = engine.sender();

        // Engine -> UI: one wakeup per new frame or state change, coalesced.
        let pump = cx.spawn(async move |this, cx| {
            while wake_rx.recv_async().await.is_ok() {
                if this.update(cx, |player, cx| player.pull(cx)).is_err() {
                    break;
                }
            }
        });

        // Backends that live on the UI thread (macOS) are driven from here, at
        // the pace they ask for. Elsewhere `pump` returns `None` at once.
        // A command cuts the wait short, so it acts at once.
        let kicked = engine.kicked();
        let driver = cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some(next)) = this.update(cx, |player, _| player.engine.pump()) else { break };
                let timer = cx.background_executor().timer(next);
                engine::first_of(timer, async { let _ = kicked.recv_async().await; }).await;
            }
        });

        let volume = 0.8;
        engine.send(Command::SetVolume(volume));

        let mut player = Self {
            engine,
            commands,
            focus_handle: cx.focus_handle(),
            title: SharedString::default(),
            window_title: SharedString::default(),
            source: None,
            snap: Snapshot::default(),
            image: None,
            image_painted: false,
            retired: Vec::new(),
            rate: 1.0,
            volume,
            muted: false,
            rotation: 0,
            drag: None,
            scrub: None,
            seek_hover: None,
            seek_bounds: Rc::default(),
            volume_bounds: Rc::default(),
            viewport: Rc::default(),
            speed_menu: false,
            info_open: false,
            settings,
            settings_open: false,
            _settings_events: settings_events,
            playback,
            clip: None,
            export: None,
            trim_confirm: None,
            replacing: false,
            clip_note: None,
            crop: None,
            crop_edit: None,
            crop_drag: None,
            crop_hover: None,
            picture: Rc::default(),
            osd: None,
            osd_gen: 0,
            osd_task: None,
            flash: None,
            flash_gen: 0,
            flash_task: None,
            fullscreen: false,
            chrome_visible: true,
            chrome_gen: 0,
            could_hide: false,
            pointer: None,
            controls_bounds: Rc::default(),
            title_bounds: Default::default(),
            hide_task: None,
            last_poke: Instant::now(),
            _pump: pump,
            _driver: driver,
        };
        if let Some(path) = initial {
            player.open(path, cx);
        }
        player
    }

    // ----- engine plumbing -------------------------------------------------

    fn pull(&mut self, cx: &mut Context<Self>) {
        let snap = self.engine.shared.state.lock().unwrap().clone();
        let frame = self.engine.take_frame();
        if let Some(frame) = frame {
            if let Some(buffer) = image::RgbaImage::from_raw(frame.width, frame.height, frame.data) {
                let image = Arc::new(RenderImage::new([image::Frame::new(buffer)]));
                self.let_go(cx);
                self.image = Some(image);
            }
        }
        if !matches!(snap.status, Status::Ready) || !snap.has_video {
            self.let_go(cx);
        }
        let finished_playing = !self.snap.ended && snap.ended;
        self.snap = snap;
        if finished_playing {
            self.reveal_chrome(cx);
        }
        cx.notify();
    }

    /// Lets go of the frame on screen. One a render drew is freed from the
    /// GPU atlas on the next render, once it is out of the scene. One no
    /// render drew (frames arriving faster than renders, or while the window
    /// is minimized and doesn't render) was never uploaded: it is freed at
    /// once, so frames can't pile up waiting for a render.
    fn let_go(&mut self, cx: &mut Context<Self>) {
        let Some(old) = self.image.take() else { return };
        if std::mem::take(&mut self.image_painted) {
            self.retired.push(old);
        } else {
            cx.drop_image(old, None);
        }
    }

    pub(crate) fn ready(&self) -> bool {
        matches!(self.snap.status, Status::Ready)
    }

    pub(crate) fn playing(&self) -> bool {
        self.ready() && !self.snap.paused && !self.snap.ended
    }

    pub(crate) fn position(&self) -> f64 {
        self.scrub.unwrap_or(self.snap.position)
    }

    /// A time in the open file, to the frame (see [`format_exact`]).
    pub(crate) fn exact(&self, seconds: f64) -> String {
        format_exact(at_most(seconds, self.snap.duration), self.snap.duration, self.snap.frame_rate)
    }

    pub fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.title = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned())
            .into();
        self.let_go(cx);
        // A trim in progress would replace the file that was open when it started:
        // opening something else calls it off. A plain save carries on.
        if let Some(export) = &self.export
            && matches!(export.kind, ExportKind::Trim { .. })
        {
            export.job.cancel();
        }
        self.source = Some(path.clone());
        self.trim_confirm = None;
        self.clip = None;
        self.clip_note = None;
        self.snap = Snapshot { status: Status::Loading, paused: true, ..Default::default() };
        self.scrub = None;
        self.drag = None;
        self.speed_menu = false;
        self.rotation = 0;
        self.crop = None;
        self.crop_edit = None;
        self.crop_drag = None;
        self.engine.send(Command::SetRotation(0));
        self.engine.send(Command::SetCrop(None));
        self.engine.send(Command::SetRate(self.rate));
        self.engine.send(Command::Open(path));
        cx.notify();
    }

    pub(crate) fn prompt_open(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                if let Some(path) = paths.into_iter().next() {
                    this.update(cx, |player, cx| player.open(path, cx)).ok();
                }
            }
        })
        .detach();
    }

    // ----- actions ---------------------------------------------------------

    pub(crate) fn toggle_play(&mut self, cx: &mut Context<Self>) {
        match self.snap.status {
            Status::Idle | Status::Error(_) => return self.prompt_open(cx),
            Status::Loading => return,
            Status::Ready => {}
        }
        if self.playing() {
            self.engine.send(Command::Pause);
            self.snap.paused = true;
            // The pause badge stays up while paused: no flash on top of it.
            self.flash = None;
            self.flash_gen += 1;
            self.reveal_chrome(cx);
        } else {
            self.engine.send(Command::Play);
            self.snap.paused = false;
            self.snap.ended = false;
            self.show_flash("play", cx);
        }
        cx.notify();
    }

    /// Seeks one step (Settings > Playback) back (`-1.0`) or forward (`1.0`).
    pub(crate) fn seek_step(&mut self, direction: f64, cx: &mut Context<Self>) {
        let step = f64::from(self.playback.read(cx).seek);
        self.seek_by(direction * step, cx);
    }

    pub(crate) fn seek_by(&mut self, delta: f64, cx: &mut Context<Self>) {
        if !self.ready() {
            return;
        }
        self.engine.send(Command::SeekBy(delta));
        let duration = self.snap.duration.max(0.0);
        self.snap.position = (self.snap.position + delta).clamp(0.0, duration);
        self.reveal_chrome(cx);
        cx.notify();
    }

    fn set_volume(&mut self, volume: f64, cx: &mut Context<Self>) {
        self.volume = volume.clamp(0.0, 1.0);
        self.engine.send(Command::SetVolume(self.volume));
        if self.muted && self.volume > 0.0 {
            self.muted = false;
            self.engine.send(Command::SetMuted(false));
        }
        cx.notify();
    }

    /// Volume, mute and speed changes show on the controls rather than in a
    /// message over the picture: bring them up if they are hidden.
    pub(crate) fn nudge_volume(&mut self, delta: f64, cx: &mut Context<Self>) {
        let target = ((self.volume + delta) * 100.0).round() / 100.0;
        self.set_volume(target, cx);
        self.reveal_chrome(cx);
    }

    pub(crate) fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.muted = !self.muted;
        self.engine.send(Command::SetMuted(self.muted));
        self.reveal_chrome(cx);
        cx.notify();
    }

    pub(crate) fn set_rate(&mut self, rate: f64, cx: &mut Context<Self>) {
        self.rate = rate;
        self.engine.send(Command::SetRate(rate));
        self.reveal_chrome(cx);
        cx.notify();
    }

    pub(crate) fn step_rate(&mut self, direction: i32, cx: &mut Context<Self>) {
        let current = SPEEDS
            .iter()
            .position(|&s| (s - self.rate).abs() < 1e-6)
            .unwrap_or(3) as i32;
        let next = (current + direction).clamp(0, SPEEDS.len() as i32 - 1) as usize;
        self.set_rate(SPEEDS[next], cx);
    }

    pub(crate) fn rotate(&mut self, degrees: u16, cx: &mut Context<Self>) {
        // A crop being drawn turns with the picture.
        let editing = self.crop_edit.map(|e| (e, Region::from_shown(e.rect, self.shown_bounds(), self.rotation)));
        self.rotation = (self.rotation + degrees) % 360;
        if let Some((mut edit, region)) = editing {
            edit.rect = region.to_shown(self.shown_bounds(), self.rotation);
            edit.portrait ^= degrees % 180 == 90;
            self.crop_edit = Some(edit);
        }
        self.engine.send(Command::SetRotation(self.rotation));
        self.show_osd(format!("Rotation  {}°", self.rotation), cx);
        cx.notify();
    }

    /// A key or button for a page of Settings: opens it there, or closes it.
    pub(crate) fn toggle_settings(&mut self, page: Page, cx: &mut Context<Self>) {
        let open = self.settings_open;
        self.settings_open = self.settings.update(cx, |s, cx| s.toggle(page, open, cx));
        self.speed_menu = false;
        self.info_open = false;
        cx.notify();
    }

    pub(crate) fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.info_open {
            self.info_open = false;
        } else if self.settings_open {
            self.settings_open = false;
        } else if self.speed_menu {
            self.speed_menu = false;
        } else if self.crop_edit.is_some() {
            self.cancel_crop(cx);
        } else if self.trim_confirm.is_some() {
            self.trim_confirm = None;
        } else if self.export.is_some() {
            self.cancel_export();
        } else if self.clip_row_shown() && !self.busy() {
            self.clip = None;
            self.clip_note = None;
        } else if window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        cx.notify();
    }

    // ----- clips -----------------------------------------------------------

    fn clip_available(&self) -> bool {
        clip::SUPPORTED && self.ready() && self.snap.duration > 0.0 && self.source.is_some()
    }

    /// An export is running, about to run (awaiting confirmation) or finishing.
    pub(crate) fn busy(&self) -> bool {
        self.export.is_some() || self.replacing || self.trim_confirm.is_some()
    }

    /// The row shows while there are marks, and also to report on an export
    /// (a trim reopens the file, which clears the marks).
    pub(crate) fn clip_row_shown(&self) -> bool {
        clip::SUPPORTED && (self.clip.is_some() || self.clip_note.is_some() || self.busy())
    }

    /// Shows the clip row (marking from the playhead to the end) or hides it.
    pub(crate) fn toggle_clip(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        if self.clip_row_shown() {
            self.clip = None;
        } else if self.clip_available() {
            let duration = self.snap.duration;
            let mut start = self.position().clamp(0.0, duration);
            if duration - start < clip::MIN_LENGTH {
                start = 0.0;
            }
            self.clip = Some(ClipRange { start, end: duration });
        }
        self.clip_note = None;
        cx.notify();
    }

    pub(crate) fn mark(&mut self, end: bool, cx: &mut Context<Self>) {
        if !self.clip_available() || self.busy() {
            return;
        }
        let duration = self.snap.duration;
        let at = self.position();
        let mut range = self.clip.unwrap_or(ClipRange { start: 0.0, end: duration });
        range.set(end, at, duration);
        self.clip = Some(range);
        self.clip_note = None;
        // The clip row shows the new mark.
        self.reveal_chrome(cx);
        cx.notify();
    }

    /// The marks, when they make a clip that can be exported right now.
    pub(crate) fn exportable(&self) -> Option<ClipRange> {
        // Not while a crop is being drawn: apply or cancel it first.
        self.clip.filter(|r| r.valid() && self.clip_available() && !self.busy() && self.crop_edit.is_none())
    }

    pub(crate) fn save_clip(&mut self, cx: &mut Context<Self>) {
        let (Some(range), Some(source)) = (self.exportable(), self.source.clone()) else { return };
        let has_video = self.snap.has_video;
        // The clip is saved turned and cropped the way it is shown.
        let rotation = self.rotation;
        let crop = self.crop;
        let mode = clip::Mode::Exact;
        let suggested = clip::suggested_path(&source, has_video, mode);
        let dir = suggested.parent().map(Path::to_path_buf).unwrap_or_default();
        let name = suggested.file_name().map(|n| n.to_string_lossy().into_owned());
        let answer = cx.prompt_for_new_path(&dir, name.as_deref());
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = answer.await else { return };
            let dest = clip::with_clip_extension(path, &source, has_video, mode);
            let request = clip::Request { source, dest, start: range.start, end: range.end, rotation, crop, mode };
            this.update(cx, |player, cx| player.start_export(request, ExportKind::Save, cx)).ok();
        })
        .detach();
    }

    /// Asks before trimming, in a dialog (see `render_trim_confirm`).
    pub(crate) fn trim_file(&mut self, cx: &mut Context<Self>) {
        let (Some(range), Some(source)) = (self.exportable(), self.source.clone()) else { return };
        let has_video = self.snap.has_video;
        let mode = clip::Mode::Exact;
        let target = clip::trimmed_path(&source, has_video, mode);
        let file_name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let name = file_name(&source);
        if target != source && target.exists() {
            self.clip_note = Some(ClipNote::Failed(
                format!("Trimming would save {}, which already exists. Use Save clip instead.", file_name(&target)).into(),
            ));
            cx.notify();
            return;
        }

        let span = format!("{} to {}", self.exact(range.start), self.exact(range.end));
        let turned = if has_video && self.rotation != 0 {
            format!(" The picture is saved turned {}°, as shown.", self.rotation)
        } else {
            String::new()
        };
        let detail = if target == source {
            format!("Only {span} is kept; the rest is removed from the file.{turned} This can't be undone.")
        } else {
            format!(
                "Only {span} is kept, saved as {}, and {name} is deleted.{turned} This can't be undone.",
                file_name(&target)
            )
        };
        self.settings_open = false;
        self.speed_menu = false;
        self.trim_confirm = Some(TrimConfirm {
            headline: format!("Trim {name}?").into(),
            detail: detail.into(),
            request: clip::Request {
                source: source.clone(),
                dest: clip::trim_scratch_path(&source, has_video, mode),
                start: range.start,
                end: range.end,
                rotation: self.rotation,
                crop: self.crop,
                mode,
            },
            original: source,
            target,
        });
        cx.notify();
    }

    pub(crate) fn confirm_trim(&mut self, cx: &mut Context<Self>) {
        if let Some(confirm) = self.trim_confirm.take() {
            let kind = ExportKind::Trim { original: confirm.original, target: confirm.target };
            self.start_export(confirm.request, kind, cx);
        }
    }

    pub(crate) fn cancel_trim(&mut self, cx: &mut Context<Self>) {
        if self.trim_confirm.take().is_some() {
            cx.notify();
        }
    }

    fn start_export(&mut self, request: clip::Request, kind: ExportKind, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.clip_note = None;
        let dest = request.dest.clone();
        self.export = Some(Export { job: clip::start(request), kind, dest });
        // The job runs on its own thread; check on it a few times a second.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(80)).await;
                if this.update(cx, |player, cx| player.poll_export(cx)).unwrap_or(true) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn cancel_export(&mut self) {
        if let Some(export) = &self.export {
            export.job.cancel();
        }
    }

    /// Returns true once the export has finished.
    fn poll_export(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(outcome) = self.export.as_ref().map(|e| e.job.poll()) else { return true };
        cx.notify();
        let Some(outcome) = outcome else { return false };
        let export = self.export.take().unwrap();
        match outcome {
            clip::Outcome::Done(_) => match export.kind {
                ExportKind::Save => {
                    self.clip_note = Some(ClipNote::Saved(export.dest));
                    self.show_osd("Clip saved", cx);
                }
                ExportKind::Trim { original, target } => self.replace_with_trim(export.dest, original, target, cx),
            },
            clip::Outcome::Cancelled => self.show_osd("Cancelled", cx),
            clip::Outcome::Failed(message) => self.clip_note = Some(ClipNote::Failed(message.into())),
        }
        true
    }

    /// Swaps the trimmed copy in for the original. The player has to let go of
    /// the file first, which takes a moment, so the move is retried briefly.
    fn replace_with_trim(&mut self, trimmed: PathBuf, original: PathBuf, target: PathBuf, cx: &mut Context<Self>) {
        self.replacing = true;
        self.engine.send(Command::Release);
        cx.spawn(async move |this, cx| {
            let mut result = Ok(());
            for _ in 0..40 {
                result = std::fs::rename(&trimmed, &target);
                if result.is_ok() {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(75)).await;
            }
            let result = result
                .map_err(|err| {
                    format!("Couldn't replace the original ({err}). The trimmed copy is at {}.", trimmed.display())
                })
                .and_then(|()| {
                    if target != original {
                        std::fs::remove_file(&original).map_err(|err| {
                            format!("Saved the trimmed file, but couldn't delete the original ({err}).")
                        })
                    } else {
                        Ok(())
                    }
                });
            this.update(cx, |player, cx| {
                player.replacing = false;
                let reopen = if result.is_ok() || !original.exists() { target } else { original };
                player.open(reopen, cx);
                // The marks start fresh on the new file; the row stays up with the outcome.
                player.clip_note = Some(match result {
                    Ok(()) => ClipNote::Trimmed,
                    Err(message) => ClipNote::Failed(message.into()),
                });
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    // ----- crop ------------------------------------------------------------

    pub(crate) fn crop_available(&self) -> bool {
        crop::SUPPORTED && self.ready() && self.snap.has_video && self.snap.video_size.0 > 0
    }

    /// The whole picture as shown (turned, not cropped), in video pixels.
    pub(crate) fn shown_bounds(&self) -> (f32, f32) {
        let (w, h) = (self.snap.video_size.0.max(1) as f32, self.snap.video_size.1.max(1) as f32);
        if self.rotation % 180 == 90 { (h, w) } else { (w, h) }
    }

    /// Crop mode, as in Still: the whole picture shows with the crop drawn over
    /// it, to move, resize or draw anew. Playback carries on underneath.
    pub(crate) fn toggle_crop(&mut self, cx: &mut Context<Self>) {
        if self.crop_edit.is_some() {
            return self.cancel_crop(cx);
        }
        if !self.crop_available() || self.trim_confirm.is_some() {
            return;
        }
        let bounds = self.shown_bounds();
        let rect = self.crop.map_or(Rect::full(bounds), |r| r.to_shown(bounds, self.rotation));
        self.crop_edit = Some(CropEdit { rect, aspect: Aspect::Free, portrait: bounds.1 > bounds.0 });
        self.crop_drag = None;
        self.crop_hover = None;
        self.settings_open = false;
        self.speed_menu = false;
        self.engine.send(Command::SetCrop(None));
        self.reveal_chrome(cx);
        cx.notify();
    }

    /// Leaves crop mode, keeping the crop there was before.
    pub(crate) fn cancel_crop(&mut self, cx: &mut Context<Self>) {
        if self.crop_edit.take().is_some() {
            self.crop_drag = None;
            self.engine.send(Command::SetCrop(self.crop));
            cx.notify();
        }
    }

    pub(crate) fn apply_crop(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.crop_edit.take() else { return };
        self.crop_drag = None;
        let region = Region::from_shown(edit.rect, self.shown_bounds(), self.rotation);
        self.crop = (!region.is_full()).then_some(region);
        self.engine.send(Command::SetCrop(self.crop));
        cx.notify();
    }

    /// Back to the whole picture, free of any aspect ratio.
    pub(crate) fn reset_crop(&mut self, cx: &mut Context<Self>) {
        let bounds = self.shown_bounds();
        if let Some(edit) = self.crop_edit.as_mut() {
            edit.rect = Rect::full(bounds);
            edit.aspect = Aspect::Free;
            cx.notify();
        }
    }

    pub(crate) fn set_aspect(&mut self, aspect: Aspect, portrait: bool, cx: &mut Context<Self>) {
        let bounds = self.shown_bounds();
        let Some(edit) = self.crop_edit.as_mut() else { return };
        edit.aspect = aspect;
        edit.portrait = portrait;
        if let Some(ratio) = aspect.ratio(portrait, bounds) {
            edit.rect = crop::fit(ratio, edit.rect, bounds);
        }
        cx.notify();
    }

    pub(crate) fn cycle_aspect(&mut self, cx: &mut Context<Self>) {
        if let Some(edit) = self.crop_edit {
            self.set_aspect(edit.aspect.next(), edit.portrait, cx);
        }
    }

    pub(crate) fn swap_aspect(&mut self, cx: &mut Context<Self>) {
        if let Some(edit) = self.crop_edit.filter(|e| !matches!(e.aspect, Aspect::Free | Aspect::Square)) {
            self.set_aspect(edit.aspect, !edit.portrait, cx);
        }
    }

    /// A press on the picture in crop mode grabs the crop (or an edge or corner
    /// of it), or starts a new one. A double click inside applies it.
    pub(crate) fn crop_press(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some(edit) = self.crop_edit else { return };
        let (picture, bounds) = (self.picture.get(), self.shown_bounds());
        let handle = crop::hit(crop_to_screen(edit.rect, picture, bounds), to_f32(event.position), HANDLE_REACH);
        if event.click_count == 2 && handle == Some(Handle::Move) {
            return self.apply_crop(cx);
        }
        self.crop_drag = Some(match handle {
            Some(handle) => CropDrag::Resize { handle, start: edit.rect, from: event.position },
            None => CropDrag::New { anchor: screen_to_image(event.position, picture, bounds) },
        });
        cx.notify();
    }

    fn crop_pointer(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(edit) = self.crop_edit else { return };
        let (picture, bounds) = (self.picture.get(), self.shown_bounds());
        let ratio = edit.aspect.ratio(edit.portrait, bounds);
        // Video pixels per screen pixel.
        let per_px = bounds.0 / f32::from(picture.size.width).max(1.);
        let rect = match self.crop_drag {
            Some(CropDrag::Resize { handle, start, from }) => {
                let delta = position - from;
                crop::drag(start, handle, (f32::from(delta.x) * per_px, f32::from(delta.y) * per_px), ratio, bounds)
            }
            Some(CropDrag::New { anchor }) => {
                let to = screen_to_image(position, picture, bounds);
                // Ignore the first pixels of travel so a click doesn't collapse the crop.
                let reach = 4. * per_px;
                if (to.0 - anchor.0).abs() < reach && (to.1 - anchor.1).abs() < reach {
                    return;
                }
                crop::from_corners(anchor, to, ratio, bounds)
            }
            None => {
                let hover = crop::hit(crop_to_screen(edit.rect, picture, bounds), to_f32(position), HANDLE_REACH);
                if hover != self.crop_hover {
                    self.crop_hover = hover;
                    cx.notify();
                }
                return;
            }
        };
        if rect != edit.rect {
            self.crop_edit = Some(CropEdit { rect, ..edit });
            cx.notify();
        }
    }

    // ----- frames ----------------------------------------------------------

    pub(crate) fn frame_available(&self) -> bool {
        self.ready() && self.snap.has_video && self.source.is_some()
    }

    /// Saves the frame on screen as a PNG. The frame is taken at the moment of
    /// asking, at the video's own size where the engine can provide it, and
    /// turned the way it is shown; then the save dialog asks where.
    pub(crate) fn save_frame(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.source.clone().filter(|_| self.frame_available()) else { return };
        let (reply, answer) = flume::bounded(1);
        self.engine.send(Command::Capture(reply));
        let shown = self.image.clone();
        let suggested = frame_path(&source, &self.exact(self.position()));
        let dir = suggested.parent().map(Path::to_path_buf).unwrap_or_default();
        let name = suggested.file_name().map(|n| n.to_string_lossy().into_owned());

        cx.spawn(async move |this, cx| {
            // Full size from the engine, or else the (smaller) frame on screen.
            let pixels = match answer.recv_async().await {
                Ok(frame) => Some((frame.width, frame.height, frame.data)),
                Err(_) => shown.and_then(|image| {
                    let size = image.size(0);
                    let bytes = image.as_bytes(0)?.to_vec();
                    Some((size.width.0 as u32, size.height.0 as u32, bytes))
                }),
            };
            let Some((width, height, bgra)) = pixels else {
                this.update(cx, |player, cx| player.show_osd("No frame to save yet", cx)).ok();
                return;
            };
            let Ok(prompt) = this.update(cx, |_, cx| cx.prompt_for_new_path(&dir, name.as_deref())) else { return };
            let Ok(Ok(Some(path))) = prompt.await else { return };
            let path = with_png_extension(path);
            let written = path.clone();
            let result = cx.background_executor().spawn(async move { write_png(&written, width, height, bgra) }).await;
            this.update(cx, |player, cx| match result {
                Ok(()) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    player.show_osd(format!("Saved {name}"), cx);
                }
                Err(message) => player.show_osd(message, cx),
            })
            .ok();
        })
        .detach();
    }

    // ----- transient feedback ----------------------------------------------

    fn show_osd(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.osd = Some(text.into());
        self.osd_gen += 1;
        let generation = self.osd_gen;
        self.osd_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1200)).await;
            this.update(cx, |player, cx| {
                if player.osd_gen == generation {
                    player.osd = None;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn show_flash(&mut self, icon: &'static str, cx: &mut Context<Self>) {
        self.flash = Some(icon);
        self.flash_gen += 1;
        let generation = self.flash_gen;
        self.flash_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(600)).await;
            this.update(cx, |player, cx| {
                if player.flash_gen == generation {
                    player.flash = None;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// The controls float over the picture, and so can hide: islands, or full screen.
    pub(crate) fn floating(&self) -> bool {
        self.fullscreen || theme::islands()
    }

    /// Nothing needs the controls: they may hide once the pointer rests. Not
    /// in a window that only plays sound, where they cover nothing.
    fn can_hide(&self) -> bool {
        self.floating()
            && self.playing()
            && (self.fullscreen || self.snap.has_video)
            && !self.info_open
            && !self.speed_menu
            && !self.settings_open
            && !self.busy()
            && self.crop_edit.is_none()
            && self.drag.is_none()
            && !self.pointer.is_some_and(|at| self.over_chrome(at))
    }

    fn over_chrome(&self, at: Point<Pixels>) -> bool {
        self.controls_bounds.get().contains(&at)
            || self.fullscreen && self.title_bounds.iter().any(|b| b.get().contains(&at))
    }

    /// Shows the floating controls and restarts the hide countdown.
    fn reveal_chrome(&mut self, cx: &mut Context<Self>) {
        if !self.floating() {
            return;
        }
        if !self.chrome_visible {
            self.chrome_visible = true;
            self.chrome_gen += 1;
            cx.notify();
        }
        self.hide_after(CHROME_HIDE_AFTER, cx);
    }

    fn hide_after(&mut self, rest: Duration, cx: &mut Context<Self>) {
        self.last_poke = Instant::now();
        self.hide_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(rest).await;
            this.update(cx, |player, cx| {
                if player.can_hide() && player.chrome_visible {
                    player.chrome_visible = false;
                    player.chrome_gen += 1;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Once per render: brings hidden controls back when something needs them
    /// (a pause, the end, an error, crop mode, a menu), and starts the
    /// countdown when nothing does any more.
    pub(crate) fn keep_chrome(&mut self, window: &Window, cx: &mut Context<Self>) {
        let fullscreen = window.is_fullscreen();
        if fullscreen != self.fullscreen {
            self.fullscreen = fullscreen;
            self.chrome_visible = true;
            self.chrome_gen += 1;
            self.could_hide = false;
        }
        let left = self.pointer.is_some() && !window.is_window_hovered();
        if left {
            self.pointer = None;
        }
        let can_hide = self.can_hide();
        if !can_hide && !self.chrome_visible {
            self.chrome_visible = true;
            self.chrome_gen += 1;
        }
        if can_hide && self.chrome_visible {
            if left && !fullscreen {
                self.hide_after(CHROME_HIDE_LEFT, cx);
            } else if !self.could_hide {
                self.hide_after(CHROME_HIDE_AFTER, cx);
            }
        }
        self.could_hide = can_hide;
    }

    // ----- pointer ---------------------------------------------------------

    pub(crate) fn fraction_in(bounds: Bounds<Pixels>, x: Pixels) -> f64 {
        let width = f32::from(bounds.size.width);
        if width <= 0.0 {
            return 0.0;
        }
        (f32::from(x - bounds.origin.x) / width).clamp(0.0, 1.0) as f64
    }

    pub(crate) fn begin_drag(&mut self, drag: Drag, x: Pixels, cx: &mut Context<Self>) {
        self.drag = Some(drag);
        self.update_drag(x, cx);
    }

    /// A press on the seek bar grabs a clip mark when it lands on one, and seeks otherwise.
    pub(crate) fn press_seek_bar(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let bounds = self.seek_bounds.get();
        let duration = self.snap.duration;
        let grabbed = self.clip.filter(|_| duration > 0.0 && !self.busy()).and_then(|range| {
            let at = |t: f64| bounds.origin.x + bounds.size.width * (t / duration) as f32;
            let distance = |t: f64| (f32::from(x - at(t))).abs();
            let (to_start, to_end) = (distance(range.start), distance(range.end));
            const REACH: f32 = 6.0;
            match (to_start <= REACH, to_end <= REACH) {
                (true, true) if to_end < to_start || x > at(range.end) => Some(Drag::ClipEnd),
                (true, _) => Some(Drag::ClipStart),
                (false, true) => Some(Drag::ClipEnd),
                (false, false) => None,
            }
        });
        self.begin_drag(grabbed.unwrap_or(Drag::Seek), x, cx);
    }

    fn update_drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        match self.drag {
            Some(Drag::Seek) if self.ready() && self.snap.duration > 0.0 => {
                let to = Self::fraction_in(self.seek_bounds.get(), x) * self.snap.duration;
                self.scrub = Some(to);
                self.engine.send(Command::Seek { to, fast: true });
                cx.notify();
            }
            Some(drag @ (Drag::ClipStart | Drag::ClipEnd)) if self.ready() && self.snap.duration > 0.0 => {
                let Some(range) = self.clip.as_mut() else { return };
                let duration = self.snap.duration;
                let at = Self::fraction_in(self.seek_bounds.get(), x) * duration;
                // A dragged mark stops short of the other one instead of pushing it.
                let to = if drag == Drag::ClipStart {
                    range.start = at.min(range.end - clip::MIN_LENGTH).max(0.0);
                    range.start
                } else {
                    range.end = at.max(range.start + clip::MIN_LENGTH).min(duration);
                    range.end
                };
                self.clip_note = None;
                // Show the frame under the mark while it moves.
                self.scrub = Some(to);
                self.engine.send(Command::Seek { to, fast: true });
                cx.notify();
            }
            Some(Drag::Volume) => {
                let volume = Self::fraction_in(self.volume_bounds.get(), x);
                self.set_volume(volume, cx);
            }
            _ => {}
        }
    }

    pub(crate) fn end_drag(&mut self, cx: &mut Context<Self>) {
        if matches!(self.drag.take(), Some(Drag::Seek | Drag::ClipStart | Drag::ClipEnd))
            && let Some(to) = self.scrub.take()
        {
            self.engine.send(Command::Seek { to, fast: false });
            self.snap.position = to;
            self.snap.ended = false;
        }
        cx.notify();
    }

    pub(crate) fn pointer_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        // Windows sends moves for a pointer that rests, when something on screen changes.
        if self.pointer == Some(event.position) {
            return;
        }
        if self.drag.is_some() {
            self.update_drag(event.position.x, cx);
        }
        if self.crop_edit.is_some() {
            self.crop_pointer(event.position, cx);
        }
        let entered = self.pointer.replace(event.position).is_none();
        if entered || !self.chrome_visible || self.last_poke.elapsed() > Duration::from_millis(250) {
            self.reveal_chrome(cx);
        }
    }
}

fn to_f32(p: Point<Pixels>) -> (f32, f32) {
    (f32::from(p.x), f32::from(p.y))
}

/// A crop rectangle in video pixels, placed over the picture's on-screen rect.
pub(crate) fn crop_to_screen(rect: Rect, picture: Bounds<Pixels>, bounds: (f32, f32)) -> Rect {
    let scale = f32::from(picture.size.width) / bounds.0.max(1.);
    Rect::new(
        f32::from(picture.origin.x) + rect.x * scale,
        f32::from(picture.origin.y) + rect.y * scale,
        rect.w * scale,
        rect.h * scale,
    )
}

/// A screen point in video pixels, clamped to the picture.
fn screen_to_image(point: Point<Pixels>, picture: Bounds<Pixels>, bounds: (f32, f32)) -> (f32, f32) {
    let scale = bounds.0 / f32::from(picture.size.width).max(1.);
    let x = (f32::from(point.x - picture.origin.x) * scale).clamp(0., bounds.0);
    let y = (f32::from(point.y - picture.origin.y) * scale).clamp(0., bounds.1);
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::ClipRange;

    #[test]
    fn marks_never_cross() {
        let mut range = ClipRange { start: 5.0, end: 10.0 };
        range.set(false, 12.0, 20.0);
        assert_eq!(range, ClipRange { start: 12.0, end: 20.0 }, "a start past the end moves the end to the finish");
        range.set(true, 4.0, 20.0);
        assert_eq!(range, ClipRange { start: 0.0, end: 4.0 }, "an end before the start moves the start to zero");
        range.set(true, 30.0, 20.0);
        assert_eq!(range.end, 20.0, "marks stay inside the file");
        assert!(range.valid());
        assert!(!ClipRange { start: 1.0, end: 1.05 }.valid());
    }
}
