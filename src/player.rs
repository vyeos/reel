//! The player: what is open, what it is doing, and how it answers keys and the
//! pointer. What it looks like is in [`crate::ui`].

mod export;
mod previews;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{prelude::*, *};

use crate::awake::Awake;
use crate::clip;
use crate::clipboard;
use crate::crop::{self, Aspect, Handle, Rect, Region};
use crate::engine::{self, Command, CommandSender, Engine, Snapshot, Status};
use crate::family::panel::{Closed, Page, Settings};
use crate::folder;
use crate::frame::{Picture, frame_path, with_png_extension};
use crate::keys;
use crate::memory::{Memory, Sound};
use crate::platform;
use crate::prefs::{Offer, Playback};
use crate::replace::{name, unasked};
use crate::shown::Shown;
use crate::theme;
use crate::times::{at_most, format_exact, format_time};

pub(crate) use export::{Answer, Ask, ClipNote, ClipRange, Export, ExportKind, Question, Unsaved};
pub(crate) use previews::{CARD_PICTURE, GoingOn, Previews};

pub(crate) const SPEEDS: [f64; 9] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0];
pub(crate) const VOLUME_STEP: f64 = 0.05;
/// How long the pointer rests before the controls hide.
const CHROME_HIDE_AFTER: Duration = Duration::from_millis(2200);
/// Once the pointer has left the window. Not at once: Windows also says it
/// left when it moves onto the title bar.
const CHROME_HIDE_LEFT: Duration = Duration::from_millis(350);
/// How long Cinema's volume slider stays after a key changed the volume.
const VOLUME_SHOWN: Duration = Duration::from_millis(1500);
/// How long a message stays; one that says something went wrong is longer to read.
const OSD_FOR: Duration = Duration::from_millis(1200);
const OSD_ERROR_FOR: Duration = Duration::from_millis(4500);
/// How long Play or Pause shows in the middle of the picture.
pub(crate) const FLASH_FOR: Duration = Duration::from_millis(550);
/// How long a key's seek shows on the picture. More presses in that time add up.
pub(crate) const SOUGHT_FOR: Duration = Duration::from_millis(800);
/// How long "Start over" is offered after a long video went on where it was left.
const RESUMED_FOR: Duration = Duration::from_secs(8);
/// While a video plays the clock and the seek bar are drawn again this often at
/// most, and otherwise only when they would look different.
const CLOCK_EVERY: Duration = Duration::from_millis(66);
/// How often the place in a long video is noted while it plays, in case Reel never gets to close it.
const PLACE_EVERY: Duration = Duration::from_secs(30);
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

/// Where the frames (or hundredths) start in a time from [`format_exact`].
pub(crate) fn frames_at(time: &str) -> usize {
    time.rfind([':', '.']).unwrap_or(time.len())
}

fn is_subtitles(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("srt"))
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

/// A menu that is open over the controls.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Menu {
    Speed,
    /// Sound and subtitle tracks.
    Tracks,
    /// Clip, rotate, crop and save frame, where there is no room for the buttons.
    Tools,
}

/// How far the arrow keys went, all presses in a row together.
#[derive(Clone, Copy)]
pub(crate) struct Sought {
    /// Seconds, less than 0 for back.
    pub(crate) by: f64,
    /// Where that began, and where it is now.
    pub(crate) from: f64,
    pub(crate) to: f64,
}

