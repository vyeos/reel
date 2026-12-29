//! macOS backend: AVFoundation's `AVPlayer`.
//!
//! `AVPlayer` decodes (VideoToolbox, in hardware), plays audio and keeps A/V in
//! sync on its own threads. Its objects are main-thread only, so this backend
//! has no thread of its own: the UI calls [`Backend::tick`] through
//! `Engine::pump` and sleeps for as long as it asks.
//!
//! Frames come from an `AVPlayerItemVideoOutput` that asks for BGRA buffers at
//! the size the video is shown at, so AVFoundation does the scaling on the GPU
//! and only that many pixels are copied out. They come the way the video is
//! stored: turning sideways ones upright and cropping happen in that copy.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{AnyThread, MainThreadMarker};
use objc2_av_foundation::{
    AVAsset, AVAssetReader, AVAssetReaderTrackOutput, AVAssetTrack, AVMediaCharacteristicAudible, AVMediaTypeAudio,
    AVMediaTypeVideo, AVPlayer, AVPlayerActionAtItemEnd, AVPlayerItem, AVPlayerItemStatus, AVPlayerItemTrack,
    AVPlayerItemVideoOutput, AVPlayerTimeControlStatus, AVURLAsset,
};
use objc2_core_foundation::CFString;
use objc2_core_media::{CMTime, CMTimeRange, kCMTimePositiveInfinity, kCMTimeZero};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelBufferHeightKey, kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};

use super::subtitles::Subtitles;
use super::{Command, Frame, Shared, Snapshot, Status, UNSEEN_INTERVAL, copy_rotated, cropped_size, output_size};
use crate::crop::Region;

const PLAYING_TICK: Duration = Duration::from_millis(8);
/// With nothing going on. Commands don't wait for it (see `Engine::kicked`).
const IDLE_TICK: Duration = Duration::from_millis(250);
/// How long after a command or a seek its result is looked for at the playing rate.
const SETTLE: Duration = Duration::from_millis(600);
/// How long a new output gets to come up with the frame of a paused video by itself.
const LATE_FRAME: Duration = Duration::from_millis(200);
/// Exact seeks that take longer than this show the keyframe before first.
const SLOW_SEEK: Duration = Duration::from_millis(150);

pub(crate) struct Backend {
    shared: Arc<Shared>,
    wake: flume::Sender<()>,
    mtm: MainThreadMarker,
    player: Retained<AVPlayer>,
    item: Option<Retained<AVPlayerItem>>,
    output: Option<Retained<AVPlayerItemVideoOutput>>,
    /// Size the current output was created for.
    output_dims: (u32, u32),
    path: PathBuf,
    /// Where to start once the file is understood.
    start_at: Option<f64>,
    /// Frames are not to be shown yet: the file is still going to where it starts.
    held: bool,
    /// The turn the file asks for, clockwise.
    own_turn: u16,
    /// Part of the picture that is shown, as it plays (upright).
    crop: Option<Region>,
    /// When the frame on screen is due, in seconds.
    frame_time: f64,
    /// Paused, and the output still owes the frame on screen, since then.
    owed_since: Option<Instant>,
    /// The output hasn't given a frame yet.
    untried: bool,
    /// How often it was reminded.
    reminders: u32,
    /// The player was told to step, and its frame isn't here yet.
    stepping: bool,
    subtitles: Subtitles,
    /// Newest buffer, kept while paused so a rotation can be redrawn. Let go
    /// while playing, where the next one comes a frame later anyway: holding
    /// it keeps one more of AVFoundation's frame buffers out of its pool.
    last_buffer: Option<Retained<CVPixelBuffer>>,
    loaded: bool,
    snapshot: Snapshot,
    rate: f32,
    pending_seek: Option<(f64, bool)>,
    /// A keyframe is being shown on the way to this moment.
    refine: Option<f64>,
    seeking: Arc<AtomicBool>,
    /// When the exact seek in flight began, and how long the last one took.
    exact_since: Option<Instant>,
    exact_took: Duration,
    busy_until: Instant,
    last_frame: Instant,
    viewport: (u32, u32),
    rotation: u16,
    redraw: bool,
    last_publish: Instant,
}

