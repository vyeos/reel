//! The playback engine: one native backend per operating system behind a common API.
//!
//! - Windows: Media Foundation's Media Engine, on its own thread ([`windows`]).
//! - macOS: AVFoundation's `AVPlayer`, pumped from the main thread ([`macos`]),
//!   because AppKit-era AVFoundation objects are main-thread only.
//! - Linux: GStreamer's `playbin`, on its own thread ([`linux`]).
//!
//! Every backend demuxes, decodes (in hardware where the OS can), plays audio and
//! keeps A/V in sync itself. What they all hand the UI is the same: the newest
//! frame as BGRA pixels, already scaled to the size it is shown at, cropped and
//! rotated (or on Windows, left on the graphics card, [`on_card`]), plus a [`Snapshot`] of the playback state. Subtitles are read by Reel
//! itself ([`subtitles`]), so they are the same everywhere; the UI draws them.

use std::path::PathBuf;
#[cfg(windows)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::crop::Region;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod on_card;
mod peek;
mod subtitles;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use on_card::CardFrame;
pub use peek::{Peek, View};

/// A decoded, display-ready frame in BGRA order (what GPUI's `RenderImage` expects).
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Status {
    #[default]
    Idle,
    Loading,
    Ready,
    Error(String),
}

/// A sound or subtitle track that can be picked.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// Ready to show: "English", "Commentary (English)", "Track 2", "holiday.srt".
    pub name: String,
    /// Language code as the file gives it, when it does.
    pub language: Option<String>,
    /// False for subtitles stored as pictures (Blu-ray, DVD), which can't be shown.
    pub readable: bool,
}

/// Everything the UI needs to know about playback, published by the backend.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub status: Status,
    /// How many files have been opened so far, counting this one: tells a snapshot of
    /// the last file from one of the next. The most there is when the engine itself
    /// couldn't start, since that is news about every file.
    pub opened: u32,
    pub duration: f64,
    pub position: f64,
    pub paused: bool,
    pub ended: bool,
    pub has_video: bool,
    pub has_audio: bool,
    /// Display size of the video (pixel aspect ratio applied), before rotation.
    pub video_size: (u32, u32),
    /// Frames per second of the picture; 0 when unknown (or there is no picture).
    pub frame_rate: f64,
    pub audio_tracks: Arc<[Track]>,
    /// The track playing, an index into `audio_tracks`.
    pub audio_track: usize,
    /// The file's own subtitles, then `.srt` files found beside it or added.
    pub subtitle_tracks: Arc<[Track]>,
    /// The subtitles shown, an index into `subtitle_tracks`; `None` when off.
    pub subtitle_track: Option<usize>,
    /// The subtitle to draw over the picture now: plain text, lines split by `\n`.
    pub subtitle: Option<Arc<str>>,
    /// Why subtitles that were asked for can't be shown.
    pub subtitle_error: Option<String>,
}

impl Snapshot {
    /// Whether the UI has something new to show compared to `last`. While
    /// playing, the position alone doesn't count: frames and a slow clock carry it.
    fn news(&self, last: &Snapshot, playing: bool) -> bool {
        if playing {
            let last = Snapshot { position: self.position, ..last.clone() };
            *self != last
        } else {
            self != last
        }
    }
}

#[derive(Debug)]
pub enum Command {
    Open(PathBuf),
    /// Opens a file and starts playing at a time (seconds), without showing the start first.
    OpenAt(PathBuf, f64),
    Play,
    Pause,
    /// Absolute seek. `fast` seeks to the nearest keyframe (used while scrubbing).
    Seek { to: f64, fast: bool },
    SeekBy(f64),
    FrameStep,
    /// Pauses and goes back one frame.
    FrameBack,
    SetRate(f64),
    SetVolume(f64),
    SetMuted(bool),
    SetRotation(u16),
    /// Size in device pixels of the area the video is shown in.
    SetViewport(u32, u32),
    /// Shows (and captures) only this part of the picture, or all of it. Frames
    /// come out cropped, then rotated.
    SetCrop(Option<Region>),
    /// Sends back the frame on screen at the video's own size, cropped and turned
    /// the way it is shown. A backend that has no frame drops the sender without
    /// answering, and the UI saves the frame it shows instead.
    Capture(flume::Sender<Frame>),
    /// Lets go of the open file so it can be replaced on disk, and waits in the
    /// loading state for the next `Open`.
    Release,
    /// Plays another of `Snapshot::audio_tracks`.
    SetAudioTrack(usize),
    /// Shows one of `Snapshot::subtitle_tracks`, or none.
    SetSubtitleTrack(Option<usize>),
    /// Adds a subtitle file to the tracks and shows it.
    AddSubtitles(PathBuf),
    /// Whether frames may stay on the graphics card ([`Engine::take_card_frame`]): only
    /// a window that can draw them from there wants them. Off to begin with, and
    /// where it doesn't work the engine goes on without.
    #[cfg(windows)]
    LeaveOnCard(bool),
    /// Acts as if the graphics card's decoder had just failed. For the tests: a real
    /// one can't be made to.
    #[cfg(windows)]
    #[allow(dead_code)]
    LoseGraphics,
}

