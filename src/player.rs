use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{prelude::*, *};

use crate::assets::MARKS;
use crate::clip;
use crate::info;
use crate::crop::{self, Aspect, Handle, Rect, Region};
use crate::engine::{Command, CommandSender, Engine, Snapshot, Status};
use crate::family::{
    self,
    panel::{Closed, Settings},
};
use crate::prefs::Playback;
use crate::theme::{self, MONO_FONT, UI_FONT};

actions!(
    player,
    [
        Open,
        TogglePlay,
        SeekBack,
        SeekForward,
        VolumeUp,
        VolumeDown,
        ToggleMute,
        ToggleFullscreen,
        Escape,
        SpeedUp,
        SpeedDown,
        SpeedReset,
        RotateCw,
        RotateCcw,
        FrameStep,
        FrameBack,
        Restart,
        ToggleHelp,
        ToggleSettings,
        Quit,
        ToggleClip,
        MarkStart,
        MarkEnd,
        SaveClip,
        TrimFile,
        Confirm,
        SaveFrame,
        ToggleCrop,
        ApplyCrop,
        CycleAspect,
        SwapAspect,
    ]
);

const SPEEDS: [f64; 9] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0];
const VOLUME_STEP: f64 = 0.05;
const CHROME_HIDE_AFTER: Duration = Duration::from_millis(2200);
#[cfg(windows)]
const FORMATS: &str = "MP4  MKV  MOV  WEBM  AVI  WMV  M4V  MP3  FLAC";
#[cfg(target_os = "macos")]
const FORMATS: &str = "MP4  MOV  M4V  MP3  M4A  WAV  FLAC";
#[cfg(target_os = "linux")]
const FORMATS: &str = "MP4  MKV  MOV  WEBM  AVI  OGG  MP3  FLAC";

const OPEN_KEYS: &str = if cfg!(target_os = "macos") { "Cmd O" } else { "Ctrl O" };
const SAVE_KEYS: &str = if cfg!(target_os = "macos") { "Cmd S" } else { "Ctrl S" };
const TRIM_KEYS: &str = if cfg!(target_os = "macos") { "Cmd T" } else { "Ctrl T" };
const SETTINGS_KEYS: &str = if cfg!(target_os = "macos") { "Cmd ," } else { "Ctrl ," };

/// (key, description) pairs shown in the shortcuts panel, grouped.
const SHORTCUTS: &[(&str, &[(&str, &str)])] = &[
    (
        "Playback",
        &[
            ("Space / K", "Play or pause"),
            ("Left / Right", "Seek (step in Settings)"),
            (". / ,", "Next / previous frame"),
            ("Home", "Back to start"),
        ],
    ),
    (
        "Audio and speed",
        &[
            ("Up / Down", "Volume"),
            ("M", "Mute"),
            ("] / [", "Faster / slower"),
            ("Backspace", "Normal speed"),
        ],
    ),
    (
        "View",
        &[
            ("F / F11", "Full screen"),
            ("R / Shift R", "Rotate"),
            ("Shift S", "Save frame as image"),
            (OPEN_KEYS, "Open file"),
            ("?", "This panel"),
            (SETTINGS_KEYS, "Settings"),
        ],
    ),
    (
        "Clip",
        &[
            ("C", "Show clip marks"),
            ("I / O", "Mark start / end"),
            (SAVE_KEYS, "Save clip as new file"),
            (TRIM_KEYS, "Trim file to clip"),
        ],
    ),
    (
        "Crop",
        &[
            ("Shift C", "Crop the picture"),
            ("A / X", "Aspect ratio / turn it"),
            ("Enter / Esc", "Apply / cancel"),
        ],
    ),
];

pub fn bind_keys(cx: &mut App) {
    let ctx = Some("Player");
    cx.bind_keys([
        KeyBinding::new("space", TogglePlay, ctx),
        KeyBinding::new("k", TogglePlay, ctx),
        KeyBinding::new("left", SeekBack, ctx),
        KeyBinding::new("right", SeekForward, ctx),
        KeyBinding::new("up", VolumeUp, ctx),
        KeyBinding::new("down", VolumeDown, ctx),
        KeyBinding::new("m", ToggleMute, ctx),
        KeyBinding::new("f", ToggleFullscreen, ctx),
        KeyBinding::new("f11", ToggleFullscreen, ctx),
        KeyBinding::new("escape", Escape, ctx),
        KeyBinding::new("]", SpeedUp, ctx),
        KeyBinding::new("[", SpeedDown, ctx),
        KeyBinding::new("backspace", SpeedReset, ctx),
        KeyBinding::new("r", RotateCw, ctx),
        KeyBinding::new("shift-r", RotateCcw, ctx),
        KeyBinding::new(".", FrameStep, ctx),
        KeyBinding::new(",", FrameBack, ctx),
        KeyBinding::new("home", Restart, ctx),
        KeyBinding::new("secondary-o", Open, ctx),
        KeyBinding::new("shift-/", ToggleHelp, ctx),
        KeyBinding::new("?", ToggleHelp, ctx),
        KeyBinding::new("secondary-,", ToggleSettings, ctx),
        KeyBinding::new("c", ToggleClip, ctx),
        KeyBinding::new("i", MarkStart, ctx),
        KeyBinding::new("o", MarkEnd, ctx),
        KeyBinding::new("secondary-s", SaveClip, ctx),
        KeyBinding::new("secondary-t", TrimFile, ctx),
        KeyBinding::new("enter", Confirm, ctx),
        KeyBinding::new("shift-s", SaveFrame, ctx),
        KeyBinding::new("shift-c", ToggleCrop, ctx),
        // While cropping (the same keys as Still's crop).
        KeyBinding::new("enter", ApplyCrop, Some("Crop")),
        KeyBinding::new("a", CycleAspect, Some("Crop")),
        KeyBinding::new("x", SwapAspect, Some("Crop")),
        KeyBinding::new("secondary-q", Quit, None),
        KeyBinding::new("secondary-w", Quit, None),
    ]);
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Seek,
    Volume,
    ClipStart,
    ClipEnd,
}

/// The marked part of the file, in seconds.
#[derive(Clone, Copy, PartialEq, Debug)]
struct ClipRange {
    start: f64,
    end: f64,
}

impl ClipRange {
    fn len(&self) -> f64 {
        self.end - self.start
    }

    fn valid(&self) -> bool {
        self.len() >= clip::MIN_LENGTH
    }