impl Backend {
    pub(crate) fn new(shared: Arc<Shared>, wake: flume::Sender<()>, kick: flume::Sender<()>) -> Self {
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
            path: PathBuf::new(),
            start_at: None,
            held: false,
            own_turn: 0,
            crop: None,
            frame_time: 0.0,
            owed_since: None,
            untried: false,
            reminders: 0,
            stepping: false,
            subtitles: Subtitles::new(move || {
                let _ = kick.try_send(());
            }),
            last_buffer: None,
            loaded: false,
            snapshot: Snapshot::default(),
            rate: 1.0,
            pending_seek: None,
            refine: None,
            seeking: Arc::new(AtomicBool::new(false)),
            exact_since: None,
            exact_took: Duration::ZERO,
            busy_until: Instant::now(),
            last_frame: Instant::now(),
            viewport: (0, 0),
            rotation: 0,
            redraw: false,
            last_publish: Instant::now(),
        }
    }

    pub(crate) fn shutdown(&mut self) {
        self.unload();
        self.subtitles.close();
    }

    /// Stops playing and lets go of the file.
    fn unload(&mut self) {
        unsafe {
            self.player.pause();
            self.player.replaceCurrentItemWithPlayerItem(None);
        }
        self.item = None;
        self.output = None;
        self.output_dims = (0, 0);
        self.last_buffer = None;
        self.loaded = false;
        self.pending_seek = None;
        self.refine = None;
        // A seek of the old file may still report back, to the old flag.
        self.seeking = Arc::new(AtomicBool::new(false));
        self.exact_since = None;
        self.exact_took = Duration::ZERO;
        self.start_at = None;
        self.held = false;
        self.own_turn = 0;
        self.frame_time = 0.0;
        self.owed_since = None;
        self.stepping = false;
        let opened = self.snapshot.opened;
        self.snapshot = Snapshot { status: Status::Loading, opened, paused: true, ..Default::default() };
        *self.shared.frame.lock().unwrap() = None;
    }

    fn playing(&self) -> bool {
        self.loaded && !self.snapshot.paused && !self.snapshot.ended
    }

    pub(crate) fn handle(&mut self, cmd: Command) {
        self.busy_until = Instant::now() + SETTLE;
        unsafe {
            match cmd {
                Command::Open(path) => self.open(path, None),
                Command::OpenAt(path, at) => self.open(path, Some(at).filter(|&at| at > 0.0)),
                Command::Release => {
                    self.unload();
                    self.subtitles.close();
                    self.publish(true);
                }
                Command::Play if self.loaded => {
                    if self.snapshot.ended {
                        self.player.seekToTime(kCMTimeZero);
                        self.snapshot.ended = false;
                    }
                    self.player.setRate(self.rate);
                }
                Command::Pause if self.loaded => self.player.pause(),
                Command::Seek { to, fast } if self.loaded => self.seek(to, fast),
                Command::SeekBy(delta) if self.loaded => self.seek(self.target() + delta, false),
                Command::FrameStep if self.loaded => self.step(1),
                Command::FrameBack if self.loaded => self.step(-1),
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
                    self.show_again();
                }
                Command::SetViewport(w, h) => {
                    if (w, h) != self.viewport {
                        self.viewport = (w, h);
                        self.redraw = true;
                    }
                }
                Command::SetCrop(crop) => {
                    let crop = crop.filter(|c| !c.is_full());
                    if std::mem::replace(&mut self.crop, crop) != crop {
                        self.show_again();
                    }
                }
                Command::Capture(reply) if self.loaded && self.snapshot.has_video => self.capture(reply),
                Command::SetAudioTrack(track) if self.loaded => {
                    if let Some(item) = self.item.clone().filter(|item| track < sounds(item)) {
                        self.play_sound(&item, track);
                    }
                }
                Command::SetSubtitleTrack(track) => self.subtitles.select(track, self.target()),
                Command::AddSubtitles(file) => self.subtitles.add(file, self.target()),
                _ => {}
            }
        }
    }

    /// Shows the frame on screen another way.
    fn show_again(&mut self) {
        self.redraw = true;
    }

    /// Pauses and goes a frame on (1) or back (-1).
    fn step(&mut self, frames: isize) {
        let Some(item) = self.item.clone() else { return };
        let frame = 1.0 / if self.snapshot.frame_rate > 0.0 { self.snapshot.frame_rate } else { 30.0 };
        unsafe { self.player.pause() };
        let still = self.pending_seek.is_none() && self.refine.is_none() && !self.seeking.load(Ordering::Acquire);
        let off = unsafe { item.currentTime().seconds() } - self.frame_time;
        if still && (self.stepping || off.abs() < 0.1 * frame) {
            self.stepping = true;
            // The output may keep quiet about it, right after a change of sound track.
            self.owed_since = Some(Instant::now());
            unsafe { item.stepByCount(frames) };
            return;
        }
        // The player steps from the time it is at, which may be in the middle of a frame
        // and would take it one too far. So go to where the wanted frame starts, or a
        // hair later: rounding must not end up on the one before.
        let from = if still { self.frame_time } else { self.target() };
        self.refine = None;
        self.pending_seek = Some((from + frames as f64 * frame + 0.001, false));
    }

    /// Where playback is going, or is.
    fn target(&self) -> f64 {
        let going = self.pending_seek.map(|(to, _)| to).or(self.refine);
        going.unwrap_or_else(|| unsafe { self.player.currentTime().seconds() })
    }

    /// Asks for a seek. An exact one can take a second in a large video, so when
    /// the last one was slow the keyframe near is shown on the way.
    fn seek(&mut self, to: f64, fast: bool) {
        let hurry = !fast && self.snapshot.has_video && self.exact_took > SLOW_SEEK;
        self.refine = hurry.then_some(to);
        self.pending_seek = Some((to, fast || hurry));
    }

    /// Plays one of the file's sound tracks and none of the others.
    #[allow(deprecated)] // The file is loaded, so the answers are there already.
    fn play_sound(&mut self, item: &AVPlayerItem, track: usize) {
        unsafe {
            let count = sounds(item);
            let group = AVMediaCharacteristicAudible.and_then(|c| item.asset().mediaSelectionGroupForMediaCharacteristic(c));
            match group.map(|g| (g.options(), g)) {
                Some((options, group)) if options.count() == count => {
                    item.selectMediaOption_inMediaSelectionGroup(Some(&options.objectAtIndex(track)), &group);
                }
                // Tracks that don't say they stand in for each other all play at once.
                _ => sound_tracks(item).iter().enumerate().for_each(|(n, t)| t.setEnabled(n == track)),
            }
        }
        self.snapshot.audio_track = track;
    }

    /// The sound track that plays when nothing was picked.
    #[allow(deprecated)]
    fn first_sound(&self, item: &AVPlayerItem) -> usize {
        unsafe {
            let group = AVMediaCharacteristicAudible.and_then(|c| item.asset().mediaSelectionGroupForMediaCharacteristic(c));
            if let Some(group) = group {
                let picked = item.currentMediaSelection().selectedMediaOptionInMediaSelectionGroup(&group);
                let place = picked.and_then(|picked| group.options().to_vec().into_iter().position(|o| o == picked));
                return place.unwrap_or(0);
            }
            sound_tracks(item).iter().position(|t| t.isEnabled()).unwrap_or(0)
        }
    }

    /// Reads the frame on screen from the file again, at its own size: what is on
    /// screen was made smaller. Off this thread, since it takes a moment.
    fn capture(&self, reply: flume::Sender<Frame>) {
        self.read_shown(move |frame| drop(reply.send(frame)));
    }

    fn read_shown(&self, use_it: impl FnOnce(Frame) + Send + 'static) {
        let (path, at) = (self.path.clone(), self.target());
        let (crop, turn) = (self.stored_crop(), (self.rotation + self.own_turn) % 360);
        let _ = std::thread::Builder::new().name("capture".into()).spawn(move || {
            let frame = objc2::rc::autoreleasepool(|_| unsafe {
                // At its own size, and that very frame.
                frame_at(&path, at, &|own| own, &|_| false, &|_| (crop, turn))
            });
            if let Some(frame) = frame {
                use_it(frame);
            }
        });
    }

    /// The crop on the picture as it is stored.
    fn stored_crop(&self) -> Option<Region> {
        self.crop.map(|c| c.turned(u32::from((360 - self.own_turn) % 360)))
    }

    fn open(&mut self, path: PathBuf, at: Option<f64>) {
        self.unload();
        self.snapshot.opened = self.snapshot.opened.wrapping_add(1);
        self.start_at = at;
        self.publish(true);
        self.subtitles.open(&path);

        unsafe {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            let item = AVPlayerItem::playerItemWithURL(&url, self.mtm);
            self.player.replaceCurrentItemWithPlayerItem(Some(&item));
            self.item = Some(item);
        }
        self.path = path;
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
                    return PLAYING_TICK;
                }
            }

            self.apply_seek();
            self.ensure_output(&item);

            let seeking = self.seeking.load(Ordering::Acquire) || self.pending_seek.is_some();
            self.held &= seeking;
            // The window isn't being drawn: only look now and then whether it is back.
            let hidden = self.playing() && !seeking && self.shared.unseen();
            let mut new_frame = false;
            if let Some(output) = self.output.as_ref().filter(|_| !self.held && !(hidden && self.last_frame.elapsed() < UNSEEN_INTERVAL)) {
                let now = item.currentTime();
                // Paused, a new output doesn't always say that it has the frame.
                let owes = self.owed_since.is_some() && !seeking;
                if output.hasNewPixelBufferForItemTime(now) || owes {
                    let mut due = now;
                    let buffer = output.copyPixelBufferForItemTime_itemTimeForDisplay(now, &mut due);
                    // Asked for a step that isn't done, it may give the frame from before.
                    let frame = 1.0 / if self.snapshot.frame_rate > 0.0 { self.snapshot.frame_rate } else { 30.0 };
                    let old = self.stepping && (due.seconds() - self.frame_time).abs() < 0.25 * frame;
                    if let Some(buffer) = buffer.filter(|_| !old) {
                        self.last_buffer = Some(buffer);
                        if due.seconds().is_finite() {
                            self.frame_time = due.seconds();
                        }
                        self.stepping = false;
                        self.owed_since = None;
                        self.reminders = 0;
                        self.untried = false;
                        self.redraw = true;
                    }
                }
            }
            if self.playing() {
                self.owed_since = None;
            } else if self.owed_since.is_some_and(|since| since.elapsed() > LATE_FRAME) && !seeking {
                // Nor does it always get one from a seek to where the player is already:
                // so go a hair further, which is the same frame.
                self.reminders += 1;
                if self.reminders < 3 {
                    self.owed_since = Some(Instant::now());
                    self.pending_seek = Some((self.target() + 0.0005, false));
                } else {
                    // Then it is read from the file.
                    (self.owed_since, self.reminders) = (None, 0);
                    (self.untried, self.redraw) = (false, false);
                    let (shared, wake) = (self.shared.clone(), self.wake.clone());
                    self.read_shown(move |frame| {
                        shared.put_frame(frame);
                        let _ = wake.try_send(());
                    });
                }
            }
            // Paused with nothing to show: the buffer was let go while playing, or the
            // pause came before the first frame. Re-seek in place for one.
            let missing = self.last_buffer.is_none() && (self.redraw || self.untried);
            if missing && self.snapshot.has_video && !self.playing() && self.owed_since.is_none() && !seeking {
                self.owed_since = Some(Instant::now());
                self.pending_seek = Some((self.target(), false));
            }
            if self.redraw {
                self.redraw = false;
                let turn = (self.rotation + self.own_turn) % 360;
                if let Some(frame) = self.last_buffer.as_deref().and_then(|b| read_frame(b, self.stored_crop(), turn)) {
                    self.shared.put_frame(frame);
                    self.last_frame = Instant::now();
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

            let clock_due = self.playing() && self.last_publish.elapsed() >= Duration::from_millis(200);
            self.publish(new_frame || clock_due);

            let settling = seeking || self.redraw || self.owed_since.is_some() || Instant::now() < self.busy_until;
            if settling || self.playing() && self.snapshot.has_video && !hidden {
                PLAYING_TICK
            } else {
                IDLE_TICK
            }
        }
    }

    #[allow(deprecated)] // The file is loaded, so the answers are there already.
    unsafe fn on_ready(&mut self, item: &AVPlayerItem) {
        self.loaded = true;
        self.busy_until = Instant::now() + SETTLE;
        unsafe {
            let size = item.presentationSize();
            let (w, h) = (size.width.round().max(0.0) as u32, size.height.round().max(0.0) as u32);
            self.snapshot.status = Status::Ready;
            self.snapshot.has_video = w > 0 && h > 0 && picture_track(&item.asset()).is_some();
            self.snapshot.video_size = (w, h);
            let duration = item.duration().seconds();
            self.snapshot.duration = if duration.is_finite() { duration.max(0.0) } else { 0.0 };
            if let Some(track) = picture_track(&item.asset()) {
                self.snapshot.frame_rate = f64::from(track.nominalFrameRate());
                self.own_turn = turn_of(&track);
            }
            let count = sounds(item);
            self.snapshot.has_audio = count > 0;
            if count > 1 {
                self.play_sound(item, self.first_sound(item));
            }
            if let Some(at) = self.start_at.take() {
                self.pending_seek = Some((at, false));
                self.held = true;
                self.apply_seek();
            }
            self.player.setRate(self.rate);
        }
        self.snapshot.paused = false;
        self.redraw = true;
    }

    /// Starts the newest pending seek once the previous one has finished, so
    /// scrubbing never builds up a queue of seeks.
    unsafe fn apply_seek(&mut self) {
        if self.seeking.load(Ordering::Acquire) {
            return;
        }
        if let Some(since) = self.exact_since.take() {
            self.exact_took = since.elapsed();
            // Its picture may still be on the way.
            self.busy_until = Instant::now() + SETTLE;
        }
        let next = self.pending_seek.take().or_else(|| self.refine.take().map(|to| (to, false)));
        let Some((to, fast)) = next else { return };
        self.stepping = false;
        self.exact_since = (!fast).then(Instant::now);
        let to = to.clamp(0.0, self.snapshot.duration.max(0.0));
        self.snapshot.ended = false;
        self.seeking.store(true, Ordering::Release);
        let seeking = self.seeking.clone();
        let done = RcBlock::new(move |_finished: Bool| seeking.store(false, Ordering::Release));
        unsafe {
            let tolerance = if fast { kCMTimePositiveInfinity } else { kCMTimeZero };
            self.player.seekToTime_toleranceBefore_toleranceAfter_completionHandler(
                // Fine enough for the start of a frame at any common rate.
                CMTime::with_seconds(to, 600_000),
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
        // The size of the whole picture at which the part that is shown fits.
        let size = self.snapshot.video_size;
        let part = cropped_size(size, self.crop);
        let shown = output_size(part, self.viewport, self.rotation);
        let scaled = |whole: u32, part: u32, shown: u32| {
            if shown >= part { whole } else { (u64::from(whole) * u64::from(shown)).div_ceil(u64::from(part)) as u32 }
        };
        let even = |v: u32| (v.max(2) + 1) & !1;
        let dims = (even(scaled(size.0, part.0, shown.0)), even(scaled(size.1, part.1, shown.1)));
        let dims = if self.own_turn % 180 == 90 { (dims.1, dims.0) } else { dims };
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
            self.untried = true;

            // A new output only sees frames decoded after it was added. While
            // paused nothing new is decoded, so re-seek in place to get one.
            if !self.playing() {
                self.owed_since = Some(Instant::now());
                if self.pending_seek.is_none() {
                    self.pending_seek = Some((self.target(), false));
                }
            }
        }
    }

    fn publish(&mut self, force: bool) {
        let count = self.item.as_ref().filter(|_| self.loaded).map_or(0, |item| sounds(item));
        self.subtitles.update(&mut self.snapshot, count);
        let playing = self.playing();
        let mut state = self.shared.state.lock().unwrap();
        if force || self.snapshot.news(&state, playing) {
            *state = self.snapshot.clone();
            drop(state);
            self.last_publish = Instant::now();
            let _ = self.wake.try_send(());
        }
    }
}