/// Where a long file went on from.
#[derive(Clone, Copy)]
struct Resumed {
    seconds: f64,
    /// The file's length when it was left, to tell whether it is still the same file.
    duration: f64,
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
    /// How many files the engine was told to open; see [`Snapshot::opened`].
    opens: u32,
    window: AnyWindowHandle,
    pub(crate) image: Option<Shown>,
    /// Set by the window when it can't draw frames from the graphics card, and
    /// whether it is known by now (see `prepare_frame`).
    #[cfg(windows)]
    pub(crate) card_failed: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(windows)]
    pub(crate) card_works: bool,
    /// Whether a render has drawn `image` since it came in.
    pub(crate) image_painted: bool,
    /// Until nothing was drawn for a while (see `prepare_frame`).
    #[cfg(windows)]
    pub(crate) _still: Option<Task<()>>,

    /// Keeps the screen on while there is something to watch.
    awake: Awake,
    pub(crate) rate: f64,
    pub(crate) volume: f64,
    pub(crate) muted: bool,
    pub(crate) rotation: u16,

    pub(crate) drag: Option<Drag>,
    scrub: Option<f64>,
    pub(crate) seek_hover: Option<f32>,
    /// The seek bar is thicker while it is used, and since when it is or isn't.
    pub(crate) seek_used: bool,
    pub(crate) seek_turned: Option<Instant>,
    /// What the clock and the seek bar showed as they were drawn last, and when that was.
    clock_drawn: Option<((u64, i64), Instant)>,
    pub(crate) seek_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(crate) volume_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(crate) viewport: Rc<Cell<(u32, u32)>>,

    pub(crate) menu: Option<Menu>,
    /// The row of that menu the arrow keys are on, counted with the headings and
    /// lines between, and what has the keys meanwhile.
    pub(crate) menu_at: Option<usize>,
    pub(crate) menu_focus: FocusHandle,
    pub(crate) menu_scroll: ScrollHandle,
    /// The file-info panel under the name in the title bar.
    pub(crate) info_open: bool,
    /// The look, Reel's own settings, shortcuts and updates (shared with Still and Leaf, see [`crate::family`]).
    pub(crate) settings: Entity<Settings>,
    pub(crate) settings_open: bool,
    _settings_events: [Subscription; 3],
    /// Reel's own settings, a page of the Settings window.
    pub(crate) playback: Entity<Playback>,
    memory: Memory,
    sound_task: Option<Task<()>>,
    /// The place the open file went on from, until it is ready and checked.
    resuming: Option<Resumed>,
    /// Shown with "Start over" for a while.
    pub(crate) resumed: Option<f64>,
    resumed_task: Option<Task<()>>,
    place_noted: Instant,
    /// The files in the open file's folder, itself among them.
    pub(crate) files: Vec<PathBuf>,
    listing: Option<Task<()>>,
    /// Clip marks; `Some` while the clip row is shown.
    pub(crate) clip: Option<ClipRange>,
    pub(crate) clip_mode: clip::Mode,
    /// Where a fast clip would really start, or why there can't be one.
    pub(crate) fast_start: Option<Result<f64, String>>,
    fast_task: Option<Task<()>>,
    pub(crate) export: Option<Export>,
    /// The original a finished trim is taking the place of right now.
    pub(crate) swapping: Option<PathBuf>,
    pub(crate) clip_note: Option<ClipNote>,
    /// Questions waiting for an answer, the last on top.
    pub(crate) asks: Vec<Ask>,
    /// Closes this window or the app, once nothing is being written.
    leaving: Option<Box<dyn FnOnce(&mut App)>>,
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
    pub(crate) sought: Option<Sought>,
    pub(crate) sought_gen: usize,
    sought_task: Option<Task<()>>,
    pub(crate) previews: Previews,
    /// What the welcome page offers to go on with.
    pub(crate) unfinished: Vec<GoingOn>,
    unfinished_task: Option<Task<()>>,
    /// The setting that list was made with.
    offered: Offer,
    /// Device pixels in a logical one.
    scale: f32,

    pub(crate) fullscreen: bool,
    /// The window is too narrow for every button and the volume's number too.
    pub(crate) narrow: bool,
    /// Too narrow for the tools beside floating controls: they are in a menu.
    pub(crate) folded: bool,
    /// In Cinema the volume slider is there only while it is used, and since when it is or isn't.
    pub(crate) volume_open: bool,
    pub(crate) volume_turned: Option<Instant>,
    /// The pointer is on it or on Mute, and on the slider itself.
    pub(crate) volume_hovered: bool,
    pub(crate) slider_hovered: bool,
    volume_task: Option<Task<()>>,
    /// The controls that float over the picture are shown (and in full screen
    /// the title with them).
    pub(crate) chrome_visible: bool,
    pub(crate) chrome_gen: usize,
    /// They could hide as of the last render (see [`Player::can_hide`]).
    could_hide: bool,
    /// Where the pointer was last, while it is over the window.
    pointer: Option<Point<Pixels>>,
    /// Where the clip's row was drawn last.
    pub(crate) clip_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Scrolling that didn't come to a whole percent of volume yet.
    scrolled: f32,
    /// Where the controls were drawn last, and the two ends of the title in full screen.
    pub(crate) controls_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(crate) title_bounds: [Rc<Cell<Bounds<Pixels>>>; 2],
    hide_task: Option<Task<()>>,
    last_poke: Instant,

    _pump: Task<()>,
    _driver: Task<()>,
}