    /// Moves one end to `at`, pushing the other out of the way if they would cross.
    fn set(&mut self, end: bool, at: f64, duration: f64) {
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

enum ExportKind {
    Save,
    /// Replace `original` with the clip, saved as `target` (the same path unless
    /// the original's container can't be written).
    Trim { original: PathBuf, target: PathBuf },
}

struct Export {
    job: clip::Job,
    kind: ExportKind,
    dest: PathBuf,
}

/// A trim waiting for the user to confirm it.
struct TrimConfirm {
    headline: SharedString,
    detail: SharedString,
    request: clip::Request,
    original: PathBuf,
    target: PathBuf,
}

/// How far from a crop edge or corner (logical pixels) the pointer still grabs it.
const HANDLE_REACH: f32 = 10.;
/// Space around the picture in crop mode, so handles at its edges stay reachable.
const CROP_INSET: f32 = 28.;

/// Crop mode: the rectangle being drawn over the whole picture (in video
/// pixels, as shown) and how it is held.
#[derive(Clone, Copy)]
struct CropEdit {
    rect: Rect,
    aspect: Aspect,
    portrait: bool,
}

#[derive(Clone, Copy)]
enum CropDrag {
    /// Moving the rectangle or one of its edges or corners.
    Resize { handle: Handle, start: Rect, from: Point<Pixels> },
    /// Drawing a new rectangle from a corner, in video pixels.
    New { anchor: (f32, f32) },
}

/// What the clip bar says after an export.
enum ClipNote {
    Saved(PathBuf),
    Trimmed,
    Failed(SharedString),
}

pub struct Player {
    engine: Engine,
    commands: CommandSender,
    pub focus_handle: FocusHandle,

    title: SharedString,
    window_title: SharedString,
    /// The open file.
    source: Option<PathBuf>,
    snap: Snapshot,
    image: Option<Arc<RenderImage>>,
    /// Whether a render has drawn `image` since it came in.
    image_painted: bool,
    /// Frames replaced since the last render that were on screen; removed from
    /// the GPU atlas on the next render. At most one (see [`Player::let_go`]).
    retired: Vec<Arc<RenderImage>>,

    rate: f64,
    volume: f64,
    muted: bool,
    rotation: u16,

    drag: Option<Drag>,
    scrub: Option<f64>,
    seek_hover: Option<f32>,
    seek_bounds: Rc<Cell<Bounds<Pixels>>>,
    volume_bounds: Rc<Cell<Bounds<Pixels>>>,
    viewport: Rc<Cell<(u32, u32)>>,

    speed_menu: bool,
    /// The file-info panel under the name in the title bar.
    info_open: bool,
    help: bool,
    /// Theme, updates and Reel's own settings (shared with Still and Leaf, see [`crate::family`]).
    settings: Entity<Settings>,
    settings_open: bool,
    _settings_events: [Subscription; 3],
    /// Reel's own settings, shown inside the Settings panel.
    playback: Entity<Playback>,
    /// Clip marks; `Some` while the clip bar is shown.
    clip: Option<ClipRange>,
    export: Option<Export>,
    trim_confirm: Option<TrimConfirm>,
    /// A trim has been written and is waiting to replace the original.
    replacing: bool,
    clip_note: Option<ClipNote>,
    /// The applied crop, kept on the picture's own orientation (see [`Region`]).
    crop: Option<Region>,
    crop_edit: Option<CropEdit>,
    crop_drag: Option<CropDrag>,
    crop_hover: Option<Handle>,
    /// Where the picture was painted last, for pointer math in crop mode.
    picture: Rc<Cell<Bounds<Pixels>>>,
    osd: Option<SharedString>,
    osd_gen: usize,
    osd_task: Option<Task<()>>,
    flash: Option<&'static str>,
    flash_gen: usize,
    flash_task: Option<Task<()>>,

    fullscreen: bool,
    chrome_visible: bool,
    chrome_gen: usize,
    controls_hovered: bool,
    hide_task: Option<Task<()>>,
    last_poke: Instant,

    _pump: Task<()>,
    _driver: Task<()>,
}

impl Player {
    pub fn new(initial: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let settings = cx.new(|cx| Settings::new(&crate::APP, cx));
        let playback = cx.new(|_| Playback::load());
        settings.update(cx, |s, cx| s.set_app_section(playback.clone().into(), cx));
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
        let driver = cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some(next)) = this.update(cx, |player, _| player.engine.pump()) else { break };
                cx.background_executor().timer(next).await;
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
            help: false,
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
            controls_hovered: false,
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
        let frame = self.engine.shared.frame.lock().unwrap().take();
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

    fn ready(&self) -> bool {
        matches!(self.snap.status, Status::Ready)
    }

    fn playing(&self) -> bool {
        self.ready() && !self.snap.paused && !self.snap.ended
    }

    fn position(&self) -> f64 {
        self.scrub.unwrap_or(self.snap.position)
    }

    /// A time in the open file, to the frame (see [`format_exact`]).
    fn exact(&self, seconds: f64) -> String {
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
        self.help = false;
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

    fn prompt_open(&mut self, cx: &mut Context<Self>) {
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

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        match self.snap.status {
            Status::Idle | Status::Error(_) => return self.prompt_open(cx),
            Status::Loading => return,
            Status::Ready => {}
        }
        if self.playing() {
            self.engine.send(Command::Pause);
            self.snap.paused = true;
            // The pause badge stays up while paused (see `render_paused`): no flash on top of it.
            self.flash = None;
            self.flash_gen += 1;
            self.reveal_chrome(cx);
        } else {
            self.engine.send(Command::Play);
            self.snap.paused = false;
            self.snap.ended = false;
            self.show_flash("play", cx);
            self.schedule_hide(cx);
        }
        cx.notify();
    }

    /// Seeks one step (Settings > Playback) back (`-1.0`) or forward (`1.0`).
    fn seek_step(&mut self, direction: f64, cx: &mut Context<Self>) {
        let step = f64::from(self.playback.read(cx).seek);
        self.seek_by(direction * step, cx);
    }

    fn seek_by(&mut self, delta: f64, cx: &mut Context<Self>) {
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

    /// Volume, mute and speed changes show on the control bar rather than in a
    /// message over the picture: in full screen, bring the bar up to show them.
    fn nudge_volume(&mut self, delta: f64, cx: &mut Context<Self>) {
        let target = ((self.volume + delta) * 100.0).round() / 100.0;
        self.set_volume(target, cx);
        self.reveal_chrome(cx);
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.muted = !self.muted;
        self.engine.send(Command::SetMuted(self.muted));
        self.reveal_chrome(cx);
        cx.notify();
    }

    fn set_rate(&mut self, rate: f64, cx: &mut Context<Self>) {
        self.rate = rate;
        self.engine.send(Command::SetRate(rate));
        self.reveal_chrome(cx);
        cx.notify();
    }

    fn step_rate(&mut self, direction: i32, cx: &mut Context<Self>) {
        let current = SPEEDS
            .iter()
            .position(|&s| (s - self.rate).abs() < 1e-6)
            .unwrap_or(3) as i32;
        let next = (current + direction).clamp(0, SPEEDS.len() as i32 - 1) as usize;
        self.set_rate(SPEEDS[next], cx);
    }

    fn rotate(&mut self, degrees: u16, cx: &mut Context<Self>) {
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

    fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = !self.settings_open;
        self.help = false;
        self.speed_menu = false;
        cx.notify();
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.info_open {
            self.info_open = false;
        } else if self.help {
            self.help = false;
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
        } else if self.clip_bar_shown() && !self.busy() {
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
    fn busy(&self) -> bool {
        self.export.is_some() || self.replacing || self.trim_confirm.is_some()
    }

    /// The bar shows while there are marks, and also to report on an export
    /// (a trim reopens the file, which clears the marks).
    fn clip_bar_shown(&self) -> bool {
        clip::SUPPORTED && (self.clip.is_some() || self.clip_note.is_some() || self.busy())
    }

    /// Shows the clip bar (marking from the playhead to the end) or hides it.
    fn toggle_clip(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        if self.clip_bar_shown() {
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

    fn mark(&mut self, end: bool, cx: &mut Context<Self>) {
        if !self.clip_available() || self.busy() {
            return;
        }
        let duration = self.snap.duration;
        let at = self.position();
        let mut range = self.clip.unwrap_or(ClipRange { start: 0.0, end: duration });
        range.set(end, at, duration);
        self.clip = Some(range);
        self.clip_note = None;
        // The clip bar shows the new mark.
        self.reveal_chrome(cx);
        cx.notify();
    }

    /// The marks, when they make a clip that can be exported right now.
    fn exportable(&self) -> Option<ClipRange> {
        // Not while a crop is being drawn: apply or cancel it first.
        self.clip.filter(|r| r.valid() && self.clip_available() && !self.busy() && self.crop_edit.is_none())
    }

    fn save_clip(&mut self, cx: &mut Context<Self>) {
        let (Some(range), Some(source)) = (self.exportable(), self.source.clone()) else { return };
        let has_video = self.snap.has_video;
        // The clip is saved turned and cropped the way it is shown.
        let rotation = self.rotation;
        let crop = self.crop;
        let suggested = clip::suggested_path(&source, has_video);
        let dir = suggested.parent().map(Path::to_path_buf).unwrap_or_default();
        let name = suggested.file_name().map(|n| n.to_string_lossy().into_owned());
        let answer = cx.prompt_for_new_path(&dir, name.as_deref());
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = answer.await else { return };
            let dest = clip::with_clip_extension(path, has_video);
            let request = clip::Request { source, dest, start: range.start, end: range.end, rotation, crop };
            this.update(cx, |player, cx| player.start_export(request, ExportKind::Save, cx)).ok();
        })
        .detach();
    }

    /// Asks before trimming, in a panel over the picture (see `render_trim_confirm`).
    fn trim_file(&mut self, cx: &mut Context<Self>) {
        let (Some(range), Some(source)) = (self.exportable(), self.source.clone()) else { return };
        let has_video = self.snap.has_video;
        let target = clip::trimmed_path(&source, has_video);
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
        self.help = false;
        self.speed_menu = false;
        self.trim_confirm = Some(TrimConfirm {
            headline: format!("Trim {name}?").into(),
            detail: detail.into(),
            request: clip::Request {
                source: source.clone(),
                dest: clip::trim_scratch_path(&source, has_video),
                start: range.start,
                end: range.end,
                rotation: self.rotation,
                crop: self.crop,
            },
            original: source,
            target,
        });
        cx.notify();
    }

    fn confirm_trim(&mut self, cx: &mut Context<Self>) {
        if let Some(confirm) = self.trim_confirm.take() {
            let kind = ExportKind::Trim { original: confirm.original, target: confirm.target };
            self.start_export(confirm.request, kind, cx);
        }
    }

    fn cancel_trim(&mut self, cx: &mut Context<Self>) {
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

    fn cancel_export(&mut self) {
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
            clip::Outcome::Done => match export.kind {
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
                // The marks start fresh on the new file; the bar stays up with the outcome.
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

    fn crop_available(&self) -> bool {
        crop::SUPPORTED && self.ready() && self.snap.has_video && self.snap.video_size.0 > 0
    }

    /// The whole picture as shown (turned, not cropped), in video pixels.
    fn shown_bounds(&self) -> (f32, f32) {
        let (w, h) = (self.snap.video_size.0.max(1) as f32, self.snap.video_size.1.max(1) as f32);
        if self.rotation % 180 == 90 { (h, w) } else { (w, h) }
    }

    /// Crop mode, as in Still: the whole picture shows with the crop drawn over
    /// it, to move, resize or draw anew. Playback carries on underneath.
    fn toggle_crop(&mut self, cx: &mut Context<Self>) {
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
        self.help = false;
        self.speed_menu = false;
        self.engine.send(Command::SetCrop(None));
        self.reveal_chrome(cx);
        cx.notify();
    }

    /// Leaves crop mode, keeping the crop there was before.
    fn cancel_crop(&mut self, cx: &mut Context<Self>) {
        if self.crop_edit.take().is_some() {
            self.crop_drag = None;
            self.engine.send(Command::SetCrop(self.crop));
            cx.notify();
        }
    }

    fn apply_crop(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.crop_edit.take() else { return };
        self.crop_drag = None;
        let region = Region::from_shown(edit.rect, self.shown_bounds(), self.rotation);
        self.crop = (!region.is_full()).then_some(region);
        self.engine.send(Command::SetCrop(self.crop));
        cx.notify();
    }

    /// Back to the whole picture, free of any aspect ratio.
    fn reset_crop(&mut self, cx: &mut Context<Self>) {
        let bounds = self.shown_bounds();
        if let Some(edit) = self.crop_edit.as_mut() {
            edit.rect = Rect::full(bounds);
            edit.aspect = Aspect::Free;
            cx.notify();
        }
    }

    fn set_aspect(&mut self, aspect: Aspect, portrait: bool, cx: &mut Context<Self>) {
        let bounds = self.shown_bounds();
        let Some(edit) = self.crop_edit.as_mut() else { return };
        edit.aspect = aspect;
        edit.portrait = portrait;
        if let Some(ratio) = aspect.ratio(portrait, bounds) {
            edit.rect = crop::fit(ratio, edit.rect, bounds);
        }
        cx.notify();
    }

    fn cycle_aspect(&mut self, cx: &mut Context<Self>) {
        if let Some(edit) = self.crop_edit {
            self.set_aspect(edit.aspect.next(), edit.portrait, cx);
        }
    }

    fn swap_aspect(&mut self, cx: &mut Context<Self>) {
        if let Some(edit) = self.crop_edit.filter(|e| !matches!(e.aspect, Aspect::Free | Aspect::Square)) {
            self.set_aspect(edit.aspect, !edit.portrait, cx);
        }
    }

    /// A press on the picture in crop mode grabs the crop (or an edge or corner
    /// of it), or starts a new one. A double click inside applies it.
    fn crop_press(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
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

    fn frame_available(&self) -> bool {
        self.ready() && self.snap.has_video && self.source.is_some()
    }

    /// Saves the frame on screen as a PNG. The frame is taken at the moment of
    /// asking, at the video's own size where the engine can provide it, and
    /// turned the way it is shown; then the save dialog asks where.
    fn save_frame(&mut self, cx: &mut Context<Self>) {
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

    /// Full screen only: shows the controls and restarts the hide countdown.
    fn reveal_chrome(&mut self, cx: &mut Context<Self>) {
        if !self.fullscreen {
            return;
        }
        if !self.chrome_visible {
            self.chrome_visible = true;
            self.chrome_gen += 1;
            cx.notify();
        }
        self.schedule_hide(cx);
    }

    fn schedule_hide(&mut self, cx: &mut Context<Self>) {
        if !self.fullscreen {
            return;
        }
        self.last_poke = Instant::now();
        self.hide_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CHROME_HIDE_AFTER).await;
            this.update(cx, |player, cx| {
                let idle = player.fullscreen
                    && player.playing()
                    && !player.controls_hovered
                    && !player.speed_menu
                    && !player.help
                    && !player.settings_open
                    && player.crop_edit.is_none()
                    && player.drag.is_none();
                if idle && player.chrome_visible {
                    player.chrome_visible = false;
                    player.chrome_gen += 1;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    // ----- pointer ---------------------------------------------------------

    fn fraction_in(bounds: Bounds<Pixels>, x: Pixels) -> f64 {
        let width = f32::from(bounds.size.width);
        if width <= 0.0 {
            return 0.0;
        }
        (f32::from(x - bounds.origin.x) / width).clamp(0.0, 1.0) as f64
    }

    fn begin_drag(&mut self, drag: Drag, x: Pixels, cx: &mut Context<Self>) {
        self.drag = Some(drag);
        self.update_drag(x, cx);
    }

    /// A press on the seek bar grabs a clip mark when it lands on one, and seeks otherwise.
    fn press_seek_bar(&mut self, x: Pixels, cx: &mut Context<Self>) {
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

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if matches!(self.drag.take(), Some(Drag::Seek | Drag::ClipStart | Drag::ClipEnd))
            && let Some(to) = self.scrub.take()
        {
            self.engine.send(Command::Seek { to, fast: false });
            self.snap.position = to;
            self.snap.ended = false;
        }
        cx.notify();
    }

    fn pointer_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.drag.is_some() {
            self.update_drag(event.position.x, cx);
        }
        if self.crop_edit.is_some() {
            self.crop_pointer(event.position, cx);
        }
        if self.fullscreen && (!self.chrome_visible || self.last_poke.elapsed() > Duration::from_millis(250)) {
            self.reveal_chrome(cx);
        }
    }
}

// ----- rendering -------------------------------------------------------------

impl Render for Player {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Frames that were replaced are no longer in the scene being built: free their GPU memory.
        for image in self.retired.drain(..) {
            cx.drop_image(image, Some(window));
        }
        self.image_painted = self.image.is_some();

        let fullscreen = window.is_fullscreen();
        if fullscreen != self.fullscreen {
            self.fullscreen = fullscreen;
            self.chrome_visible = true;
            self.chrome_gen += 1;
            if fullscreen {
                self.schedule_hide(cx);
            }
        }

        let title = if self.title.is_empty() { SharedString::from("Reel") } else { self.title.clone() };
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }

        let hide_cursor = fullscreen && !self.chrome_visible;
        let this = cx.entity().downgrade();

        div()
            .id("player")
            .key_context("Player")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::stage())
            .font_family(UI_FONT)
            .text_size(px(theme::UI_SIZE))
            .text_color(theme::text())
            .when(hide_cursor, |d| d.cursor(CursorStyle::None))
            .on_action(cx.listener(|this, _: &Open, _, cx| this.prompt_open(cx)))
            .on_action(cx.listener(|this, _: &TogglePlay, _, cx| this.toggle_play(cx)))
            .on_action(cx.listener(|this, _: &SeekBack, _, cx| this.seek_step(-1.0, cx)))
            .on_action(cx.listener(|this, _: &SeekForward, _, cx| this.seek_step(1.0, cx)))
            .on_action(cx.listener(|this, _: &VolumeUp, _, cx| this.nudge_volume(VOLUME_STEP, cx)))
            .on_action(cx.listener(|this, _: &VolumeDown, _, cx| this.nudge_volume(-VOLUME_STEP, cx)))
            .on_action(cx.listener(|this, _: &ToggleMute, _, cx| this.toggle_mute(cx)))
            .on_action(cx.listener(|_, _: &ToggleFullscreen, window, _| window.toggle_fullscreen()))
            .on_action(cx.listener(|this, _: &Escape, window, cx| this.escape(window, cx)))
            .on_action(cx.listener(|this, _: &SpeedUp, _, cx| this.step_rate(1, cx)))
            .on_action(cx.listener(|this, _: &SpeedDown, _, cx| this.step_rate(-1, cx)))
            .on_action(cx.listener(|this, _: &SpeedReset, _, cx| this.set_rate(1.0, cx)))
            .on_action(cx.listener(|this, _: &RotateCw, _, cx| this.rotate(90, cx)))
            .on_action(cx.listener(|this, _: &RotateCcw, _, cx| this.rotate(270, cx)))
            .on_action(cx.listener(|this, _: &ToggleClip, _, cx| this.toggle_clip(cx)))
            .on_action(cx.listener(|this, _: &MarkStart, _, cx| this.mark(false, cx)))
            .on_action(cx.listener(|this, _: &MarkEnd, _, cx| this.mark(true, cx)))
            .on_action(cx.listener(|this, _: &SaveClip, _, cx| this.save_clip(cx)))
            .on_action(cx.listener(|this, _: &TrimFile, _, cx| this.trim_file(cx)))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm_trim(cx)))
            .on_action(cx.listener(|this, _: &SaveFrame, _, cx| this.save_frame(cx)))
            .on_action(cx.listener(|this, _: &ToggleCrop, _, cx| this.toggle_crop(cx)))
            .on_action(cx.listener(|this, _: &ApplyCrop, _, cx| this.apply_crop(cx)))
            .on_action(cx.listener(|this, _: &CycleAspect, _, cx| this.cycle_aspect(cx)))
            .on_action(cx.listener(|this, _: &SwapAspect, _, cx| this.swap_aspect(cx)))
            .on_action(cx.listener(|this, _: &FrameStep, _, cx| {
                if this.ready() {
                    this.engine.send(Command::FrameStep);
                    this.snap.paused = true;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &FrameBack, _, cx| {
                if this.ready() {
                    this.engine.send(Command::Pause);
                    this.snap.paused = true;
                    let fps = if this.snap.frame_rate > 0.0 { this.snap.frame_rate } else { 30.0 };
                    this.seek_by(-1.0 / fps, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Restart, _, cx| {
                if this.ready() {
                    this.engine.send(Command::Seek { to: 0.0, fast: false });
                    this.snap.position = 0.0;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleHelp, _, cx| {
                this.help = !this.help;
                this.settings_open = false;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleSettings, _, cx| this.toggle_settings(cx)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if let Some(path) = paths.paths().first() {
                    this.open(path.clone(), cx);
                }
            }))
            // Window-wide pointer tracking: drags keep working outside their element.
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let on_move = this.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                on_move.update(cx, |player, cx| player.pointer_moved(event, cx)).ok();
                            }
                        });
                        let on_up = this.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                                on_up
                                    .update(cx, |player, cx| {
                                        if player.drag.is_some() {
                                            player.end_drag(cx)
                                        }
                                        if player.crop_drag.take().is_some() {
                                            cx.notify();
                                        }
                                    })
                                    .ok();
                            }
                        });
                    },
                )
                .absolute()
                .size_0(),
            )
            .when(!fullscreen, |d| d.child(self.render_titlebar(window, cx)))
            .child(self.render_stage(window, cx))
            .when(!fullscreen, |d| {
                d.child(
                    div()
                        .flex_none()
                        .bg(theme::chrome())
                        .border_t_1()
                        .border_color(theme::border())
                        .child(self.render_controls(cx)),
                )
            })
            .when(self.info_open, |d| {
                d.child(info::dismiss_layer().on_any_mouse_down(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.info_open = false;
                    cx.notify();
                })))
            })
    }
}

impl Player {
    /// The name in the title bar. With a file open it is a button that opens
    /// the file's info: full path, details, Copy path, Show in folder.
    fn render_name(&self, details: Option<String>, cx: &mut Context<Self>) -> impl IntoElement {
        let path = self.source.clone();
        let open = self.info_open && path.is_some();
        let name = if self.title.is_empty() { SharedString::from("No file open") } else { self.title.clone() };
        div()
            .relative()
            .min_w_0()
            .flex_shrink()
            .child(info::name_button(name, path.is_some(), open).when(path.is_some(), |d| {
                d.tooltip(tip("File info", None)).on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.info_open = !this.info_open;
                    cx.notify();
                }))
            }))
            .when_some(path.filter(|_| open), |d, path| {
                let full = path.to_string_lossy().into_owned();
                d.child(info::popover(
                    info::panel(&full, details.filter(|s| !s.is_empty()))
                        .child(info::row("info-copy", "Copy path").on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(full.clone()));
                            this.info_open = false;
                            cx.notify();
                        })))
                        .child(info::row("info-show", info::SHOW_IN_FOLDER).on_click(cx.listener(move |this, _, _, cx| {
                            cx.reveal_path(&path);
                            this.info_open = false;
                            cx.notify();
                        }))),
                ))
            })
    }

    fn render_titlebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let meta = (self.ready()).then(|| {
            let mut parts = Vec::new();
            if self.snap.has_video && self.snap.video_size.0 > 0 {
                let (w, h) = self.snap.video_size;
                parts.push(match self.crop {
                    Some(c) => format!(
                        "{}×{} cropped",
                        (w as f32 * (c.right - c.left)).round(),
                        (h as f32 * (c.bottom - c.top)).round()
                    ),
                    None => format!("{w}×{h}"),
                });
            } else if self.snap.has_audio {
                parts.push("Audio".to_string());
            }
            if self.snap.duration > 0.0 {
                parts.push(format_time(self.snap.duration, self.snap.duration));
            }
            parts.join("  ·  ")
        });

        // Who draws the window controls:
        // - Windows: we do, as hit-test areas the OS treats as native caption buttons.
        // - macOS: the system, as traffic lights over our bar (leave room on the left).
        // - Linux: the window manager when it can; otherwise (GNOME on Wayland) we
        //   draw the buttons and start window moves ourselves.
        let mac = cfg!(target_os = "macos");
        let own_buttons = cfg!(windows)
            || (cfg!(target_os = "linux") && matches!(window.window_decorations(), Decorations::Client { .. }));
        let manual_controls = !cfg!(windows) && own_buttons;

        let caption = |id: &'static str, icon: &'static str, area: WindowControlArea, close: bool| {
            div()
                .id(id)
                .group(id)
                .flex()
                .items_center()
                .justify_center()
                .w(px(46.))
                .h_full()
                .occlude()
                .window_control_area(area)
                .hover(move |s| if close { s.bg(theme::danger()) } else { s.bg(theme::hover()) })
                .when(manual_controls, |d| {
                    d.on_click(move |_, window, _| match area {
                        WindowControlArea::Min => window.minimize_window(),
                        WindowControlArea::Max => window.zoom_window(),
                        WindowControlArea::Close => window.remove_window(),
                        WindowControlArea::Drag => {}
                    })
                })
                .child(
                    svg()
                        .path(format!("icons/{icon}.svg"))
                        .size(px(16.))
                        .text_color(theme::text_muted())
                        .group_hover(id, move |s| s.text_color(if close { gpui::white() } else { theme::text() })),
                )
        };

        div()
            .id("titlebar")
            .flex_none()
            .h(px(if mac { 38. } else { 34. }))
            .flex()
            .items_center()
            .bg(theme::chrome())
            .border_b_1()
            .border_color(theme::border())
            .window_control_area(WindowControlArea::Drag)
            .when(mac, |d| {
                d.on_click(|event, window, _| {
                    if event.click_count() == 2 {
                        window.titlebar_double_click();
                    }
                })
            })
            .when(manual_controls, |d| {
                d.on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
                    .on_mouse_down(MouseButton::Right, |event, window, _| window.show_window_menu(event.position))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .pl(px(if mac { 80. } else { 12. }))
                    .min_w_0()
                    .flex_1()
                    .child(brand_mark())
                    .child(self.render_name(meta, cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .pr(px(8.))
                    .when_some(family::panel::update_button(&self.settings, cx), |d, button| {
                        d.child(div().mr(px(6.)).child(button))
                    })
                    .child(
                        icon_button("tb-open", "folder", false)
                            .occlude()
                            .tooltip(tip("Open file", Some(OPEN_KEYS)))
                            .on_click(cx.listener(|this, _, _, cx| this.prompt_open(cx))),
                    )
                    .child(
                        icon_button("tb-help", "keyboard", self.help)
                            .occlude()
                            .tooltip(tip("Keyboard shortcuts", Some("?")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.help = !this.help;
                                this.settings_open = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        icon_button("tb-settings", "settings", self.settings_open)
                            .occlude()
                            .tooltip(tip("Settings", Some(SETTINGS_KEYS)))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_settings(cx))),
                    ),
            )
            .when(own_buttons, |d| {
                d.child(
                div()
                    .flex()
                    .h_full()
                    .child(caption("cap-min", "win-min", WindowControlArea::Min, false))
                    .child(caption(
                        "cap-max",
                        if window.is_maximized() { "win-restore" } else { "win-max" },
                        WindowControlArea::Max,
                        false,
                    ))
                    .child(caption("cap-close", "win-close", WindowControlArea::Close, true)),
                )
            })
    }

    fn render_stage(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let commands = self.commands.clone();
        let viewport = self.viewport.clone();
        let image = self.image.clone();
        let fullscreen = self.fullscreen;
        let picture = self.picture.clone();
        let editing = self.crop_edit.map(|e| (e.rect, self.shown_bounds()));
        let cursor = match (self.crop_drag, self.crop_edit) {
            (Some(CropDrag::Resize { handle: Handle::Move, .. }), _) => CursorStyle::ClosedHand,
            (Some(CropDrag::Resize { handle, .. }), _) => handle_cursor(handle),
            (Some(CropDrag::New { .. }), _) => CursorStyle::Crosshair,
            (None, Some(_)) => self.crop_hover.map_or(CursorStyle::Crosshair, handle_cursor),
            (None, None) => CursorStyle::Arrow,
        };

        div()
            .id("stage")
            .when(editing.is_some(), |d| d.key_context("Crop").cursor(cursor))
            // Focus lives on the stage, not the window root: GPUI marks mouse-downs inside a
            // focusable element as handled, which on Windows would swallow the title bar's
            // non-client press and stop the OS from dragging the window.
            .track_focus(&self.focus_handle)
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .bg(theme::stage())
            .border_2()
            .border_color(gpui::transparent_black())
            .drag_over::<ExternalPaths>(|style, _, _, _| style.border_color(theme::accent()).bg(theme::accent_subtle()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if this.crop_edit.is_some() {
                        this.crop_press(event, cx);
                    }
                }),
            )
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                // GPUI also "clicks" a focused element on Space/Enter key-up. Space
                // already toggles playback through its binding; don't toggle twice.
                // In crop mode a click belongs to the crop.
                if event.is_keyboard() || !this.ready() || this.crop_edit.is_some() {
                    return;
                }
                this.toggle_play(cx);
                if event.click_count() == 2 {
                    window.toggle_fullscreen();
                }
            }))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                let dy = match event.delta {
                    ScrollDelta::Lines(p) => p.y,
                    ScrollDelta::Pixels(p) => f32::from(p.y) / 40.0,
                };
                if dy.abs() > 0.01 {
                    this.nudge_volume(VOLUME_STEP * dy.signum() as f64, cx);
                }
            }))
            // The picture is painted straight into a letterboxed rect: no image element, no
            // layout pass per frame. Prepaint also reports the on-screen size so the decoder
            // scales frames to exactly what is shown.
            .child(
                canvas(
                    move |bounds, window, _| {
                        let scale = window.scale_factor();
                        let w = (f32::from(bounds.size.width) * scale).round() as u32;
                        let h = (f32::from(bounds.size.height) * scale).round() as u32;
                        if viewport.get() != (w, h) {
                            viewport.set((w, h));
                            commands.send(Command::SetViewport(w, h));
                        }
                    },
                    move |bounds, _, window, _| {
                        if let Some(image) = image {
                            // In crop mode the picture keeps clear of the edges, so the handles stay reachable.
                            let area = if editing.is_some() { inset(bounds, CROP_INSET) } else { bounds };
                            let rect = letterbox(area, image.size(0));
                            picture.set(rect);
                            let _ = window.paint_image(rect, Corners::default(), image, 0, false);
                            if let Some((crop, shown)) = editing {
                                paint_crop(window, rect, crop_to_screen(crop, rect, shown));
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .map(|d| match &self.snap.status {
                Status::Idle => d.child(self.render_empty(cx)),
                Status::Loading => d.child(self.render_loading()),
                Status::Error(message) => d.child(self.render_error(message.clone(), cx)),
                Status::Ready if !self.snap.has_video => d.child(self.render_audio_only()),
                Status::Ready => d,
            })
            .when_some(self.flash, |d, icon| d.child(render_flash(icon, self.flash_gen)))
            .when(self.ready() && self.snap.has_video && self.snap.paused && !self.snap.ended && editing.is_none(), |d| {
                d.child(render_paused(self.flash_gen))
            })
            .when_some(self.osd.clone(), |d, text| d.child(render_osd(text, self.osd_gen)))
            .when(fullscreen, |d| d.child(self.render_overlay(window, cx)))
            .when(self.help, |d| d.child(self.render_help(cx)))
            .when(self.settings_open, |d| d.child(self.settings.clone()))
            .when_some(self.render_trim_confirm(cx), |d, panel| d.child(panel))
    }

    /// The trim confirmation: a panel over the picture, with the file named and what happens to it.
    fn render_trim_confirm(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let confirm = self.trim_confirm.as_ref()?;
        Some(
            div()
                .id("trim-scrim")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.))
                .bg(theme::scrim())
                .occlude()
                .on_click(cx.listener(|this, _, _, cx| this.cancel_trim(cx)))
                .child(
                    div()
                        .id("trim-panel")
                        .w(px(400.))
                        .max_w_full()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .p(px(16.))
                        .bg(theme::elevated())
                        .border_1()
                        .border_color(theme::border_strong())
                        .rounded(px(4.))
                        .shadow(vec![BoxShadow {
                            color: hsla(220. / 360., 0.3, 0.04, 0.55),
                            offset: point(px(0.), px(8.)),
                            blur_radius: px(24.),
                            spread_radius: px(-4.),
                        }])
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(label("Trim file").text_color(theme::accent()))
                        .child(
                            div()
                                .text_size(px(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .line_height(px(24.))
                                .child(confirm.headline.clone()),
                        )
                        .child(
                            div()
                                .text_color(theme::text_muted())
                                .line_height(px(20.))
                                .child(confirm.detail.clone()),
                        )
                        .child(
                            div()
                                .mt(px(4.))
                                .flex()
                                .justify_end()
                                .gap(px(8.))
                                .child(
                                    ghost_button("trim-cancel", "Cancel")
                                        .on_click(cx.listener(|this, _, _, cx| this.cancel_trim(cx))),
                                )
                                .child(
                                    primary_button("trim-confirm", "scissors", "Trim", Some("Enter"))
                                        .on_click(cx.listener(|this, _, _, cx| this.confirm_trim(cx))),
                                ),
                        ),
                ),
        )
    }

    fn render_overlay(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let visible = self.chrome_visible;
        let animate = move |el: Div, delta: f32| el.opacity(if visible { delta } else { 1.0 - delta });
        let animation = || Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint());

        div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(16.))
                    .h(px(40.))
                    .bg(theme::scrim())
                    .border_b_1()
                    .border_color(theme::border())
                    .child(brand_mark())
                    .child(div().truncate().child(self.title.clone()))
                    .with_animation(("top-chrome", self.chrome_gen), animation(), animate),
            )
            .child(
                div()
                    .id("bottom-chrome")
                    .bg(theme::scrim())
                    .border_t_1()
                    .border_color(theme::border())
                    .occlude()
                    .on_hover(cx.listener(|this, hovered: &bool, _, _| this.controls_hovered = *hovered))
                    .child(self.render_controls(cx))
                    .with_animation(("bottom-chrome", self.chrome_gen), animation(), move |el, delta| {
                        el.opacity(if visible { delta } else { 1.0 - delta })
                    }),
            )
    }

    fn render_controls(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.ready();
        let duration = self.snap.duration;
        let position = self.position();
        let step = self.playback.read(cx).seek;

        let play_icon = if self.snap.ended {
            "replay"
        } else if self.playing() {
            "pause"
        } else {
            "play"
        };
        let volume_icon = if self.muted || self.volume == 0.0 {
            "volume-off"
        } else if self.volume < 0.5 {
            "volume-low"
        } else {
            "volume"
        };

        // The clip and crop bars bring their own height and divider, so the top padding
        // (room above the seek bar) would only push their contents off centre. The crop
        // bar stands in for the clip bar while a crop is drawn.
        let cropping = self.crop_edit;
        let clipping = self.clip_bar_shown() && cropping.is_none();
        div()
            .px(px(12.))
            .pt(px(if clipping || cropping.is_some() { 0. } else { 4. }))
            .pb(px(6.))
            .flex()
            .flex_col()
            .when_some(cropping, |d, edit| d.child(self.render_crop_bar(edit, cx)))
            .when(clipping, |d| d.child(self.render_clip_bar(cx)))
            .child(self.render_seek_bar(cx))
            .child(
                div()
                    .h(px(34.))
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        icon_button("play", play_icon, false)
                            .size(px(32.))
                            .tooltip(tip(if self.playing() { "Pause" } else { "Play" }, Some("Space")))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx))),
                    )
                    .child(
                        icon_button("back", "back", false)
                            .when(!ready, |d| d.opacity(0.4))
                            .tooltip(tip(format!("Back {step} s"), Some("Left")))
                            .on_click(cx.listener(|this, _, _, cx| this.seek_step(-1.0, cx))),
                    )
                    .child(
                        icon_button("forward", "forward", false)
                            .when(!ready, |d| d.opacity(0.4))
                            .tooltip(tip(format!("Forward {step} s"), Some("Right")))
                            .on_click(cx.listener(|this, _, _, cx| this.seek_step(1.0, cx))),
                    )
                    .child(div().w(px(6.)))
                    .child(
                        icon_button("mute", volume_icon, false)
                            .tooltip(tip(if self.muted { "Unmute" } else { "Mute" }, Some("M")))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
                    )
                    .child(self.render_volume_slider(cx))
                    .child(
                        // The level as a number; faint while muted, so it says what unmuting gives back.
                        div()
                            .flex_none()
                            .w(px(36.))
                            .ml(px(8.))
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .text_color(if self.muted { theme::text_faint() } else { theme::text_muted() })
                            .child(format!("{}%", (self.volume * 100.0).round())),
                    )
                    .child(
                        div()
                            .ml(px(6.))
                            .flex()
                            .items_baseline()
                            .gap(px(6.))
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .child(div().text_color(theme::text()).child(self.exact(position)))
                            .child(div().text_color(theme::text_faint()).child("/"))
                            .child(div().text_color(theme::text_faint()).child(self.exact(duration))),
                    )
                    .child(div().flex_1())
                    .child(
                        icon_button("save-frame", "camera", false)
                            .when(!self.frame_available(), |d| d.opacity(0.4))
                            .tooltip(tip("Save frame as image", Some("Shift S")))
                            .on_click(cx.listener(|this, _, _, cx| this.save_frame(cx))),
                    )
                    .when(crop::SUPPORTED, |d| {
                        d.child(
                            icon_button("crop", "crop", self.crop.is_some() || self.crop_edit.is_some())
                                .when(!self.crop_available(), |d| d.opacity(0.4))
                                .tooltip(tip(if self.crop.is_some() { "Cropped" } else { "Crop" }, Some("Shift C")))
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_crop(cx))),
                        )
                    })
                    .when(clip::SUPPORTED, |d| {
                        d.child(
                            icon_button("clip", "scissors", self.clip_bar_shown())
                                .when(!ready, |d| d.opacity(0.4))
                                .tooltip(tip("Clip", Some("C")))
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_clip(cx))),
                        )
                    })
                    .child(self.render_speed(cx))
                    .child(
                        icon_button("rotate", "rotate", self.rotation != 0)
                            .tooltip(tip(
                                if self.rotation == 0 { "Rotate".to_string() } else { format!("Rotated {}°", self.rotation) },
                                Some("R"),
                            ))
                            .on_click(cx.listener(|this, _, _, cx| this.rotate(90, cx))),
                    )
                    .child(
                        icon_button("fullscreen", if self.fullscreen { "fullscreen-exit" } else { "fullscreen" }, false)
                            .tooltip(tip(if self.fullscreen { "Exit full screen" } else { "Full screen" }, Some("F")))
                            .on_click(cx.listener(|_, _, window, _| window.toggle_fullscreen())),
                    ),
            )
    }

    fn render_seek_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let duration = self.snap.duration;
        let fraction = if duration > 0.0 { (self.position() / duration).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let active = self.drag == Some(Drag::Seek);
        let bounds_cell = self.seek_bounds.clone();
        let hover = self.seek_hover.filter(|_| duration > 0.0);
        let thickness = if active { px(5.) } else { px(3.) };
        let clip_marks = self
            .clip
            .filter(|_| duration > 0.0)
            .map(|r| ((r.start / duration).clamp(0.0, 1.0) as f32, (r.end / duration).clamp(0.0, 1.0) as f32));

        div()
            .id("seek")
            .group("seek")
            .relative()
            .h(px(16.))
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.press_seek_bar(event.position.x, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let f = Player::fraction_in(this.seek_bounds.get(), event.position.x) as f32;
                if this.seek_hover.is_none_or(|h| (h - f).abs() > 0.001) {
                    this.seek_hover = Some(f);
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered {
                    this.seek_hover = None;
                    cx.notify();
                }
            }))
            .child(
                canvas(move |bounds, _, _| bounds_cell.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .when_some(clip_marks, |d, (start, end)| {
                // The marked part: a faint band behind the track.
                d.child(
                    div()
                        .absolute()
                        .top(px(2.))
                        .bottom(px(2.))
                        .left(relative(start))
                        .w(relative(end - start))
                        .bg(theme::accent_subtle()),
                )
            })
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(thickness)
                    .group_hover("seek", |s| s.h(px(5.)))
                    .rounded_full()
                    .bg(theme::track())
                    .when_some(hover, |d, h| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .h_full()
                                .w(relative(h))
                                .rounded_full()
                                .bg(theme::border_strong()),
                        )
                    })
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .h_full()
                            .w(relative(fraction))
                            .rounded_full()
                            .bg(theme::accent()),
                    ),
            )
            .when_some(clip_marks, |d, (start, end)| {
                // A solid post at each end of the clip, drawn over the track so it isn't broken by it.
                let post = |id: &'static str, at: f32, dragging: bool| {
                    div()
                        .id(id)
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(at))
                        .ml(px(-1.))
                        .w(px(2.))
                        .bg(if dragging { theme::accent_hover() } else { theme::accent() })
                };
                d.child(post("clip-start-post", start, self.drag == Some(Drag::ClipStart)))
                    .child(post("clip-end-post", end, self.drag == Some(Drag::ClipEnd)))
            })
            .child(
                // Knob: appears on hover and while dragging.
                div()
                    .absolute()
                    .top(px(2.))
                    .left(relative(fraction))
                    .ml(px(-6.))
                    .size(px(12.))
                    .rounded_full()
                    .bg(theme::accent())
                    .border_2()
                    .border_color(theme::chrome())
                    .opacity(if active { 1.0 } else { 0.0 })
                    .group_hover("seek", |s| s.opacity(1.0)),
            )
            .when_some(hover.filter(|_| !active), |d, h| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(18.))
                        .left(relative(h))
                        .ml(px(-28.))
                        .w(px(56.))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(2.))
                                .bg(theme::elevated())
                                .border_1()
                                .border_color(theme::border_strong())
                                .font_family(MONO_FONT)
                                .text_size(px(11.))
                                .child(format_time(h as f64 * duration, duration)),
                        ),
                )
            })
    }

    /// The row above the seek bar in crop mode, laid out like Still's crop bar:
    /// aspect ratios, the crop's size, then Full frame, Cancel and Apply.
    fn render_crop_bar(&mut self, edit: CropEdit, cx: &mut Context<Self>) -> impl IntoElement {
        let flippable = !matches!(edit.aspect, Aspect::Free | Aspect::Square);
        div()
            .h(px(36.))
            .mb(px(2.))
            .flex()
            .items_center()
            .gap(px(2.))
            .border_b_1()
            .border_color(theme::border())
            .child(label("Crop").flex_none().mr(px(10.)).text_color(theme::accent()))
            .children(Aspect::ALL.iter().map(|&aspect| {
                chip(SharedString::from(format!("aspect-{aspect:?}")), aspect.label(edit.portrait), edit.aspect == aspect)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let portrait = this.crop_edit.is_some_and(|e| e.portrait);
                        this.set_aspect(aspect, portrait, cx);
                    }))
            }))
            .child(
                icon_button("aspect-swap", "swap", false)
                    .when(!flippable, |d| d.opacity(0.4).cursor_default())
                    .tooltip(tip("Portrait / landscape", Some("X")))
                    .on_click(cx.listener(|this, _, _, cx| this.swap_aspect(cx))),
            )
            .child(
                div()
                    .ml(px(10.))
                    .flex_none()
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .text_color(theme::text())
                    .child(format!("{} × {}", edit.rect.w.round(), edit.rect.h.round())),
            )
            .child(div().flex_1().min_w(px(8.)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        small_button("crop-reset", "Full frame")
                            .tooltip(tip("Keep the whole picture", None))
                            .on_click(cx.listener(|this, _, _, cx| this.reset_crop(cx))),
                    )
                    .child(
                        small_button("crop-cancel", "Cancel")
                            .tooltip(tip("Leave the crop as it was", Some("Esc")))
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_crop(cx))),
                    )
                    .child(
                        accent_button("crop-apply", "check", "Apply", true)
                            .tooltip(tip("Crop the picture to the frame", Some("Enter")))
                            .on_click(cx.listener(|this, _, _, cx| this.apply_crop(cx))),
                    ),
            )
    }

    /// The row above the seek bar while clipping: the marks, the clip's length,
    /// and saving or trimming (or how that went).
    fn render_clip_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let (duration, fps) = (self.snap.duration, self.snap.frame_rate);
        let range = self.clip;
        let can_export = self.exportable().is_some();

        let mark = |id: &'static str, name: &'static str, at: Option<f64>, key: &'static str, end: bool| {
            div()
                .id(id)
                .flex_none()
                .h(px(26.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(3.))
                .border_1()
                .border_color(theme::border_strong())
                .cursor_pointer()
                .hover(|s| s.bg(theme::hover()))
                .active(|s| s.bg(theme::active()))
                .tooltip(tip(format!("Set {} to the playhead", name.to_lowercase()), Some(key)))
                .on_click(cx.listener(move |this, _, _, cx| this.mark(end, cx)))
                .child(div().text_color(theme::text_muted()).child(name))
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .text_color(theme::text())
                        .child(at.map(|t| format_exact(at_most(t, duration), duration, fps)).unwrap_or_else(|| "–".into())),
                )
        };

        let status: AnyElement = if let Some(export) = &self.export {
            let verb = if matches!(export.kind, ExportKind::Trim { .. }) { "Trimming" } else { "Saving" };
            let done = export.job.progress();
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .w(px(120.))
                        .h(px(3.))
                        .rounded_full()
                        .bg(theme::track())
                        .child(div().h_full().w(relative(done)).rounded_full().bg(theme::accent())),
                )
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child(format!("{verb} {:>3}%", (done * 100.0).round())),
                )
                .child(
                    small_button("clip-cancel", "Cancel")
                        .tooltip(tip("Stop and discard", Some("Esc")))
                        .on_click(cx.listener(|this, _, _, _| this.cancel_export())),
                )
                .into_any_element()
        } else if self.replacing {
            div().text_color(theme::text_muted()).child("Replacing the original…").into_any_element()
        } else {
            let note = match &self.clip_note {
                Some(ClipNote::Saved(path)) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let path = path.clone();
                    Some(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .min_w_0()
                            .child(svg().flex_none().path("icons/check.svg").size(px(14.)).text_color(theme::accent()))
                            .child(div().truncate().text_color(theme::text_muted()).child(format!("Saved {name}")))
                            .child(
                                small_button("clip-reveal", "Show in folder")
                                    .on_click(move |_, _, cx| cx.reveal_path(&path)),
                            )
                            .into_any_element(),
                    )
                }
                Some(ClipNote::Trimmed) => Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(svg().flex_none().path("icons/check.svg").size(px(14.)).text_color(theme::accent()))
                        .child(div().text_color(theme::text_muted()).child("Trimmed"))
                        .into_any_element(),
                ),
                Some(ClipNote::Failed(message)) => Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .min_w_0()
                        .child(svg().flex_none().path("icons/alert.svg").size(px(14.)).text_color(theme::accent()))
                        .child(div().truncate().text_color(theme::text_muted()).child(message.clone()))
                        .into_any_element(),
                ),
                None => None,
            };
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .min_w_0()
                .children(note)
                .child(
                    small_button("clip-trim", "Trim file")
                        .when(!can_export, |d| d.opacity(0.4).cursor_default())
                        .tooltip(tip("Keep only the clip, replacing the file", Some(TRIM_KEYS)))
                        .on_click(cx.listener(|this, _, _, cx| this.trim_file(cx))),
                )
                .child(
                    accent_button("clip-save", "scissors", "Save clip", can_export)
                        .tooltip(tip("Save the clip as a new file", Some(SAVE_KEYS)))
                        .on_click(cx.listener(|this, _, _, cx| this.save_clip(cx))),
                )
                .into_any_element()
        };

        div()
            .h(px(36.))
            .mb(px(2.))
            .flex()
            .items_center()
            .gap(px(6.))
            .border_b_1()
            .border_color(theme::border())
            .child(label("Clip").flex_none().mr(px(6.)).text_color(theme::accent()))
            .child(mark("clip-start", "Start", range.map(|r| r.start), "I", false))
            .child(mark("clip-end", "End", range.map(|r| r.end), "O", true))
            .when_some(range, |d, r| {
                d.child(
                    div()
                        .ml(px(6.))
                        .flex_none()
                        .flex()
                        .items_baseline()
                        .gap(px(6.))
                        .child(div().text_color(theme::text_faint()).child("Length"))
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(12.))
                                .text_color(if r.valid() { theme::text() } else { theme::accent() })
                                .child(self.exact(r.len().max(0.0))),
                        ),
                )
            })
            .child(div().flex_1().min_w(px(8.)))
            .child(status)
            .child(
                icon_button("clip-close", "close", false)
                    .when(self.busy(), |d| d.opacity(0.4).cursor_default())
                    .tooltip(tip("Close", Some("C")))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_clip(cx))),
            )
    }

    fn render_volume_slider(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let level = if self.muted { 0.0 } else { self.volume as f32 };
        let bounds_cell = self.volume_bounds.clone();
        div()
            .id("volume")
            .group("volume")
            .relative()
            .w(px(76.))
            .h(px(24.))
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.begin_drag(Drag::Volume, event.position.x, cx);
                }),
            )
            .child(canvas(move |bounds, _, _| bounds_cell.set(bounds), |_, _, _, _| {}).absolute().size_full())
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(3.))
                    .rounded_full()
                    .bg(theme::track())
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .h_full()
                            .w(relative(level))
                            .rounded_full()
                            .bg(theme::text_muted())
                            .group_hover("volume", |s| s.bg(theme::accent())),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(7.))
                    .left(relative(level))
                    .ml(px(-5.))
                    .size(px(10.))
                    .rounded_full()
                    .bg(theme::text())
                    .opacity(if self.drag == Some(Drag::Volume) { 1.0 } else { 0.0 })
                    .group_hover("volume", |s| s.opacity(1.0)),
            )
    }

    fn render_speed(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let rate = self.rate;
        let open = self.speed_menu;
        let changed = (rate - 1.0).abs() > 1e-6;

        div()
            .relative()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.speed_menu {
                    this.speed_menu = false;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .id("speed")
                    .h(px(28.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .text_color(if changed { theme::accent() } else { theme::text_muted() })
                    .when(open, |d| d.bg(theme::active()))
                    .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
                    .active(|s| s.bg(theme::active()))
                    .when(!open, |d| d.tooltip(tip("Playback speed", Some("[ ]"))))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.speed_menu = !this.speed_menu;
                        cx.notify();
                    }))
                    .child(
                        svg()
                            .path("icons/speed.svg")
                            .size(px(15.))
                            .text_color(if changed { theme::accent() } else { theme::text_muted() }),
                    )
                    .child(format_rate(rate)),
            )
            .when(open, |d| {
                d.child(deferred(
                    div()
                        .id("speed-menu")
                        .absolute()
                        .bottom(px(36.))
                        .right(px(-40.))
                        .w(px(148.))
                        .p(px(4.))
                        .flex()
                        .flex_col()
                        .bg(theme::elevated())
                        .border_1()
                        .border_color(theme::border_strong())
                        .rounded(px(4.))
                        .shadow(vec![BoxShadow {
                            color: hsla(220. / 360., 0.3, 0.04, 0.55),
                            offset: point(px(0.), px(8.)),
                            blur_radius: px(24.),
                            spread_radius: px(-4.),
                        }])
                        .occlude()
                        .child(
                            div()
                                .px(px(8.))
                                .pt(px(4.))
                                .pb(px(6.))
                                .text_size(px(12.))
                                .text_color(theme::text_faint())
                                .child("Playback speed"),
                        )
                        .children(SPEEDS.iter().rev().map(|&speed| {
                            let selected = (speed - rate).abs() < 1e-6;
                            div()
                                .id(SharedString::from(format!("speed-{speed}")))
                                .h(px(26.))
                                .px(px(8.))
                                .flex()
                                .items_center()
                                .justify_between()
                                .rounded(px(2.))
                                .cursor_pointer()
                                .font_family(MONO_FONT)
                                .text_size(px(12.))
                                .text_color(if selected { theme::accent() } else { theme::text() })
                                .when(selected, |d| d.bg(theme::accent_subtle()))
                                .hover(|s| s.bg(theme::hover()))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.speed_menu = false;
                                        this.set_rate(speed, cx);
                                    }),
                                )
                                .child(if speed == 1.0 { "1× Normal".to_string() } else { format_rate(speed) })
                                .when(selected, |d| {
                                    d.child(svg().path("icons/check.svg").size(px(14.)).text_color(theme::accent()))
                                })
                        })),
                ))
            })
    }

    fn render_empty(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        // The text and the mark share one centered column, so they sit together
        // near the middle however wide the window is.
        div().absolute().inset_0().flex().items_center().justify_center().child(
            div()
                .relative()
                .w_full()
                .max_w(px(880.))
                .mx(px(40.))
                .flex()
                .items_center()
            .child(
                // The app icon, at the column's right.
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .flex()
                    .items_center()
                    .child(img(crate::assets::LOGO).size(px(240.))),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .max_w(px(460.))
                    .child(label("No media").text_color(theme::accent()))
                    .child(
                        div()
                            .text_size(px(28.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("Open a video to start watching"),
                    )
                    .child(
                        div()
                            .text_color(theme::text_muted())
                            .line_height(px(20.))
                            .child("Drop a file anywhere in this window, or browse for one. Press ? to see every shortcut."),
                    )
                    .child(
                        div()
                            .mt(px(8.))
                            .flex()
                            .gap(px(8.))
                            .child(
                                primary_button("open-file", "folder", "Open file", Some(OPEN_KEYS))
                                    .on_click(cx.listener(|this, _, _, cx| this.prompt_open(cx))),
                            )
                            .child(
                                ghost_button("show-help", "Shortcuts").on_click(cx.listener(|this, _, _, cx| {
                                    this.help = true;
                                    cx.notify();
                                })),
                            ),
                    )
                    .child(
                        div()
                            .mt(px(18.))
                            .font_family(MONO_FONT)
                            .text_size(px(11.))
                            .text_color(theme::text_faint())
                            .child(FORMATS),
                    ),
            ),
        )
    }

    fn render_loading(&self) -> impl IntoElement {
        div()
            .absolute()
            .inset_0()
            .child(
                // Indeterminate progress line along the top edge.
                div().absolute().top_0().left_0().right_0().h(px(2.)).overflow_hidden().child(
                    div()
                        .absolute()
                        .top_0()
                        .h_full()
                        .w(relative(0.28))
                        .bg(theme::accent())
                        .with_animation(
                            "loading-bar",
                            Animation::new(Duration::from_millis(1100)).repeat().with_easing(ease_in_out),
                            |el, t| el.left(relative(-0.28 + 1.28 * t)),
                        ),
                ),
            )
            .child(
                div()
                    .absolute()
                    .left(relative(0.09))
                    .bottom(px(28.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(label("Opening").text_color(theme::text_faint()))
                    .child(div().text_color(theme::text_muted()).child(self.title.clone())),
            )
    }

    fn render_error(&self, message: String, cx: &mut Context<Self>) -> impl IntoElement {
        div().absolute().inset_0().flex().items_center().child(
            div()
                .pl(relative(0.09))
                .flex()
                .flex_col()
                .gap(px(10.))
                .max_w(px(520.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(svg().path("icons/alert.svg").size(px(16.)).text_color(theme::accent()))
                        .child(label("Can't play this file").text_color(theme::accent())),
                )
                .child(
                    div()
                        .text_size(px(22.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(if self.title.is_empty() { SharedString::from("Playback error") } else { self.title.clone() }),
                )
                .child(div().text_color(theme::text_muted()).line_height(px(20.)).child(message))
                .child(
                    div().mt(px(8.)).flex().child(
                        primary_button("open-other", "folder", "Open another file", Some(OPEN_KEYS))
                            .on_click(cx.listener(|this, _, _, cx| this.prompt_open(cx))),
                    ),
                ),
        )
    }

    fn render_audio_only(&self) -> impl IntoElement {
        div().absolute().inset_0().flex().items_center().child(
            div()
                .pl(relative(0.09))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(label("Audio").text_color(theme::accent()))
                .child(div().text_size(px(26.)).font_weight(FontWeight::SEMIBOLD).child(self.title.clone())),
        )
    }

    fn render_help(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("help-scrim")
            .absolute()
            .inset_0()
            .bg(theme::scrim())
            .occlude()
            .on_click(cx.listener(|this, _, _, cx| {
                this.help = false;
                cx.notify();
            }))
            .child(
                div()
                    .id("help-panel")
                    .absolute()
                    .top(px(16.))
                    .bottom(px(16.))
                    .right(px(16.))
                    .w(px(340.))
                    .flex()
                    .flex_col()
                    .bg(theme::elevated())
                    .border_1()
                    .border_color(theme::border_strong())
                    .rounded(px(4.))
                    .overflow_y_scroll()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(16.))
                            .h(px(44.))
                            .border_b_1()
                            .border_color(theme::border())
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("Keyboard shortcuts"))
                            .child(icon_button("help-close", "close", false).on_click(cx.listener(|this, _, _, cx| {
                                this.help = false;
                                cx.notify();
                            }))),
                    )
                    .children(SHORTCUTS.iter().filter(|(group, _)| shortcut_group_shown(group)).map(|(group, rows)| {
                        div()
                            .px(px(16.))
                            .py(px(12.))
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(label(group).text_color(theme::text_faint()))
                            .children(rows.iter().map(|(keys, what)| {
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(div().text_color(theme::text_muted()).child(*what))
                                    .child(kbd(*keys))
                            }))
                    })),
            )
    }
}

// ----- small building blocks -------------------------------------------------

/// The app icon beside the title, 16 px, drawn for the display's scale so it
/// stays sharp.
fn brand_mark() -> impl IntoElement {
    img(|window: &mut Window, cx: &mut App| {
        let wanted = 16. * window.scale_factor();
        let (_, path) = MARKS.iter().find(|(size, _)| *size as f32 >= wanted - 0.5).or(MARKS.last())?;
        window.use_asset::<ImgResourceLoader>(&Resource::Embedded((*path).into()), cx)
    })
    .flex_none()
    .size(px(16.))
}

/// Small label in tracked capitals. GPUI has no letter spacing, so each letter is its own box.
fn label(text: &str) -> Div {
    div()
        .flex()
        .gap(px(6.))
        .font_family(UI_FONT)
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .children(text.to_uppercase().split(' ').map(|word| {
            div().flex().gap(px(1.5)).children(word.chars().map(|c| div().child(c.to_string())))
        }))
}

fn icon_button(id: &'static str, icon: &'static str, highlighted: bool) -> Stateful<Div> {
    let color = if highlighted { theme::accent() } else { theme::text_muted() };
    div()
        .id(id)
        .group(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(30.))
        .rounded(px(3.))
        .cursor_pointer()
        .hover(|s| s.bg(theme::hover()))
        .active(|s| s.bg(theme::active()))
        .child(
            svg()
                .path(format!("icons/{icon}.svg"))
                .size(px(16.))
                .text_color(color)
                .group_hover(id, move |s| s.text_color(if highlighted { theme::accent_hover() } else { theme::text() })),
        )
}

fn primary_button(id: &'static str, icon: &'static str, label: &'static str, key: Option<&'static str>) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(32.))
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(3.))
        .bg(theme::accent())
        .text_color(theme::on_accent())
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.bg(theme::accent_hover()))
        .active(|s| s.opacity(0.9))
        .child(svg().path(format!("icons/{icon}.svg")).size(px(15.)).text_color(theme::on_accent()))
        .child(label)
        .when_some(key, |d, key| {
            d.child(
                div()
                    .ml(px(4.))
                    .font_family(MONO_FONT)
                    .text_size(px(11.))
                    .text_color(theme::on_accent().opacity(0.6))
                    .child(key),
            )
        })
}