#[allow(dead_code)] // `Event` is only sent by the Windows backend.
pub(crate) enum Msg {
    Cmd(Command),
    /// What happened, and in which of the engines there have been.
    Event { engine: u32, event: u32 },
    /// Something the engine asked for on another thread is there.
    Nudge,
    Quit,
}

pub struct Shared {
    pub state: Mutex<Snapshot>,
    /// Latest frame not yet picked up by the UI. Only ever one: if the UI is
    /// late, the stale frame is replaced instead of queued.
    pub frame: Mutex<Option<Frame>>,
    /// The same for a frame that stayed on the graphics card.
    #[cfg(windows)]
    card_frame: Mutex<Option<CardFrame>>,
    /// Textures of such frames were let go of: see [`Shared::take_freed`].
    #[cfg(windows)]
    freed: AtomicBool,
    /// Frames handed over since the window was last drawn; see [`Shared::unseen`].
    undrawn: AtomicU32,
}

/// The value of `Shared::undrawn` until the UI has drawn once: nothing to go by yet.
const NEVER_DRAWN: u32 = u32::MAX;

impl Shared {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(Snapshot::default()),
            frame: Mutex::new(None),
            #[cfg(windows)]
            card_frame: Mutex::new(None),
            #[cfg(windows)]
            freed: AtomicBool::new(false),
            undrawn: AtomicU32::new(NEVER_DRAWN),
        })
    }

    /// Hands a frame to the UI, replacing one it has not picked up.
    fn put_frame(&self, frame: Frame) {
        *self.frame.lock().unwrap() = Some(frame);
        #[cfg(windows)]
        self.card_frame.lock().unwrap().take();
        self.count_frame();
    }

    #[cfg(windows)]
    fn put_card(&self, frame: CardFrame) {
        *self.card_frame.lock().unwrap() = Some(frame);
        self.frame.lock().unwrap().take();
        self.count_frame();
    }

    /// Whether the engine has let go of textures since this was asked last. Their
    /// memory is only free once the window has closed them too, which it otherwise
    /// does when it draws.
    #[cfg(windows)]
    #[allow(dead_code)] // The tests and examples use only some of it.
    pub fn take_freed(&self) -> bool {
        self.freed.swap(false, Ordering::Relaxed)
    }

    /// The window was drawn.
    pub fn painted(&self) {
        self.undrawn.store(0, Ordering::Relaxed);
    }

    fn count_frame(&self) {
        let one_more = |n| if n < NEVER_DRAWN - 1 { Some(n + 1) } else { None };
        let _ = self.undrawn.try_update(Ordering::Relaxed, Ordering::Relaxed, one_more);
    }

    /// Whether frames are going nowhere: the window stopped drawing them (it is
    /// hidden, minimised or covered). The backend then only makes one now and
    /// then, which is how it finds out that the window is back.
    fn unseen(&self) -> bool {
        const PATIENCE: u32 = 6;
        (PATIENCE..NEVER_DRAWN).contains(&self.undrawn.load(Ordering::Relaxed))
    }
}

/// How often a hidden window still gets a frame, in case it is back.
const UNSEEN_INTERVAL: Duration = Duration::from_millis(250);

/// A cheap handle that can send commands from anywhere (e.g. paint callbacks).
#[derive(Clone)]
pub struct CommandSender {
    tx: Sender<Msg>,
    kick: flume::Sender<()>,
}

impl CommandSender {
    pub fn send(&self, command: Command) {
        let _ = self.tx.send(Msg::Cmd(command));
        let _ = self.kick.try_send(());
    }
}

pub struct Engine {
    tx: Sender<Msg>,
    kick: flume::Sender<()>,
    kicked: flume::Receiver<()>,
    pub shared: Arc<Shared>,
    #[cfg(not(target_os = "macos"))]
    thread: Option<std::thread::JoinHandle<()>>,
    #[cfg(target_os = "macos")]
    backend: std::cell::RefCell<macos::Backend>,
    #[cfg(target_os = "macos")]
    rx: mpsc::Receiver<Msg>,
}

