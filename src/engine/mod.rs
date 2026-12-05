//! The playback engine: one native backend per operating system behind a common API.
//!
//! - Windows: Media Foundation's Media Engine, on its own thread ([`windows`]).
//! - macOS: AVFoundation's `AVPlayer`, pumped from the main thread ([`macos`]),
//!   because AppKit-era AVFoundation objects are main-thread only.
//! - Linux: GStreamer's `playbin`, on its own thread ([`linux`]).
//!
//! Every backend demuxes, decodes (in hardware where the OS can), plays audio and
//! keeps A/V in sync itself. What they all hand the UI is the same: the newest
//! frame as BGRA pixels, already scaled to the size it is shown at and rotated,
//! plus a [`Snapshot`] of the playback state.

use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::crop::Region;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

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

/// Everything the UI needs to know about playback, published by the backend.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub status: Status,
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
}

#[derive(Debug)]
pub enum Command {
    Open(PathBuf),
    Play,
    Pause,
    /// Absolute seek. `fast` seeks to the nearest keyframe (used while scrubbing).
    Seek { to: f64, fast: bool },
    SeekBy(f64),
    FrameStep,
    SetRate(f64),
    SetVolume(f64),
    SetMuted(bool),
    SetRotation(u16),
    /// Size in device pixels of the area the video is shown in.
    SetViewport(u32, u32),
    /// Shows (and captures) only this part of the picture, or all of it. Frames
    /// come out cropped, then rotated. Only the Windows backend acts on it (see
    /// [`crate::crop::SUPPORTED`]).
    SetCrop(Option<Region>),
    /// Sends back the frame on screen at the video's own size, turned the way it
    /// is shown. A backend that can't (only Windows can for now) drops the sender
    /// without answering, and the UI saves the frame it shows instead.
    Capture(flume::Sender<Frame>),
    /// Lets go of the open file so it can be replaced on disk, and waits in the
    /// loading state for the next `Open`. Only the Windows backend acts on it
    /// (trimming, its only user, is Windows-only for now).
    Release,
}

#[allow(dead_code)] // `Event` is only sent by the Windows backend.
pub(crate) enum Msg {
    Cmd(Command),
    Event(u32),
    Quit,
}

pub struct Shared {
    pub state: Mutex<Snapshot>,
    /// Latest frame not yet picked up by the UI. Only ever one: if the UI is
    /// late, the stale frame is replaced instead of queued.
    pub frame: Mutex<Option<Frame>>,
}

impl Shared {
    fn new() -> Arc<Self> {
        Arc::new(Self { state: Mutex::new(Snapshot::default()), frame: Mutex::new(None) })
    }
}

/// A cheap handle that can send commands from anywhere (e.g. paint callbacks).
#[derive(Clone)]
pub struct CommandSender(Sender<Msg>);

impl CommandSender {
    pub fn send(&self, command: Command) {
        let _ = self.0.send(Msg::Cmd(command));
    }
}

pub struct Engine {
    tx: Sender<Msg>,
    pub shared: Arc<Shared>,
    #[cfg(not(target_os = "macos"))]
    thread: Option<std::thread::JoinHandle<()>>,
    #[cfg(target_os = "macos")]
    backend: std::cell::RefCell<macos::Backend>,
    #[cfg(target_os = "macos")]
    rx: mpsc::Receiver<Msg>,
}

impl Engine {
    /// Starts the engine. `wake` is signalled whenever there is a new frame or
    /// state change for the UI to pick up.
    pub fn spawn(wake: flume::Sender<()>) -> Self {
        let (tx, rx) = mpsc::channel();
        let shared = Shared::new();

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
            Self { tx, shared, thread: Some(thread) }
        }

        #[cfg(target_os = "macos")]
        {
            let backend = std::cell::RefCell::new(macos::Backend::new(shared.clone(), wake));
            Self { tx, shared, backend, rx }
        }
    }

    pub fn send(&self, command: Command) {
        let _ = self.tx.send(Msg::Cmd(command));
    }

    pub fn sender(&self) -> CommandSender {
        CommandSender(self.tx.clone())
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

fn publish_error(shared: &Shared, wake: &flume::Sender<()>, message: String) {
    shared.state.lock().unwrap().status = Status::Error(message);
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