fn ghost_button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(32.))
        .px(px(12.))
        .flex()
        .items_center()
        .rounded(px(3.))
        .border_1()
        .border_color(theme::border_strong())
        .text_color(theme::text())
        .cursor_pointer()
        .hover(|s| s.bg(theme::hover()))
        .active(|s| s.bg(theme::active()))
        .child(label)
}

/// Outlined button sized for the control bar (26 px).
fn small_button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(26.))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded(px(3.))
        .border_1()
        .border_color(theme::border_strong())
        .text_color(theme::text())
        .cursor_pointer()
        .hover(|s| s.bg(theme::hover()))
        .active(|s| s.bg(theme::active()))
        .child(label)
}

/// Filled accent button sized for the control bar (26 px): the bar's main action.
fn accent_button(id: &'static str, icon: &'static str, label: &'static str, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(26.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(3.))
        .bg(theme::accent())
        .text_color(theme::on_accent())
        .font_weight(FontWeight::MEDIUM)
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(theme::accent_hover())).active(|s| s.opacity(0.9)))
        .when(!enabled, |d| d.opacity(0.4))
        .child(svg().path(format!("icons/{icon}.svg")).size(px(14.)).text_color(theme::on_accent()))
        .child(label)
}

/// A compact toggle in a row of choices (crop aspect ratios), as in Still.
fn chip(id: impl Into<ElementId>, text: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(26.))
        .px(px(8.))
        .flex()
        .items_center()
        .rounded(px(2.))
        .cursor_pointer()
        .font_family(MONO_FONT)
        .text_size(px(12.))
        .text_color(if selected { theme::accent() } else { theme::text_muted() })
        .when(selected, |d| d.bg(theme::accent_subtle()))
        .when(!selected, |d| d.hover(|s| s.bg(theme::hover()).text_color(theme::text())))
        .child(text.into())
}