impl Engine {
    /// Starts the engine (on Windows, its thread: the rest waits for the first file).
    /// `wake` is signalled whenever there is a new frame or state change for the UI to
    /// pick up.
    pub fn spawn(wake: flume::Sender<()>) -> Self {
        let (tx, rx) = mpsc::channel();
        let shared = Shared::new();
        let (kick, kicked) = flume::bounded(1);

        #[cfg(not(target_os = "macos"))]
        {
            #[cfg(windows)]
            use self::windows::run;
            #[cfg(target_os = "linux")]
            use self::linux::run;

            let thread = {
                let tx = tx.clone();
                let shared = shared.clone();
                std::thread::Builder::new()
                    .name("media-engine".into())
                    .spawn(move || run(rx, tx, shared, wake))
                    .expect("failed to start media engine thread")
            };
            Self { tx, kick, kicked, shared, thread: Some(thread) }
        }

        #[cfg(target_os = "macos")]
        {
            let backend = std::cell::RefCell::new(macos::Backend::new(shared.clone(), wake, kick.clone()));
            Self { tx, kick, kicked, shared, backend, rx }
        }
    }

    pub fn send(&self, command: Command) {
        let _ = self.tx.send(Msg::Cmd(command));
        let _ = self.kick.try_send(());
    }

    pub fn sender(&self) -> CommandSender {
        CommandSender { tx: self.tx.clone(), kick: self.kick.clone() }
    }

    /// The newest frame, if there is one the UI hasn't taken yet.
    pub fn take_frame(&self) -> Option<Frame> {
        self.shared.frame.lock().unwrap().take()
    }

    /// The same for a frame that stayed on the graphics card.
    #[cfg(windows)]
    pub fn take_card_frame(&self) -> Option<CardFrame> {
        self.shared.card_frame.lock().unwrap().take()
    }

    /// Tells the engine the window was drawn. While it isn't (hidden, minimised),
    /// the engine stops making frames and the sound goes on.
    pub fn painted(&self) {
        self.shared.painted();
    }

    /// Signalled when a command is waiting, so a backend that is pumped can act
    /// on it at once instead of at its next turn (see [`first_of`]).
    pub fn kicked(&self) -> flume::Receiver<()> {
        self.kicked.clone()
    }

    /// Backends that must run on the UI thread (macOS) do their work here, and
    /// say how long until they want to be called again. Backends with their own
    /// thread return `None` and never need pumping.
    pub fn pump(&self) -> Option<Duration> {
        #[cfg(target_os = "macos")]
        {
            let mut backend = self.backend.borrow_mut();
            for msg in self.rx.try_iter() {
                if let Msg::Cmd(cmd) = msg {
                    backend.handle(cmd);
                }
            }
            Some(backend.tick())
        }
        #[cfg(not(target_os = "macos"))]
        None
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Quit);
        #[cfg(not(target_os = "macos"))]
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        #[cfg(target_os = "macos")]
        self.backend.borrow_mut().shutdown();
    }
}

/// Finishes with whichever of the two is ready first.
pub async fn first_of(a: impl Future<Output = ()>, b: impl Future<Output = ()>) {
    let (mut a, mut b) = (std::pin::pin!(a), std::pin::pin!(b));
    std::future::poll_fn(|cx| {
        if a.as_mut().poll(cx).is_ready() { std::task::Poll::Ready(()) } else { b.as_mut().poll(cx) }
    })
    .await
}

#[cfg(not(target_os = "macos"))]
fn publish_error(shared: &Shared, wake: &flume::Sender<()>, message: String) {
    let mut state = shared.state.lock().unwrap();
    (state.status, state.opened) = (Status::Error(message), u32::MAX);
    drop(state);
    let _ = wake.try_send(());
}

/// Size the decoder should produce: the video's display size, shrunk to fit the
/// viewport. Never upscaled, since the GPU does that for free when compositing.
#[allow(dead_code)]
fn output_size(display: (u32, u32), viewport: (u32, u32), rotation: u16) -> (u32, u32) {
    let (dw, dh) = display;
    let (mut vw, mut vh) = viewport;
    if rotation % 180 == 90 {
        std::mem::swap(&mut vw, &mut vh);
    }
    let scale = if vw > 0 && vh > 0 && dw > 0 && dh > 0 {
        (vw as f64 / dw as f64).min(vh as f64 / dh as f64).min(1.0)
    } else {
        1.0
    };
    // Even sizes keep every scaler (and chroma subsampling) happy.
    let even = |v: f64| ((v.round() as u32).max(2) + 1) & !1;
    (even(dw as f64 * scale), even(dh as f64 * scale))
}