impl Player {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = Settings::shared(&crate::APP, keys::shortcuts, cx);
        let playback = Playback::shared(&settings, cx);
        let settings_events = [
            cx.subscribe_in(&settings, window, |this, _, closed: &Closed, window, cx| {
                if closed.window == window.window_handle().window_id() {
                    this.settings_open = false;
                    cx.notify();
                }
            }),
            // The title bar shows the update button.
            cx.observe(&settings, |_, _, cx| cx.notify()),
            // Tooltips name the seek step.
            cx.observe(&playback, |this, _, cx| {
                this.offer_changed(cx);
                cx.notify()
            }),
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

        let memory = Memory::new();
        let Sound { volume, muted } = memory.sound();
        engine.send(Command::SetVolume(volume));
        engine.send(Command::SetMuted(muted));
        #[cfg(windows)]
        engine.send(Command::LeaveOnCard(true));

        let mut player = Self {
            engine,
            commands,
            focus_handle: cx.focus_handle(),
            menu_at: None,
            menu_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            menu_scroll: ScrollHandle::new(),
            title: SharedString::default(),
            window_title: SharedString::default(),
            source: None,
            snap: Snapshot::default(),
            opens: 0,
            window: window.window_handle(),
            image: None,
            #[cfg(windows)]
            card_failed: Arc::default(),
            #[cfg(windows)]
            card_works: false,
            image_painted: false,
            #[cfg(windows)]
            _still: None,
            awake: Awake::default(),
            rate: 1.0,
            volume,
            muted,
            rotation: 0,
            drag: None,
            scrub: None,
            seek_hover: None,
            seek_used: false,
            seek_turned: None,
            clock_drawn: None,
            seek_bounds: Rc::default(),
            volume_bounds: Rc::default(),
            viewport: Rc::default(),
            menu: None,
            info_open: false,
            settings,
            settings_open: false,
            _settings_events: settings_events,
            playback,
            memory,
            sound_task: None,
            resuming: None,
            resumed: None,
            resumed_task: None,
            place_noted: Instant::now(),
            files: Vec::new(),
            listing: None,
            clip: None,
            clip_mode: clip::Mode::Exact,
            fast_start: None,
            fast_task: None,
            export: None,
            swapping: None,
            clip_note: None,
            asks: Vec::new(),
            leaving: None,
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
            sought: None,
            sought_gen: 0,
            sought_task: None,
            previews: Previews::default(),
            unfinished: Vec::new(),
            unfinished_task: None,
            offered: Offer::Nothing,
            scale: 1.,
            fullscreen: false,
            narrow: false,
            folded: false,
            volume_open: false,
            slider_hovered: false,
            volume_turned: None,
            volume_hovered: false,
            volume_task: None,
            chrome_visible: true,
            chrome_gen: 0,
            could_hide: false,
            pointer: None,
            clip_bounds: Rc::default(),
            scrolled: 0.,
            controls_bounds: Rc::default(),
            title_bounds: Default::default(),
            hide_task: None,
            last_poke: Instant::now(),
            _pump: pump,
            _driver: driver,
        };
        player.scale = window.scale_factor();
        player.offer_changed(cx);
        player
    }

    // ----- engine plumbing -------------------------------------------------

    fn pull(&mut self, cx: &mut Context<Self>) {
        let snap = self.engine.shared.state.lock().unwrap().clone();
        let painted = self.image_painted;
        let frame = self.engine.take_frame();
        #[cfg(windows)]
        let card_frame = self.engine.take_card_frame();
        #[cfg(windows)]
        if self.engine.shared.take_freed() {
            // A hidden window doesn't draw, so not only then.
            self.tidy_up(cx);
        }
        if snap.opened < self.opens {
            // Still about the file before.
            return;
        }
        if let Some(frame) = frame {
            if let Some(buffer) = image::RgbaImage::from_raw(frame.width, frame.height, frame.data) {
                let image = Arc::new(RenderImage::new([image::Frame::new(buffer)]));
                self.let_go();
                self.image = Some(Shown::Pixels(image));
            }
        }
        #[cfg(windows)]
        if let Some(frame) = card_frame {
            self.let_go();
            self.image = Some(Shown::Card { frame, failed: self.card_failed.clone() });
        }
        if !matches!(snap.status, Status::Ready) || !snap.has_video {
            self.let_go();
        }
        let finished_playing = !self.snap.ended && snap.ended;
        let now_ready = !self.ready() && matches!(snap.status, Status::Ready);
        let trouble = snap.subtitle_error.clone().filter(|e| self.snap.subtitle_error.as_ref() != Some(e));
        let only_moved = self.playing() && self.snap == Snapshot { position: self.snap.position, ..snap.clone() };
        self.snap = snap;
        self.awake.set(self.playing() && self.snap.has_video);
        if finished_playing {
            self.reveal_chrome(cx);
        }
        if let Some(message) = trouble {
            self.show_error(message, cx);
        }
        if now_ready {
            self.check_resumed(cx);
        }
        if self.playing() && self.place_noted.elapsed() > PLACE_EVERY {
            self.leave_place(cx);
        }
        if !(only_moved && painted && self.show_picture_only(cx)) {
            cx.notify();
        }
    }