/// The shortcuts panel leaves out what this build can't do.
fn shortcut_group_shown(group: &str) -> bool {
    match group {
        "Clip" => clip::SUPPORTED,
        "Crop" => crop::SUPPORTED,
        _ => true,
    }
}

fn handle_cursor(handle: Handle) -> CursorStyle {
    match handle {
        Handle::Move => CursorStyle::OpenHand,
        Handle::N | Handle::S => CursorStyle::ResizeUpDown,
        Handle::E | Handle::W => CursorStyle::ResizeLeftRight,
        Handle::NW | Handle::SE => CursorStyle::ResizeUpLeftDownRight,
        Handle::NE | Handle::SW => CursorStyle::ResizeUpRightDownLeft,
    }
}

fn inset(bounds: Bounds<Pixels>, by: f32) -> Bounds<Pixels> {
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let by = by.min(w / 4.).min(h / 4.).max(0.);
    Bounds::new(bounds.origin + point(px(by), px(by)), size(px(w - 2. * by), px(h - 2. * by)))
}

fn to_f32(p: Point<Pixels>) -> (f32, f32) {
    (f32::from(p.x), f32::from(p.y))
}

/// A crop rectangle in video pixels, placed over the picture's on-screen rect.
fn crop_to_screen(rect: Rect, picture: Bounds<Pixels>, bounds: (f32, f32)) -> Rect {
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

/// The crop overlay, as in Still: the picture dimmed outside the crop, a hairline
/// frame in the accent, rule-of-thirds guides, and square handles at corners and
/// edge midpoints.
fn paint_crop(window: &mut Window, picture: Bounds<Pixels>, crop: Rect) {
    let b = |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), size(px(w.max(0.)), px(h.max(0.))));
    let (ix, iy) = (f32::from(picture.origin.x), f32::from(picture.origin.y));
    let (iw, ih) = (f32::from(picture.size.width), f32::from(picture.size.height));
    let shade = theme::crop_shade();
    window.paint_quad(fill(b(ix, iy, iw, crop.y - iy), shade));
    window.paint_quad(fill(b(ix, crop.bottom(), iw, iy + ih - crop.bottom()), shade));
    window.paint_quad(fill(b(ix, crop.y, crop.x - ix, crop.h), shade));
    window.paint_quad(fill(b(crop.right(), crop.y, ix + iw - crop.right(), crop.h), shade));

    let guide = theme::text().opacity(0.28);
    for i in 1..3 {
        let t = i as f32 / 3.;
        window.paint_quad(fill(b(crop.x + crop.w * t, crop.y, 1., crop.h), guide));
        window.paint_quad(fill(b(crop.x, crop.y + crop.h * t, crop.w, 1.), guide));
    }
    window.paint_quad(outline(b(crop.x, crop.y, crop.w, crop.h), theme::accent(), BorderStyle::Solid));

    const HANDLE: f32 = 8.;
    let (cx, cy) = crop.center();
    for (x, y) in [
        (crop.x, crop.y),
        (cx, crop.y),
        (crop.right(), crop.y),
        (crop.x, cy),
        (crop.right(), cy),
        (crop.x, crop.bottom()),
        (cx, crop.bottom()),
        (crop.right(), crop.bottom()),
    ] {
        window.paint_quad(quad(
            b(x - HANDLE / 2., y - HANDLE / 2., HANDLE, HANDLE),
            px(0.),
            theme::accent(),
            px(1.),
            theme::stage(),
            BorderStyle::Solid,
        ));
    }
}

