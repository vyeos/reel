use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{prelude::*, *};

use crate::engine::{Command, CommandSender, Engine, Snapshot, Status};
use crate::theme::{self, MONO_FONT, UI_FONT};

actions!(
    player,
    [
        Open,
        TogglePlay,
        SeekBack,
        SeekForward,
        SeekBackLong,
        SeekForwardLong,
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
        Quit,
    ]
);

const SPEEDS: [f64; 9] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0];
const SEEK_SHORT: f64 = 5.0;
const SEEK_LONG: f64 = 10.0;
const VOLUME_STEP: f64 = 0.05;
const CHROME_HIDE_AFTER: Duration = Duration::from_millis(2200);
#[cfg(windows)]
const FORMATS: &str = "MP4  MKV  MOV  WEBM  AVI  WMV  M4V  MP3  FLAC";
#[cfg(target_os = "macos")]
const FORMATS: &str = "MP4  MOV  M4V  MP3  M4A  WAV  FLAC";
#[cfg(target_os = "linux")]
const FORMATS: &str = "MP4  MKV  MOV  WEBM  AVI  OGG  MP3  FLAC";

const OPEN_KEYS: &str = if cfg!(target_os = "macos") { "Cmd O" } else { "Ctrl O" };

/// (key, description) pairs shown in the shortcuts panel, grouped.
const SHORTCUTS: &[(&str, &[(&str, &str)])] = &[
    (
        "Playback",
        &[
            ("Space / K", "Play or pause"),
            ("Left / Right", "Seek 5 seconds"),
            ("J / L", "Seek 10 seconds"),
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
            (OPEN_KEYS, "Open file"),
            ("?", "This panel"),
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
        KeyBinding::new("j", SeekBackLong, ctx),
        KeyBinding::new("l", SeekForwardLong, ctx),
        KeyBinding::new("up", VolumeUp, ctx),
        KeyBinding::new("down", VolumeDown, ctx),
        KeyBinding::new("m", ToggleMute, ctx),
        KeyBinding::new("f", ToggleFullscreen, ctx),
        KeyBinding::new("f11", ToggleFullscreen, ctx),
        KeyBinding::new("alt-enter", ToggleFullscreen, ctx),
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
        KeyBinding::new("secondary-q", Quit, None),
        KeyBinding::new("secondary-w", Quit, None),
    ]);
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Seek,
    Volume,
}

pub struct Player {
    engine: Engine,
    commands: CommandSender,
    pub focus_handle: FocusHandle,

