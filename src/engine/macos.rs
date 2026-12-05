//! macOS backend: AVFoundation's `AVPlayer`.
//!
//! `AVPlayer` decodes (VideoToolbox, in hardware), plays audio and keeps A/V in
//! sync on its own threads. Its objects are main-thread only, so this backend
//! has no thread of its own: the UI calls [`Backend::tick`] through
//! `Engine::pump` and sleeps for as long as it asks.
//!
//! Frames come from an `AVPlayerItemVideoOutput` that asks for BGRA buffers at
//! the size the video is shown at, so AVFoundation does the scaling on the GPU
//! and only that many pixels are copied out.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{AnyThread, MainThreadMarker};
use objc2_av_foundation::{
    AVPlayer, AVPlayerActionAtItemEnd, AVPlayerItem, AVPlayerItemStatus, AVPlayerItemVideoOutput,
    AVPlayerTimeControlStatus,
};
use objc2_core_foundation::CFString;
use objc2_core_media::{CMTime, kCMTimePositiveInfinity, kCMTimeZero};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelBufferHeightKey, kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};

use super::{Command, Shared, Snapshot, Status, copy_rotated, output_size};

const PLAYING_TICK: Duration = Duration::from_millis(8);
const PAUSED_TICK: Duration = Duration::from_millis(40);
const IDLE_TICK: Duration = Duration::from_millis(250);

pub(crate) struct Backend {
    shared: Arc<Shared>,
    wake: flume::Sender<()>,
    mtm: MainThreadMarker,
    player: Retained<AVPlayer>,
    item: Option<Retained<AVPlayerItem>>,
    output: Option<Retained<AVPlayerItemVideoOutput>>,
    /// Size the current output was created for.
    output_dims: (u32, u32),
    /// Newest buffer, kept while paused so a rotation can be redrawn. Let go
    /// while playing, where the next one comes a frame later anyway: holding
    /// it keeps one more of AVFoundation's frame buffers out of its pool.
    last_buffer: Option<Retained<CVPixelBuffer>>,
    loaded: bool,
    snapshot: Snapshot,
    rate: f32,
    pending_seek: Option<(f64, bool)>,
    seeking: Arc<AtomicBool>,
    viewport: (u32, u32),
    rotation: u16,
    redraw: bool,
    last_publish: Instant,
}

impl Backend {
    pub(crate) fn new(shared: Arc<Shared>, wake: flume::Sender<()>) -> Self {
        let mtm = MainThreadMarker::new().expect("the macOS media engine must be created on the main thread");
        let player = unsafe { AVPlayer::new(mtm) };
        unsafe { player.setActionAtItemEnd(AVPlayerActionAtItemEnd::Pause) };
        Self {
            shared,
            wake,
            mtm,
            player,
            item: None,
            output: None,
            output_dims: (0, 0),
            last_buffer: None,
            loaded: false,
            snapshot: Snapshot::default(),
            rate: 1.0,
            pending_seek: None,
            seeking: Arc::new(AtomicBool::new(false)),
            viewport: (0, 0),
            rotation: 0,
            redraw: false,
            last_publish: Instant::now(),
        }
    }

    pub(crate) fn shutdown(&mut self) {
        unsafe {
            self.player.pause();
            self.player.replaceCurrentItemWithPlayerItem(None);
        }
        self.item = None;
        self.output = None;
        self.last_buffer = None;
    }

    fn playing(&self) -> bool {
        self.loaded && !self.snapshot.paused && !self.snapshot.ended
    }