    /// Shows the next frame without drawing the window around it again, which costs far
    /// more than the picture. For when nothing else on screen moves with the video.
    fn show_picture_only(&mut self, cx: &mut Context<Self>) -> bool {
        #[cfg(windows)]
        if self.card_failed.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        // The controls show nothing that moves but the clock. Hidden ones may have to come back.
        let resting = if self.chrome_visible || !self.floating() { !self.clock_due() } else { self.can_hide() };
        if !resting {
            return false;
        }
        // The clock moved but no frame came.
        if self.image_painted {
            return true;
        }
        let Some(image) = self.image.clone() else { return false };
        let engine = self.engine.shared.clone();
        let pointer_in = self.pointer.is_some();
        let swapped = self.window.update(cx, |_, window, _| {
            // The pointer left: that is noticed while drawing (see `keep_chrome`).
            if pointer_in && !window.is_window_hovered() {
                return false;
            }
            let swapped = image.swap_in(window);
            if swapped {
                // As when it draws: a hidden window never gets to this.
                window.on_next_frame(move |_, _| engine.painted());
            }
            swapped
        });
        self.image_painted = swapped.unwrap_or(false);
        self.image_painted
    }

    /// What the clock and the seek bar show: the second (or the moment, when frames
    /// are shown) and how many pixels of the bar are filled.
    fn clock_state(&self) -> (u64, i64) {
        let at = self.position().max(0.0);
        let moment = if self.to_the_frame() { at * 1000.0 } else { at };
        let filled = at / self.snap.duration.max(0.001) * f64::from(f32::from(self.seek_bounds.get().size.width)) * 2.0;
        (moment as u64, filled as i64)
    }

    /// Whether the clock or the seek bar should be drawn again.
    fn clock_due(&self) -> bool {
        let Some((drawn, at)) = self.clock_drawn else { return true };
        let now = self.clock_state();
        now.0 != drawn.0 || now.1 != drawn.1 && at.elapsed() >= CLOCK_EVERY
    }

    /// Notes what a render is about to show.
    pub(crate) fn clock_is_drawn(&mut self) {
        self.clock_drawn = Some((self.clock_state(), Instant::now()));
    }