    title: SharedString,
    window_title: SharedString,
    snap: Snapshot,
    image: Option<Arc<RenderImage>>,
    /// Frames replaced since the last render; removed from the GPU atlas on the next render.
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
    help: bool,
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
            snap: Snapshot::default(),
            image: None,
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
                if let Some(old) = self.image.replace(image) {
                    self.retired.push(old);
                }
            }
        }
        if !matches!(snap.status, Status::Ready) || !snap.has_video {
            if let Some(old) = self.image.take() {
                self.retired.push(old);
            }
        }
        let finished_playing = !self.snap.ended && snap.ended;
        self.snap = snap;
        if finished_playing {
            self.reveal_chrome(cx);
        }
        cx.notify();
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

    pub fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.title = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned())
            .into();
        if let Some(old) = self.image.take() {
            self.retired.push(old);
        }
        self.snap = Snapshot { status: Status::Loading, paused: true, ..Default::default() };
        self.scrub = None;
        self.drag = None;
        self.help = false;
        self.speed_menu = false;
        self.rotation = 0;
        self.engine.send(Command::SetRotation(0));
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
            self.show_flash("pause", cx);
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

    fn nudge_volume(&mut self, delta: f64, cx: &mut Context<Self>) {
        let target = ((self.volume + delta) * 100.0).round() / 100.0;
        self.set_volume(target, cx);
        self.show_osd(format!("Volume  {}%", (self.volume * 100.0).round()), cx);
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.muted = !self.muted;
        self.engine.send(Command::SetMuted(self.muted));
        let text = if self.muted { "Muted".to_string() } else { format!("Volume  {}%", (self.volume * 100.0).round()) };
        self.show_osd(text, cx);
        cx.notify();
    }

    fn set_rate(&mut self, rate: f64, cx: &mut Context<Self>) {
        self.rate = rate;
        self.engine.send(Command::SetRate(rate));
        self.show_osd(format!("Speed  {}", format_rate(rate)), cx);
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
        self.rotation = (self.rotation + degrees) % 360;
        self.engine.send(Command::SetRotation(self.rotation));
        self.show_osd(format!("Rotation  {}°", self.rotation), cx);
        cx.notify();
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.help {
            self.help = false;
        } else if self.speed_menu {
            self.speed_menu = false;
        } else if window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        cx.notify();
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

    fn update_drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        match self.drag {
            Some(Drag::Seek) if self.ready() && self.snap.duration > 0.0 => {
                let to = Self::fraction_in(self.seek_bounds.get(), x) * self.snap.duration;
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
        if self.drag.take() == Some(Drag::Seek) {
            if let Some(to) = self.scrub.take() {
                self.engine.send(Command::Seek { to, fast: false });
                self.snap.position = to;
                self.snap.ended = false;
            }
        }
        cx.notify();
    }

    fn pointer_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.drag.is_some() {
            self.update_drag(event.position.x, cx);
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

        let fullscreen = window.is_fullscreen();
        if fullscreen != self.fullscreen {
            self.fullscreen = fullscreen;
            self.chrome_visible = true;
            self.chrome_gen += 1;
            if fullscreen {
                self.schedule_hide(cx);
            }
        }

        let title = if self.title.is_empty() { SharedString::from("Ember") } else { self.title.clone() };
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
            .text_size(px(13.))
            .text_color(theme::text())
            .when(hide_cursor, |d| d.cursor(CursorStyle::None))
            .on_action(cx.listener(|this, _: &Open, _, cx| this.prompt_open(cx)))
            .on_action(cx.listener(|this, _: &TogglePlay, _, cx| this.toggle_play(cx)))
            .on_action(cx.listener(|this, _: &SeekBack, _, cx| this.seek_by(-SEEK_SHORT, cx)))
            .on_action(cx.listener(|this, _: &SeekForward, _, cx| this.seek_by(SEEK_SHORT, cx)))
            .on_action(cx.listener(|this, _: &SeekBackLong, _, cx| this.seek_by(-SEEK_LONG, cx)))
            .on_action(cx.listener(|this, _: &SeekForwardLong, _, cx| this.seek_by(SEEK_LONG, cx)))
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
                    this.seek_by(-1.0 / 30.0, cx);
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
                cx.notify();
            }))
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
    }
}