    pub(crate) fn handle(&mut self, cmd: Command) {
        unsafe {
            match cmd {
                Command::Open(path) => self.open(path),
                Command::Play if self.loaded => {
                    if self.snapshot.ended {
                        self.player.seekToTime(kCMTimeZero);
                        self.snapshot.ended = false;
                    }
                    self.player.setRate(self.rate);
                }
                Command::Pause if self.loaded => self.player.pause(),
                Command::Seek { to, fast } if self.loaded => self.pending_seek = Some((to, fast)),
                Command::SeekBy(delta) if self.loaded => {
                    let base = self.pending_seek.map(|(t, _)| t).unwrap_or_else(|| self.player.currentTime().seconds());
                    self.pending_seek = Some((base + delta, false));
                }
                Command::FrameStep if self.loaded => {
                    self.player.pause();
                    if let Some(item) = &self.item {
                        item.stepByCount(1);
                    }
                }
                Command::SetRate(rate) => {
                    self.rate = rate as f32;
                    if self.playing() {
                        self.player.setRate(self.rate);
                    }
                }
                Command::SetVolume(volume) => self.player.setVolume(volume.clamp(0.0, 1.0) as f32),
                Command::SetMuted(muted) => self.player.setMuted(muted),
                Command::SetRotation(rotation) => {
                    self.rotation = rotation % 360;
                    self.redraw = true;
                    // Paused with no buffer kept (it was let go while playing):
                    // re-seek in place for one, as `ensure_output` does.
                    if self.loaded && !self.playing() && self.last_buffer.is_none() && self.pending_seek.is_none() {
                        self.pending_seek = Some((self.player.currentTime().seconds(), false));
                    }
                }
                Command::SetViewport(w, h) => {
                    if (w, h) != self.viewport {
                        self.viewport = (w, h);
                        self.redraw = true;
                    }
                }
                _ => {}
            }
        }
    }

    fn open(&mut self, path: PathBuf) {
        self.loaded = false;
        self.pending_seek = None;
        self.output = None;
        self.output_dims = (0, 0);
        self.last_buffer = None;
        self.snapshot = Snapshot { status: Status::Loading, paused: true, ..Default::default() };
        *self.shared.frame.lock().unwrap() = None;
        self.publish(true);

        unsafe {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            let item = AVPlayerItem::playerItemWithURL(&url, self.mtm);
            self.player.replaceCurrentItemWithPlayerItem(Some(&item));
            self.item = Some(item);
        }
    }

    /// Does all pending work and says when it wants to run again.
    pub(crate) fn tick(&mut self) -> Duration {
        let Some(item) = self.item.clone() else {
            return IDLE_TICK;
        };

        unsafe {
            if !self.loaded {
                let status = item.status();
                if status == AVPlayerItemStatus::ReadyToPlay {
                    self.on_ready(&item);
                } else if status == AVPlayerItemStatus::Failed {
                    let reason = item
                        .error()
                        .map(|e| e.localizedDescription().to_string())
                        .unwrap_or_else(|| "Playback failed for an unknown reason.".into());
                    self.snapshot.status = Status::Error(format!("This file can't be played. {reason}"));
                    self.item = None;
                    self.publish(true);
                    return IDLE_TICK;
                } else {
                    return PAUSED_TICK;
                }
            }

            self.apply_seek();
            self.ensure_output(&item);

            let mut new_frame = false;
            if let Some(output) = &self.output {
                let now = item.currentTime();
                if output.hasNewPixelBufferForItemTime(now) {
                    if let Some(buffer) = output.copyPixelBufferForItemTime_itemTimeForDisplay(now, std::ptr::null_mut()) {
                        self.last_buffer = Some(buffer);
                        self.redraw = true;
                    }
                }
            }
            if self.redraw {
                self.redraw = false;
                if let Some(frame) = self.last_buffer.as_deref().and_then(|b| read_frame(b, self.rotation)) {
                    *self.shared.frame.lock().unwrap() = Some(frame);
                    new_frame = true;
                }
            }
            if self.playing() {
                self.last_buffer = None;
            }

            let duration = item.duration().seconds();
            self.snapshot.duration = if duration.is_finite() && duration > 0.0 { duration } else { 0.0 };
            self.snapshot.position = item.currentTime().seconds().max(0.0);
            self.snapshot.paused = self.player.timeControlStatus() == AVPlayerTimeControlStatus::Paused;
            self.snapshot.ended = self.snapshot.paused
                && self.snapshot.duration > 0.0
                && self.snapshot.position >= self.snapshot.duration - 0.05
                && !self.seeking.load(Ordering::Acquire)
                && self.pending_seek.is_none();

            let clock_due = self.last_publish.elapsed() >= Duration::from_millis(200);
            self.publish(new_frame || clock_due);
        }

        if self.playing() { PLAYING_TICK } else { PAUSED_TICK }
    }