    /// Lets go of the frame on screen. It is free again once nothing refers to
    /// it, and so is what it took on the graphics card.
    fn let_go(&mut self) {
        self.image = None;
        self.image_painted = false;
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

    /// Frames matter while looking for one: paused, stepping or marking a clip.
    pub(crate) fn to_the_frame(&self) -> bool {
        self.clip.is_some() || self.ready() && self.snap.paused && !self.snap.ended
    }

    /// A time on the seek bar: to the frame when that matters, else to the second.
    pub(crate) fn clock(&self, seconds: f64) -> String {
        if self.to_the_frame() {
            self.exact(seconds)
        } else {
            format_time(at_most(seconds, self.snap.duration), self.snap.duration)
        }
    }

    /// [`Self::clock`] in two parts: up to the seconds, and the frames after them
    /// (empty while they don't matter), which are drawn fainter so that `0:14:23`
    /// doesn't read as fourteen minutes.
    pub(crate) fn clock_parts(&self, seconds: f64) -> (String, String) {
        let mut time = self.clock(seconds);
        let frames = if self.to_the_frame() { time.split_off(frames_at(&time)) } else { String::new() };
        (time, frames)
    }

    /// How long the file is. To the second: only a place in it needs frames.
    pub(crate) fn length(&self) -> String {
        format_time(self.snap.duration, self.snap.duration)
    }

    /// Whether there is something to control.
    pub(crate) fn has_controls(&self) -> bool {
        !matches!(self.snap.status, Status::Idle | Status::Error(_))
    }

    /// Files that were dropped or picked: the first video or sound opens, and
    /// subtitles go with it or with what is open already.
    pub fn open_all(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let (subtitles, files): (Vec<_>, Vec<_>) = paths.iter().partition(|p| is_subtitles(p));
        if let Some(file) = files.first() {
            self.open((*file).clone(), cx);
        }
        match subtitles.first() {
            Some(_) if self.source.is_none() => self.show_error("Open a video first, then its subtitles", cx),
            Some(file) => self.engine.send(Command::AddSubtitles((*file).clone())),
            None => {}
        }
    }

    pub fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.leave_place(cx);
        self.title = name(&path).into();
        self.let_go();
        // An export carries on, and so does a trim: they read their own copy
        // of the file. Only a trim nobody has agreed to yet is called off.
        self.asks.retain(|a| !matches!(a.question, Question::Trim { .. }));
        self.source = Some(path.clone());
        self.clip = None;
        self.clip_note = None;
        self.fast_start = None;
        self.fast_task = None;
        self.snap = Snapshot { status: Status::Loading, paused: true, ..Default::default() };
        self.scrub = None;
        self.drag = None;
        self.menu = None;
        self.rotation = 0;
        self.crop = None;
        self.crop_edit = None;
        self.crop_drag = None;
        self.resuming = None;
        self.resumed = None;
        self.sought = None;
        self.previews.clear();
        self.unfinished.clear();
        self.unfinished_task = None;
        self.list_folder(cx);
        cx.notify();
        if self.swapping.as_ref() == Some(&path) {
            // Its trimmed copy is moving in: that opens once it is there (see `trim_ended`).
            return self.engine.send(Command::Release);
        }
        self.opens += 1;
        self.engine.send(Command::SetRotation(0));
        self.engine.send(Command::SetCrop(None));
        self.engine.send(Command::SetRate(self.rate));
        let place = self.memory.place(&path).filter(|_| self.playback.read(cx).resume);
        match place {
            Some((seconds, duration)) => {
                self.resuming = Some(Resumed { seconds, duration });
                self.engine.send(Command::OpenAt(path, seconds));
            }
            None => self.engine.send(Command::Open(path)),
        }
    }

    // ----- where long videos were left ---------------------------------------