fn kbd(keys: &str) -> impl IntoElement {
    div()
        .flex_none()
        .px(px(6.))
        .h(px(20.))
        .flex()
        .items_center()
        .rounded(px(2.))
        .bg(theme::chrome())
        .border_1()
        .border_color(theme::border_strong())
        .font_family(MONO_FONT)
        .text_size(px(11.))
        .text_color(theme::text_muted())
        .child(keys.to_string())
}

fn render_osd(text: SharedString, generation: usize) -> impl IntoElement {
    div()
        .absolute()
        .top(px(16.))
        .left(px(16.))
        .px(px(10.))
        .py(px(6.))
        .rounded(px(3.))
        .bg(theme::scrim())
        .border_1()
        .border_color(theme::border())
        .font_family(MONO_FONT)
        .text_size(px(12.))
        .text_color(theme::text())
        .child(text)
        .with_animation(
            ("osd", generation),
            Animation::new(Duration::from_millis(140)).with_easing(ease_out_quint()),
            |el, t| el.opacity(t).mt(px(-4.0 * (1.0 - t))),
        )
}

/// Brief play/pause glyph in the middle of the picture, like most players show on click.
/// The pause badge in the middle of the picture, shown for as long as playback is paused.
fn render_paused(generation: usize) -> impl IntoElement {
    div().absolute().inset_0().flex().items_center().justify_center().child(
        div()
            .size(px(64.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(theme::scrim())
            .child(svg().path("icons/pause.svg").size(px(28.)).text_color(theme::text()))
            .with_animation(
                ("paused", generation),
                Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                |el, t| el.opacity(t),
            ),
    )
}

fn render_flash(icon: &'static str, generation: usize) -> impl IntoElement {
    div().absolute().inset_0().flex().items_center().justify_center().child(
        div()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(theme::scrim())
            .child(svg().path(format!("icons/{icon}.svg")).size(px(26.)).text_color(theme::text()))
            .with_animation(
                ("flash", generation),
                Animation::new(Duration::from_millis(560)).with_easing(ease_out_quint()),
                |el, t| {
                    let size = 56.0 + 14.0 * t;
                    el.size(px(size)).opacity(1.0 - t)
                },
            ),
    )
}

struct Tip {
    label: SharedString,
    key: Option<SharedString>,
}

impl Render for Tip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(8.))
            .pr(px(if self.key.is_some() { 4. } else { 8. }))
            .py(px(4.))
            .bg(theme::elevated())
            .border_1()
            .border_color(theme::border_strong())
            .rounded(px(3.))
            .font_family(UI_FONT)
            .text_size(px(13.))
            .text_color(theme::text())
            .child(self.label.clone())
            .when_some(self.key.clone(), |d, key| d.child(kbd(&key)))
    }
}