    unsafe fn on_ready(&mut self, item: &AVPlayerItem) {
        self.loaded = true;
        let size = unsafe { item.presentationSize() };
        let (w, h) = (size.width.round().max(0.0) as u32, size.height.round().max(0.0) as u32);
        self.snapshot.status = Status::Ready;
        self.snapshot.has_video = w > 0 && h > 0;
        // AVPlayerItem exposes no cheap "has audio" flag; audio-only files are the
        // ones without a picture, and the UI only asks in that case.
        self.snapshot.has_audio = true;
        self.snapshot.video_size = (w, h);
        unsafe { self.player.setRate(self.rate) };
        self.redraw = true;
    }

    /// Starts the newest pending seek once the previous one has finished, so
    /// scrubbing never builds up a queue of seeks.
    unsafe fn apply_seek(&mut self) {
        let Some((to, fast)) = self.pending_seek else { return };
        if self.seeking.load(Ordering::Acquire) {
            return;
        }
        self.pending_seek = None;
        let to = to.clamp(0.0, self.snapshot.duration.max(0.0));
        self.snapshot.ended = false;
        self.seeking.store(true, Ordering::Release);
        let seeking = self.seeking.clone();
        let done = RcBlock::new(move |_finished: Bool| seeking.store(false, Ordering::Release));
        unsafe {
            let tolerance = if fast { kCMTimePositiveInfinity } else { kCMTimeZero };
            self.player.seekToTime_toleranceBefore_toleranceAfter_completionHandler(
                CMTime::with_seconds(to, 600),
                tolerance,
                tolerance,
                &done,
            );
        }
    }

    /// (Re)creates the video output when the size the video is shown at changes.
    unsafe fn ensure_output(&mut self, item: &AVPlayerItem) {
        if !self.snapshot.has_video {
            return;
        }
        let dims = output_size(self.snapshot.video_size, self.viewport, self.rotation);
        if self.output.is_some() && dims == self.output_dims {
            return;
        }
        unsafe {
            if let Some(old) = self.output.take() {
                item.removeOutput(&old);
            }
            let output = AVPlayerItemVideoOutput::initWithPixelBufferAttributes(
                AVPlayerItemVideoOutput::alloc(),
                Some(&pixel_buffer_attributes(dims)),
            );
            item.addOutput(&output);
            self.output = Some(output);
            self.output_dims = dims;

            // A new output only sees frames decoded after it was added. While
            // paused nothing new is decoded, so re-seek in place to get one.
            if !self.playing() && self.pending_seek.is_none() {
                self.pending_seek = Some((item.currentTime().seconds(), false));
            }
        }
    }

    fn publish(&mut self, force: bool) {
        let mut state = self.shared.state.lock().unwrap();
        let changed = state.status != self.snapshot.status
            || state.paused != self.snapshot.paused
            || state.ended != self.snapshot.ended
            || state.duration != self.snapshot.duration
            || state.video_size != self.snapshot.video_size
            || (!self.playing() && state.position != self.snapshot.position);
        if force || changed {
            *state = self.snapshot.clone();
            drop(state);
            self.last_publish = Instant::now();
            let _ = self.wake.try_send(());
        }
    }
}

fn pixel_buffer_attributes((w, h): (u32, u32)) -> Retained<NSDictionary<NSString, AnyObject>> {
    // CFString and NSString are toll-free bridged.
    fn key(k: &CFString) -> &NSString {
        unsafe { &*(k as *const CFString as *const NSString) }
    }
    let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
    let width = NSNumber::new_u32(w);
    let height = NSNumber::new_u32(h);
    unsafe {
        NSDictionary::from_slices(
            &[
                key(kCVPixelBufferPixelFormatTypeKey),
                key(kCVPixelBufferWidthKey),
                key(kCVPixelBufferHeightKey),
            ],
            &[format.as_ref(), width.as_ref(), height.as_ref()],
        )
    }
}

fn read_frame(buffer: &CVPixelBuffer, rotation: u16) -> Option<super::Frame> {
    unsafe {
        if CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) != 0 {
            return None;
        }
        let w = CVPixelBufferGetWidth(buffer);
        let h = CVPixelBufferGetHeight(buffer);
        let pitch = CVPixelBufferGetBytesPerRow(buffer);
        let base = CVPixelBufferGetBaseAddress(buffer) as *const u8;
        let frame = (!base.is_null() && w > 0 && h > 0).then(|| {
            let src = std::slice::from_raw_parts(base, pitch * h);
            copy_rotated(src, pitch, w as u32, h as u32, rotation)
        });
        CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
        frame
    }
}