/// Display size of the part of the picture that is shown.
fn cropped_size((w, h): (u32, u32), crop: Option<Region>) -> (u32, u32) {
    match crop {
        Some(c) => (
            ((w as f32 * (c.right - c.left)).round() as u32).max(2),
            ((h as f32 * (c.bottom - c.top)).round() as u32).max(2),
        ),
        None => (w, h),
    }
}

/// The size to make the whole picture at (upright, `display` pixels) so that the part
/// of it that is shown fits `room` once it is turned.
fn whole_size(display: (u32, u32), crop: Option<Region>, room: (u32, u32), rotation: u16) -> (u32, u32) {
    let part = cropped_size(display, crop);
    let shown = output_size(part, room, rotation);
    let scaled = |whole: u32, part: u32, shown: u32| match crop {
        None => shown,
        Some(_) if shown >= part => whole,
        Some(_) => (u64::from(whole) * u64::from(shown)).div_ceil(u64::from(part)) as u32,
    };
    (scaled(display.0, part.0, shown.0), scaled(display.1, part.1, shown.1))
}

/// Copies a BGRA surface into a tightly packed buffer, rotating clockwise by
/// `rotation` degrees. Rotations by 90/270 are done in cache-sized tiles.
fn copy_rotated(src: &[u8], pitch: usize, w: u32, h: u32, rotation: u16) -> Frame {
    let (w, h) = (w as usize, h as usize);
    let row_bytes = w * 4;
    let (out_w, out_h) = if rotation % 180 == 90 { (h, w) } else { (w, h) };
    let mut data = vec![0u8; out_w * out_h * 4];

    match rotation {
        180 => {
            for y in 0..h {
                let dst_row = &mut data[(h - 1 - y) * row_bytes..(h - y) * row_bytes];
                let src_row = &src[y * pitch..y * pitch + row_bytes];
                for (d, s) in dst_row.chunks_exact_mut(4).rev().zip(src_row.chunks_exact(4)) {
                    d.copy_from_slice(s);
                }
            }
        }
        90 | 270 => {
            const TILE: usize = 32;
            for ty in (0..h).step_by(TILE) {
                for tx in (0..w).step_by(TILE) {
                    for y in ty..(ty + TILE).min(h) {
                        for x in tx..(tx + TILE).min(w) {
                            let (dx, dy) = if rotation == 90 { (h - 1 - y, x) } else { (y, w - 1 - x) };
                            let i = (dy * out_w + dx) * 4;
                            let s = y * pitch + x * 4;
                            data[i..i + 4].copy_from_slice(&src[s..s + 4]);
                        }
                    }
                }
            }
        }
        _ => {
            for y in 0..h {
                data[y * row_bytes..(y + 1) * row_bytes].copy_from_slice(&src[y * pitch..y * pitch + row_bytes]);
            }
        }
    }

    Frame { width: out_w as u32, height: out_h as u32, data }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames are decoded at the size they are shown, never larger: the GPU
    /// scales up for free, and a frame costs width × height × 4 bytes.
    #[test]
    fn frames_fit_the_viewport_and_are_never_upscaled() {
        // A 4K video in a 1280×720 window comes out at 1280×720.
        assert_eq!(output_size((3840, 2160), (1280, 720), 0), (1280, 720));
        // Turned sideways it must fit 720 wide once turned: decoded at 720×406
        // (sizes are rounded up to even), shown as 406×720.
        assert_eq!(output_size((3840, 2160), (1280, 720), 90), (720, 406));
        // A small video in a large window keeps its own size.
        assert_eq!(output_size((640, 360), (2560, 1440), 0), (640, 360));
        // Before the viewport is known, the video's own size.
        assert_eq!(output_size((1920, 1080), (0, 0), 0), (1920, 1080));
    }

    #[test]
    fn rotating_a_copy_turns_it() {
        // 2×1 BGRA, padded rows: pitch 12 bytes.
        let src = [1, 1, 1, 1, 2, 2, 2, 2, 0, 0, 0, 0];
        let turned = copy_rotated(&src, 12, 2, 1, 90);
        assert_eq!((turned.width, turned.height), (1, 2));
        assert_eq!(turned.data, [1, 1, 1, 1, 2, 2, 2, 2]);
        let flipped = copy_rotated(&src, 12, 2, 1, 180);
        assert_eq!(flipped.data, [2, 2, 2, 2, 1, 1, 1, 1]);
    }
}