fn tip(label: impl Into<SharedString>, key: Option<&'static str>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let label = label.into();
    move |_, cx| {
        let tip = Tip { label: label.clone(), key: key.map(SharedString::from) };
        cx.new(|_| tip).into()
    }
}

/// The largest rect with the frame's aspect ratio that fits in `bounds`, centered.
fn letterbox(bounds: Bounds<Pixels>, frame: Size<DevicePixels>) -> Bounds<Pixels> {
    let (fw, fh) = (frame.width.0.max(1) as f32, frame.height.0.max(1) as f32);
    let (bw, bh) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let scale = (bw / fw).min(bh / fh);
    let (w, h) = (fw * scale, fh * scale);
    Bounds::new(
        point(bounds.origin.x + px((bw - w) / 2.0), bounds.origin.y + px((bh - h) / 2.0)),
        size(px(w), px(h)),
    )
}

/// Default file for a saved frame: next to the video, named for where it is,
/// `name (frame 0-12-05).png`, then `name (frame 0-12-05 2).png` if that is taken.
fn frame_path(source: &Path, stamp: &str) -> PathBuf {
    let dir = source.parent().unwrap_or(Path::new(""));
    let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "frame".into());
    // `:` and `.` don't belong in file names.
    let stamp = stamp.replace([':', '.'], "-");
    (1..)
        .map(|n| {
            let name = if n == 1 { format!("{stem} (frame {stamp}).png") } else { format!("{stem} (frame {stamp} {n}).png") };
            dir.join(name)
        })
        .find(|path| !path.exists())
        .unwrap()
}