impl Player {
    fn render_titlebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let meta = (self.ready()).then(|| {
            let mut parts = Vec::new();
            if self.snap.has_video && self.snap.video_size.0 > 0 {
                parts.push(format!("{}×{}", self.snap.video_size.0, self.snap.video_size.1));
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
                        .group_hover(id, |s| s.text_color(gpui::white())),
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
                    .child(
                        div()
                            .truncate()
                            .text_color(if self.title.is_empty() { theme::text_faint() } else { theme::text() })
                            .child(if self.title.is_empty() { SharedString::from("No file open") } else { self.title.clone() }),
                    )
                    .when_some(meta, |d, meta| {
                        d.child(
                            div()
                                .flex_none()
                                .font_family(MONO_FONT)
                                .text_size(px(11.5))
                                .text_color(theme::text_faint())
                                .child(meta),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .pr(px(8.))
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
                                cx.notify();
                            })),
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

        div()
            .id("stage")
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
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                // GPUI also "clicks" a focused element on Space/Enter key-up. Space
                // already toggles playback through its binding; don't toggle twice.
                if event.is_keyboard() || !this.ready() {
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
                            let rect = letterbox(bounds, image.size(0));
                            let _ = window.paint_image(rect, Corners::default(), image, 0, false);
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
            .when_some(self.osd.clone(), |d, text| d.child(render_osd(text, self.osd_gen)))
            .when(fullscreen, |d| d.child(self.render_overlay(window, cx)))
            .when(self.help, |d| d.child(self.render_help(cx)))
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

        div()
            .px(px(12.))
            .pt(px(4.))
            .pb(px(6.))
            .flex()
            .flex_col()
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
                            .tooltip(tip("Back 10 s", Some("J")))
                            .on_click(cx.listener(|this, _, _, cx| this.seek_by(-SEEK_LONG, cx))),
                    )
                    .child(
                        icon_button("forward", "forward", false)
                            .when(!ready, |d| d.opacity(0.4))
                            .tooltip(tip("Forward 10 s", Some("L")))
                            .on_click(cx.listener(|this, _, _, cx| this.seek_by(SEEK_LONG, cx))),
                    )
                    .child(div().w(px(6.)))
                    .child(
                        icon_button("mute", volume_icon, false)
                            .tooltip(tip(if self.muted { "Unmute" } else { "Mute" }, Some("M")))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
                    )
                    .child(self.render_volume_slider(cx))
                    .child(
                        div()
                            .ml(px(12.))
                            .flex()
                            .items_baseline()
                            .gap(px(6.))
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .child(div().text_color(theme::text()).child(format_time(position, duration)))
                            .child(div().text_color(theme::text_faint()).child("/"))
                            .child(div().text_color(theme::text_faint()).child(format_time(duration, duration))),
                    )
                    .child(div().flex_1())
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
                    this.begin_drag(Drag::Seek, event.position.x, cx);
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
                                .rounded(px(4.))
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
                    .rounded(px(6.))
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
                        .rounded(px(8.))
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
                                .text_size(px(11.))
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
                                .rounded(px(5.))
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
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .child(
                // Oversized film outline as quiet texture, pushed off to the right.
                div()
                    .absolute()
                    .right(relative(0.08))
                    .top(relative(0.18))
                    .child(svg().path("icons/film.svg").size(px(240.)).text_color(theme::hover())),
            )
            .child(
                div()
                    .pl(relative(0.09))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .max_w(px(460.))
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(11.))
                            .text_color(theme::accent())
                            .child("NO MEDIA"),
                    )
                    .child(
                        div()
                            .text_size(px(24.))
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
                    .child(div().font_family(MONO_FONT).text_size(px(11.)).text_color(theme::text_faint()).child("OPENING"))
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
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(11.))
                                .text_color(theme::accent())
                                .child("CAN'T PLAY THIS FILE"),
                        ),
                )
                .child(
                    div()
                        .text_size(px(20.))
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
                .child(div().font_family(MONO_FONT).text_size(px(11.)).text_color(theme::accent()).child("AUDIO"))
                .child(div().text_size(px(22.)).font_weight(FontWeight::SEMIBOLD).child(self.title.clone())),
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
                    .rounded(px(10.))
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
                    .children(SHORTCUTS.iter().map(|(group, rows)| {
                        div()
                            .px(px(16.))
                            .py(px(12.))
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.))
                                    .text_color(theme::text_faint())
                                    .child(group.to_uppercase()),
                            )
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

fn brand_mark() -> impl IntoElement {
    // The flame mark's view box is 190x150.
    svg().flex_none().path("icons/ember.svg").w(px(19.)).h(px(15.)).text_color(theme::accent())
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
        .rounded(px(6.))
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
        .rounded(px(6.))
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
        .rounded(px(6.))
        .border_1()
        .border_color(theme::border_strong())
        .text_color(theme::text())
        .cursor_pointer()
        .hover(|s| s.bg(theme::hover()))
        .active(|s| s.bg(theme::active()))
        .child(label)
}

fn kbd(keys: &str) -> impl IntoElement {
    div()
        .flex_none()
        .px(px(6.))
        .h(px(20.))
        .flex()
        .items_center()
        .rounded(px(4.))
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
        .rounded(px(6.))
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
            .rounded(px(6.))
            .font_family(UI_FONT)
            .text_size(px(12.))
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

fn format_rate(rate: f64) -> String {
    let text = format!("{rate:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    format!("{text}×")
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