#[allow(deprecated)]
fn picture_track(asset: &AVAsset) -> Option<Retained<AVAssetTrack>> {
    unsafe { asset.tracksWithMediaType(AVMediaTypeVideo?).firstObject() }
}

/// The sound tracks of a file that is playing.
fn sound_tracks(item: &AVPlayerItem) -> Vec<Retained<AVPlayerItemTrack>> {
    let sound = |t: &Retained<AVPlayerItemTrack>| unsafe {
        t.assetTrack().is_some_and(|t| AVMediaTypeAudio.is_some_and(|audio| &*t.mediaType() == audio))
    };
    unsafe { item.tracks() }.to_vec().into_iter().filter(sound).collect()
}

#[allow(deprecated)]
fn sounds(item: &AVPlayerItem) -> usize {
    unsafe { AVMediaTypeAudio.map_or(0, |audio| item.asset().tracksWithMediaType(audio).count()) }
}

/// How far players turn a track's picture, clockwise.
fn turn_of(track: &AVAssetTrack) -> u16 {
    let t = unsafe { track.preferredTransform() };
    ((t.b.atan2(t.a).to_degrees() / 90.0).round() as i32).rem_euclid(4) as u16 * 90
}

/// Decodes the frame shown at a time, at the size `size` makes of the video's own.
/// Frames come the way they are stored: `view` says which part of that is wanted and
/// how far it is turned, given the turn the file asks for. One before the right one
/// will do once `enough`, told how long it took so far, says so.
#[allow(deprecated)]
pub(super) unsafe fn frame_at(
    path: &Path,
    at: f64,
    size: &dyn Fn((u32, u32)) -> (u32, u32),
    enough: &dyn Fn(Duration) -> bool,
    view: &dyn Fn(u16) -> (Option<Region>, u16),
) -> Option<Frame> {
    let began = Instant::now();
    unsafe {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        let track = picture_track(&asset)?;
        let reader = AVAssetReader::assetReaderWithAsset_error(&asset).ok()?;
        // As it is shown, so with the shape of its pixels applied.
        let natural = track.naturalSize();
        let natural = ((natural.width.round() as u32).max(2), (natural.height.round() as u32).max(2));
        let own_turn = turn_of(&track);
        let turned = |(w, h)| if own_turn % 180 == 90 { (h, w) } else { (w, h) };
        let output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
            &track,
            Some(&pixel_buffer_attributes(turned(size(turned(natural))))),
        );
        output.setAlwaysCopiesSampleData(false);
        if !reader.canAddOutput(&output) {
            return None;
        }
        reader.addOutput(&output);
        // The frame may have been on screen for a while already.
        const HAIR: f64 = 0.001;
        let sample = track.samplePresentationTimeForTrackTime(CMTime::with_seconds(at, 90_000)).seconds();
        let from = if sample.is_finite() { sample.min(at - 1.0).max(at - 60.0) } else { at - 1.0 };
        let from = CMTime::with_seconds((from - HAIR).max(0.0), 90_000);
        reader.setTimeRange(CMTimeRange::from_time_to_time(from, kCMTimePositiveInfinity));
        if !reader.startReading() {
            return None;
        }
        let mut found = None;
        while let Some(sample) = output.copyNextSampleBuffer() {
            let Some(image) = sample.image_buffer() else { continue };
            if found.is_some() && sample.presentation_time_stamp().seconds() > at + HAIR {
                break;
            }
            found = Some(image);
            if enough(began.elapsed()) {
                break;
            }
        }
        reader.cancelReading();
        let (crop, turn) = view(own_turn);
        read_frame(&*found?, crop, turn)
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

/// Copies the `crop` part of a frame out, turned clockwise.
fn read_frame(buffer: &CVPixelBuffer, crop: Option<Region>, turn: u16) -> Option<Frame> {
    unsafe {
        if CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) != 0 {
            return None;
        }
        let w = CVPixelBufferGetWidth(buffer);
        let h = CVPixelBufferGetHeight(buffer);
        let pitch = CVPixelBufferGetBytesPerRow(buffer);
        let base = CVPixelBufferGetBaseAddress(buffer) as *const u8;
        let frame = (!base.is_null() && w > 1 && h > 1).then(|| {
            let src = std::slice::from_raw_parts(base, pitch * h);
            let size = (w as u32, h as u32);
            let (x, y, w, h) = crop.map_or((0, 0, size.0, size.1), |c| c.pixels(size));
            copy_rotated(&src[y as usize * pitch + x as usize * 4..], pitch, w, h, turn)
        });
        CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
        frame
    }
}