/// Frames are saved as PNG whatever name the dialog was given.
fn with_png_extension(path: PathBuf) -> PathBuf {
    if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("png")) {
        path
    } else {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(".png");
        path.with_file_name(name)
    }
}

/// Writes BGRA pixels (as the engine hands them out) to a PNG.
fn write_png(path: &Path, width: u32, height: u32, mut pixels: Vec<u8>) -> Result<(), String> {
    for px in pixels.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let image = image::RgbaImage::from_raw(width, height, pixels).ok_or("The frame couldn't be read.")?;
    image
        .save_with_format(path, image::ImageFormat::Png)
        .map_err(|err| format!("Couldn't save the frame ({err})."))
}

fn format_rate(rate: f64) -> String {
    let text = format!("{rate:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    format!("{text}×")
}

/// Like [`format_time`] with hundredths, for clip marks: `m:ss.cc`.
fn format_precise(seconds: f64, reference: f64) -> String {
    let hundredths = if seconds.is_finite() { (seconds.max(0.0) * 100.0).round() as u64 } else { 0 };
    format!("{}.{:02}", format_time((hundredths / 100) as f64, reference), hundredths % 100)
}

/// A time no later than the end of the file. The engine can report a position
/// a hair past the stated length (an audio track that runs longer), which
/// would read a frame past the end: `0:20:01 / 0:20:00`.
fn at_most(seconds: f64, duration: f64) -> f64 {
    if duration.is_finite() && duration > 0.0 { seconds.min(duration) } else { seconds }
}

/// A time to the frame: `m:ss:ff` (`h:mm:ss:ff` past an hour), where `ff`
/// counts frames into the second. Without a frame rate, hundredths (`m:ss.cc`).
fn format_exact(seconds: f64, reference: f64, fps: f64) -> String {
    if !(fps.is_finite() && fps > 0.0) {
        return format_precise(seconds, reference);
    }
    let seconds = if seconds.is_finite() { seconds.max(0.0) } else { 0.0 };
    // A position a hair before a frame's start (float error) counts as that frame.
    let frame = (seconds * fps + 1e-4).floor();
    let whole = (frame / fps + 1e-9).floor();
    // The first frame that starts in this second; with 29.97 fps the seconds don't all start on whole frames.
    let into = (frame - (whole * fps - 1e-6).ceil()).max(0.0) as u64;
    let width = if fps > 100.0 { 3 } else { 2 };
    format!("{}:{into:0width$}", format_time(whole, reference))
}

/// `m:ss`, or `h:mm:ss` when the reference duration is an hour or longer.
fn format_time(seconds: f64, reference: f64) -> String {
    let total = if seconds.is_finite() { seconds.max(0.0) as u64 } else { 0 };
    let (h, m, s) = (total / 3600, (total / 60) % 60, total % 60);
    if reference >= 3600.0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{}:{s:02}", total / 60)
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui exports its own `test` attribute, which would shadow the std one.
    use std::path::{Path, PathBuf};

    use super::{ClipRange, at_most, format_exact, format_precise, frame_path, with_png_extension, write_png};

    #[test]
    fn frame_files() {
        let dir = std::env::temp_dir().join(format!("reel-frame-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("holiday.mkv");
        let first = frame_path(&source, "0:12:05");
        assert_eq!(first, dir.join("holiday (frame 0-12-05).png"));

        // BGRA in, RGBA PNG out.
        write_png(&first, 1, 1, vec![10, 20, 30, 255]).unwrap();
        let back = image::open(&first).unwrap().to_rgba8();
        assert_eq!(back.get_pixel(0, 0).0, [30, 20, 10, 255]);
        assert_eq!(frame_path(&source, "0:12:05"), dir.join("holiday (frame 0-12-05 2).png"));
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(with_png_extension("a/b".into()), PathBuf::from("a/b.png"));
        assert_eq!(with_png_extension("a/b.PNG".into()), Path::new("a/b.PNG"));
        assert_eq!(with_png_extension("a/b.jpg".into()), PathBuf::from("a/b.jpg.png"));
    }

    #[test]
    fn times_to_the_frame() {
        assert_eq!(format_exact(12.2, 60.0, 25.0), "0:12:05");
        assert_eq!(format_exact(0.04 * 3.0, 60.0, 25.0), "0:00:03", "float error doesn't drop a frame");
        assert_eq!(format_exact(3725.5, 4000.0, 30.0), "1:02:05:15");
        // 29.97: frame 29 is the last of second 0, frame 30 the first of second 1.
        let ntsc = 30000.0 / 1001.0;
        assert_eq!(format_exact(29.0 / ntsc, 60.0, ntsc), "0:00:29");
        assert_eq!(format_exact(30.0 / ntsc, 60.0, ntsc), "0:01:00");
        assert_eq!(format_exact(1.5, 60.0, 0.0), "0:01.50", "no frame rate: hundredths");
        // At the end the position can run past the stated length; it reads as the length.
        assert_eq!(format_exact(at_most(20.04, 20.02), 20.02, 30.0), format_exact(20.02, 20.02, 30.0));
        assert_eq!(at_most(5.0, 0.0), 5.0, "no length yet: left alone");
    }

    #[test]
    fn precise_times() {
        assert_eq!(format_precise(3.5, 20.0), "0:03.50");
        assert_eq!(format_precise(62.999, 120.0), "1:03.00");
        assert_eq!(format_precise(3725.25, 4000.0), "1:02:05.25");
        assert_eq!(format_precise(-1.0, 10.0), "0:00.00");
    }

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