    /// Once a file that went on from its place is open: says so, or starts it
    /// from the beginning if it turns out to be another file by the same name.
    fn check_resumed(&mut self, cx: &mut Context<Self>) {
        let Some(from) = self.resuming.take() else { return };
        if (from.duration - self.snap.duration).abs() > 1.0 {
            return self.restart(cx);
        }
        self.resumed = Some(from.seconds);
        self.resumed_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESUMED_FOR).await;
            this.update(cx, |player, cx| {
                player.resumed = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Notes where the open file is, if it is long and that is in the middle.
    fn leave_place(&mut self, cx: &App) {
        self.place_noted = Instant::now();
        let known = self.ready() && self.resuming.is_none() && self.swapping.is_none();
        if let (true, Some(source)) = (known && self.playback.read(cx).resume, &self.source) {
            let at = if self.snap.ended { self.snap.duration } else { self.snap.position };
            self.memory.leave(source, at, self.snap.duration);
        }
    }

    /// Everything the next launch should know. Called as Reel closes.
    pub(crate) fn remember(&mut self, cx: &App) {
        self.leave_place(cx);
        self.memory.keep_sound(Sound { volume: self.volume, muted: self.muted });
    }

    /// Notes the volume once it has stopped changing.
    fn sound_changed(&mut self, cx: &mut Context<Self>) {
        self.sound_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            this.update(cx, |player, _| {
                player.memory.keep_sound(Sound { volume: player.volume, muted: player.muted });
            })
            .ok();
        }));
    }

    pub(crate) fn restart(&mut self, cx: &mut Context<Self>) {
        if self.ready() {
            self.engine.send(Command::Seek { to: 0.0, fast: false });
            self.snap.position = 0.0;
            self.snap.ended = false;
            self.resumed = None;
            self.reveal_chrome(cx);
            cx.notify();
        }
    }

    // ----- the folder ------------------------------------------------------

    /// Lists the files beside the open one in the background, each time one
    /// opens or a clip is saved, so that new and deleted files are noticed.
    fn list_folder(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.source.clone() else { return };
        if !self.files.contains(&path) {
            self.files = vec![path.clone()];
        }
        let task = cx.background_executor().spawn(async move { folder::siblings(&path) });
        self.listing = Some(cx.spawn(async move |this, cx| {
            let files = task.await;
            this.update(cx, |player, cx| {
                player.files = files;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Opens the next (`1`) or previous (`-1`) file in the folder.
    pub(crate) fn step_file(&mut self, direction: isize, cx: &mut Context<Self>) {
        let Some(source) = &self.source else { return };
        if let Some(path) = folder::step(&self.files, source, direction) {
            self.open(path, cx);
        }
    }

    // ----- tracks -----------------------------------------------------------

    /// There is a choice of sound, or there are subtitles.
    pub(crate) fn has_tracks(&self) -> bool {
        self.ready() && (self.snap.audio_tracks.len() > 1 || !self.snap.subtitle_tracks.is_empty())
    }

    pub(crate) fn set_audio_track(&mut self, index: usize, cx: &mut Context<Self>) {
        self.menu = None;
        self.engine.send(Command::SetAudioTrack(index));
        self.snap.audio_track = index;
        cx.notify();
    }

    pub(crate) fn set_subtitle_track(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        self.menu = None;
        self.engine.send(Command::SetSubtitleTrack(index));
        self.snap.subtitle_track = index;
        self.snap.subtitle = None;
        cx.notify();
    }

    /// The next subtitles that can be shown, or none after the last.
    pub(crate) fn step_subtitles(&mut self, cx: &mut Context<Self>) {
        if !self.ready() {
            return;
        }
        let tracks = &self.snap.subtitle_tracks;
        let from = self.snap.subtitle_track.map_or(0, |at| at + 1);
        let next = (from..tracks.len()).find(|&at| tracks[at].readable);
        let said = match next {
            Some(at) => format!("Subtitles  {}", tracks[at].name),
            None if tracks.iter().any(|t| t.readable) => "Subtitles off".into(),
            None => "No subtitles in this file".into(),
        };
        self.set_subtitle_track(next, cx);
        self.show_osd(said, cx);
    }

    pub(crate) fn prompt_open(&mut self, cx: &mut Context<Self>) {
        self.prompt_for_file("Open", cx);
    }

    pub(crate) fn prompt_subtitles(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        self.prompt_for_file("Load subtitles", cx);
    }

    fn prompt_for_file(&mut self, prompt: &'static str, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                this.update(cx, |player, cx| player.open_all(&paths, cx)).ok();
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
            self.show_flash("pause", cx);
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

    /// The same by a key, which shows on the picture how far that went: nobody looks
    /// at the seek bar for it.
    pub(crate) fn seek_key(&mut self, direction: f64, cx: &mut Context<Self>) {
        let from = self.snap.position;
        self.seek_step(direction, cx);
        let by = self.snap.position - from;
        if !self.ready() || by.abs() < 0.5 {
            // At the start or the end already.
            return;
        }
        let before = self.sought.filter(|before| before.by * by > 0.);
        self.sought = Some(Sought {
            by: by + before.map_or(0., |before| before.by),
            from: before.map_or(from, |before| before.from),
            to: self.snap.position,
        });
        self.sought_gen += 1;
        self.sought_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SOUGHT_FOR).await;
            this.update(cx, |player, cx| {
                player.sought = None;
                cx.notify();
            })
            .ok();
        }));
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
        self.sound_changed(cx);
        cx.notify();
    }

    /// Volume, mute and speed changes show on the controls rather than in a
    /// message over the picture: bring them up if they are hidden.
    pub(crate) fn nudge_volume(&mut self, delta: f64, cx: &mut Context<Self>) {
        let target = ((self.volume + delta) * 100.0).round() / 100.0;
        self.set_volume(target, cx);
        self.show_volume(cx);
        self.reveal_chrome(cx);
    }

    /// The wheel over the picture or the controls. A notch is one step; a touchpad
    /// sends many small parts of one, which add up.
    pub(crate) fn scroll_volume(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let lines = match event.delta {
            ScrollDelta::Lines(p) => p.y,
            ScrollDelta::Pixels(p) => f32::from(p.y) / 40.0,
        };
        let percent;
        (percent, self.scrolled) = scrolled_percent(self.scrolled, lines);
        if percent != 0 {
            self.nudge_volume(f64::from(percent) / 100.0, cx);
        }
    }

    pub(crate) fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.muted = !self.muted;
        self.engine.send(Command::SetMuted(self.muted));
        self.sound_changed(cx);
        self.show_volume(cx);
        self.reveal_chrome(cx);
        cx.notify();
    }

    /// Opens the volume slider for a moment, or for as long as the pointer is on it.
    pub(crate) fn show_volume(&mut self, cx: &mut Context<Self>) {
        self.turn_volume(true, cx);
        self.volume_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(VOLUME_SHOWN).await;
                let used = this.update(cx, |player, cx| {
                    let used = player.volume_hovered || player.drag == Some(Drag::Volume);
                    if !used {
                        player.turn_volume(false, cx);
                    }
                    used
                });
                if !used.unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    pub(crate) fn hover_volume(&mut self, on: bool, cx: &mut Context<Self>) {
        self.volume_hovered = on;
        self.slider_hovered &= on;
        if on {
            self.volume_task = None;
            self.turn_volume(true, cx);
        } else if self.drag == Some(Drag::Volume) {
            self.show_volume(cx);
        } else {
            self.turn_volume(false, cx);
        }
    }

    /// Whether the volume stands over its slider: while it changes or the pointer is
    /// on the slider, but not for a pointer on Mute, whose tooltip is there.
    pub(crate) fn level_shown(&self) -> bool {
        self.volume_open && (self.volume_task.is_some() || !self.volume_hovered || self.slider_hovered)
    }

    fn turn_volume(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.volume_open != open {
            self.volume_open = open;
            self.volume_turned = Some(Instant::now());
            cx.notify();
        }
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
        self.menu = None;
        self.info_open = false;
        cx.notify();
    }

    pub(crate) fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.asks.is_empty() {
            self.answer(Answer::Cancel, cx);
        } else if self.info_open {
            self.info_open = false;
        } else if self.settings_open {
            self.settings_open = false;
        } else if self.menu.is_some() {
            self.menu = None;
        } else if self.crop_edit.is_some() {
            self.cancel_crop(cx);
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

    // ----- crop ------------------------------------------------------------

    pub(crate) fn crop_available(&self) -> bool {
        self.ready() && self.snap.has_video && self.snap.video_size.0 > 0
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
        if !self.crop_available() || !self.asks.is_empty() {
            return;
        }
        let bounds = self.shown_bounds();
        let rect = self.crop.map_or(Rect::full(bounds), |r| r.to_shown(bounds, self.rotation));
        self.crop_edit = Some(CropEdit { rect, aspect: Aspect::Free, portrait: bounds.1 > bounds.0 });
        self.crop_drag = None;
        self.crop_hover = None;
        self.settings_open = false;
        self.menu = None;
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

    /// Takes the frame on screen at the moment of asking, at the video's own size
    /// where the engine can provide it, and turned the way it is shown.
    fn take_picture(&self) -> impl Future<Output = Option<Picture>> + use<> {
        let (reply, answer) = flume::bounded(1);
        self.engine.send(Command::Capture(reply));
        let shown = self.image.clone();
        async move {
            // Full size from the engine, or else the (smaller) frame on screen.
            match answer.recv_async().await {
                Ok(frame) => Some(Picture { width: frame.width, height: frame.height, bgra: frame.data }),
                Err(_) => shown.and_then(|shown| shown.picture()),
            }
        }
    }

    /// Saves the frame on screen as a PNG; the save dialog asks where.
    pub(crate) fn save_frame(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.source.clone().filter(|_| self.frame_available()) else { return };
        let suggested = frame_path(&source, &self.exact(self.position()));
        let picture = self.take_picture();
        cx.spawn(async move |this, cx| {
            let picture = picture.await;
            this.update(cx, |player, cx| match picture {
                Some(picture) => player.ask_frame_name(suggested, picture, cx),
                None => player.show_error("No frame to save yet", cx),
            })
            .ok();
        })
        .detach();
    }

    /// Copies the frame on screen, to paste into notes or a message.
    pub(crate) fn copy_frame(&mut self, cx: &mut Context<Self>) {
        if !self.frame_available() {
            return;
        }
        let picture = self.take_picture();
        cx.spawn(async move |this, cx| {
            let result = match picture.await {
                Some(picture) => cx.background_executor().spawn(async move { clipboard::copy(picture) }).await,
                None => Err("No frame to copy yet".into()),
            };
            this.update(cx, |player, cx| match result {
                Ok(()) => player.show_osd("Copied the frame", cx),
                Err(message) => player.show_error(message, cx),
            })
            .ok();
        })
        .detach();
    }

    fn ask_frame_name(&mut self, suggested: PathBuf, picture: Picture, cx: &mut Context<Self>) {
        let dir = suggested.parent().map(Path::to_path_buf).unwrap_or_default();
        let prompt = cx.prompt_for_new_path(&dir, Some(&name(&suggested)));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(given))) = prompt.await else { return };
            let path = with_png_extension(given.clone());
            this.update(cx, |player, cx| {
                if unasked(&given, &path) {
                    // The dialog asked about the name it was given, not this one.
                    return player.ask_overwrite(Unsaved::Frame { path, picture }, cx);
                }
                player.write_frame(path, picture, cx);
            })
            .ok();
        })
        .detach();
    }

    fn write_frame(&mut self, path: PathBuf, picture: Picture, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let saved = name(&path);
            let result = cx.background_executor().spawn(async move { picture.write_png(&path) }).await;
            this.update(cx, |player, cx| match result {
                Ok(()) => player.show_osd(format!("Saved {saved}"), cx),
                Err(message) => player.show_error(message, cx),
            })
            .ok();
        })
        .detach();
    }

    // ----- transient feedback ----------------------------------------------

    fn show_osd(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.show_osd_for(text, OSD_FOR, cx);
    }

    /// A message that something went wrong.
    pub(crate) fn show_error(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.show_osd_for(text, OSD_ERROR_FOR, cx);
    }

    fn show_osd_for(&mut self, text: impl Into<SharedString>, time: Duration, cx: &mut Context<Self>) {
        self.osd = Some(text.into());
        self.osd_gen += 1;
        let generation = self.osd_gen;
        self.osd_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(time).await;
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
            cx.background_executor().timer(FLASH_FOR).await;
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
            && self.menu.is_none()
            && !self.settings_open
            && !self.busy()
            && self.asks.is_empty()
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
        let window = self.window;
        self.hide_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(rest).await;
            let hidden = this.update(cx, |player, cx| {
                let hide = player.can_hide() && player.chrome_visible;
                if hide {
                    player.chrome_visible = false;
                    player.chrome_gen += 1;
                    cx.notify();
                }
                hide && player.fullscreen
            });
            // In full screen the cursor goes with them.
            if hidden.unwrap_or(false) {
                window.update(cx, |_, window, cx| platform::hide_cursor(window, cx)).ok();
            }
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
                self.marks_changed(cx);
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

/// How many percent of volume `lines` of scrolling come to, with what was `left`
/// from before, and what is left now. Three lines are a notch of most wheels, and
/// a whole step; so is any whole number of lines, for the wheels set to another.
fn scrolled_percent(left: f32, lines: f32) -> (i32, f32) {
    let step = VOLUME_STEP as f32 * 100.;
    if lines == 0. {
        return (0, left);
    }
    if lines.fract() == 0. {
        return ((step * lines.signum()) as i32, 0.);
    }
    // Turning round starts afresh.
    let left = if left * lines < 0. { 0. } else { left };
    let sum = left + (lines / 3.).clamp(-1., 1.) * step;
    (sum.trunc() as i32, sum.fract())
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
    use super::{ClipRange, frames_at, scrolled_percent};

    #[test]
    fn a_touchpad_adds_up_to_what_a_wheel_does() {
        assert_eq!(scrolled_percent(0., 3.), (5, 0.));
        assert_eq!(scrolled_percent(0., -1.), (-5, 0.), "a wheel set to one line");
        let (mut left, mut sum) = (0., 0);
        for _ in 0..24 {
            let (percent, rest) = scrolled_percent(left, 0.125);
            (left, sum) = (rest, sum + percent);
        }
        assert_eq!((sum, left.abs() < 0.01), (5, true), "24 parts of a notch are one step");
        assert_eq!(scrolled_percent(0.9, -0.3).0, 0, "turning round starts afresh");
        assert_eq!(scrolled_percent(0.5, 0.), (0, 0.5), "sideways");
    }

    #[test]
    fn frames_come_after_the_last_mark() {
        for (time, seconds) in [("0:12:05", "0:12"), ("1:02:05:15", "1:02:05"), ("0:01.50", "0:01")] {
            assert_eq!(&time[..frames_at(time)], seconds);
        }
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
