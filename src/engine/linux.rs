//! Linux backend: GStreamer's `playbin`.
//!
//! `playbin` picks the demuxer and decoders (VA-API in hardware where the
//! plugins are installed), plays audio and keeps A/V in sync. The picture ends in
//! a small sink bin:
//!
//! ```text
//! videoconvert ! videoscale ! capsfilter (BGRA, display size) ! appsink
//! ```
//!
//! so frames arrive already converted and scaled to the size they are shown at. A
//! crop is made when they are copied out: a `videocrop` in the pipeline makes every
//! file take a tenth of a second longer to open, cropped or not. The appsink keeps one buffer and drops late ones; its callback hands
//! each frame straight to the UI.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use gstreamer_video::prelude::*;

use super::subtitles::Subtitles;
use super::{
    Command, Frame, Msg, Shared, Snapshot, Status, UNSEEN_INTERVAL, copy_rotated, publish_error, whole_size,
};
use crate::crop::Region;

/// playbin's `flags`: everything it does by default except drawing subtitles into
/// the picture, which Reel does itself.
const PLAY_FLAGS: &str = "video+audio+soft-volume+deinterlace+soft-colorbalance";

/// How long sound on its way may take to arrive. After that it waits for a full queue.
const STUCK: Duration = Duration::from_millis(30);
/// Exact seeks that take longer than this show the keyframe before first.
const SLOW_SEEK: Duration = Duration::from_millis(150);

pub(super) fn run(rx: Receiver<Msg>, tx: Sender<Msg>, shared: Arc<Shared>, wake: flume::Sender<()>) {
    if let Err(err) = gst::init() {
        publish_error(&shared, &wake, format!("GStreamer could not start ({err}). Install gstreamer1.0-plugins-base."));
        return drain_until_quit(&rx);
    }
    let mut backend = match Backend::new(tx, shared.clone(), wake.clone()) {
        Ok(backend) => backend,
        Err(err) => {
            publish_error(&shared, &wake, err);
            return drain_until_quit(&rx);
        }
    };
    backend.event_loop(&rx);
    let _ = backend.playbin.set_state(gst::State::Null);
}

fn drain_until_quit(rx: &Receiver<Msg>) {
    while let Ok(msg) = rx.recv() {
        if matches!(msg, Msg::Quit) {
            return;
        }
    }
}

/// What the callbacks on GStreamer's threads need to know.
#[derive(Default)]
struct View {
    /// Reel's own turn, and the one the file asks for. No sample is kept once it is
    /// copied out: a rotation while paused re-seeks in place instead (see
    /// [`Backend::redraw`]), which saves holding a frame all the time.
    rotation: AtomicU16,
    own_turn: AtomicU16,
    /// When the frame on screen is over, in nanoseconds. Not when it is due: a seek
    /// into the middle of a frame moves that to where the seek went.
    shown_until: AtomicU64,
    /// Frames are playing one after another, so one can be left out.
    playing: AtomicBool,
    /// Frames are not to be shown yet: the file is still going to where it starts.
    held: AtomicBool,
    fit: Mutex<Fit>,
}

impl View {
    fn turn(&self) -> u16 {
        (self.rotation.load(Ordering::Relaxed) + self.own_turn.load(Ordering::Relaxed)) % 360
    }

    /// The crop on the picture as it is stored.
    fn crop(&self) -> Option<Region> {
        let own_turn = self.own_turn.load(Ordering::Relaxed);
        self.fit.lock().unwrap().crop.map(|c| c.turned(u32::from((360 - own_turn) % 360)))
    }
}

/// The size frames are to have, and what it depends on.
#[derive(Clone, Copy, Default)]
struct Fit {
    viewport: (u32, u32),
    /// Part of the picture that is shown, as it plays (upright).
    crop: Option<Region>,
    scaled_to: (u32, u32),
}

/// Where a seek goes, and how it gets there.
#[derive(Clone, Copy)]
struct Target {
    to: f64,
    fast: bool,
    /// Back to the last frame of a file that has ended, which it still has then.
    ended: bool,
}

struct Backend {
    shared: Arc<Shared>,
    wake: flume::Sender<()>,
    playbin: gst::Element,
    capsfilter: gst::Element,
    bus: gst::Bus,
    view: Arc<View>,
    path: PathBuf,
    /// Where to start once the file is understood.
    start_at: Option<f64>,
    subtitles: Subtitles,
    loaded: bool,
    /// A seek or state change is in flight (until the next ASYNC_DONE).
    busy: bool,
    pending_seek: Option<Target>,
    pending_audio: Option<usize>,
    pending_steps: u32,
    /// What is in flight is a step, not a seek.
    stepping: bool,
    /// A keyframe is being shown on the way to this moment.
    refine: Option<f64>,
    /// When the exact seek in flight began, and how long the last one took.
    exact_since: Option<Instant>,
    exact_took: Duration,
    snapshot: Snapshot,
    rate: f64,
    last_publish: Instant,
}

impl Backend {
    fn new(tx: Sender<Msg>, shared: Arc<Shared>, wake: flume::Sender<()>) -> Result<Self, String> {
        let missing = |name: &str| format!("GStreamer element '{name}' is missing. Install gstreamer1.0-plugins-base.");
        let make = |name: &str| gst::ElementFactory::make(name).build().map_err(|_| missing(name));

        let playbin = make("playbin")?;
        playbin.set_property_from_str("flags", PLAY_FLAGS);
        let convert = make("videoconvert")?;
        let scale = make("videoscale")?;
        let capsfilter = make("capsfilter")?;
        capsfilter.set_property("caps", bgra_caps(None));

        let view = Arc::new(View::default());
        let appsink = gst_app::AppSink::builder().max_buffers(1).drop(true).sync(true).build();
        {
            let deliver = {
                let shared = shared.clone();
                let wake = wake.clone();
                let view = view.clone();
                move |sample: gst::Sample| {
                    if view.held.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Some(frame) = frame_from_sample(&sample, view.crop(), view.turn()) {
                        let segment = sample.segment().and_then(|s| s.downcast_ref::<gst::ClockTime>());
                        let end = sample.buffer().and_then(|b| Some(b.pts()? + b.duration()?));
                        let time = segment.and_then(|s| s.to_stream_time(end));
                        if let Some(time) = time {
                            view.shown_until.store(time.nseconds(), Ordering::Relaxed);
                        }
                        shared.put_frame(frame);
                        let _ = wake.try_send(());
                    }
                }
            };
            let on_preroll = deliver.clone();
            appsink.set_callbacks(
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        deliver(sample);
                        Ok(gst::FlowSuccess::Ok)
                    })
                    // While paused, seeks and frame steps deliver a preroll buffer.
                    .new_preroll(move |sink| {
                        let sample = sink.pull_preroll().map_err(|_| gst::FlowError::Eos)?;
                        on_preroll(sample);
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .build(),
            );
        }

        let bin = gst::Bin::new();
        bin.add_many([&convert, &scale, &capsfilter, appsink.upcast_ref()]).map_err(|e| e.to_string())?;
        gst::Element::link_many([&convert, &scale, &capsfilter, appsink.upcast_ref()]).map_err(|e| e.to_string())?;
        let sink_pad = convert.static_pad("sink").ok_or("videoconvert has no sink pad")?;
        watch_input(&sink_pad, &capsfilter, &view, &shared);
        let ghost = gst::GhostPad::with_target(&sink_pad).map_err(|e| e.to_string())?;
        bin.add_pad(&ghost).map_err(|e| e.to_string())?;
        playbin.set_property("video-sink", &bin);

        // Keep the pitch when the speed changes.
        if let Ok(scaletempo) = gst::ElementFactory::make("scaletempo").build() {
            playbin.set_property("audio-filter", &scaletempo);
        }

        let bus = playbin.bus().ok_or("playbin has no bus")?;
        Ok(Self {
            shared,
            wake,
            playbin,
            capsfilter,
            bus,
            view,
            path: PathBuf::new(),
            start_at: None,
            subtitles: Subtitles::new(move || drop(tx.send(Msg::Nudge))),
            loaded: false,
            busy: false,
            pending_seek: None,
            pending_audio: None,
            pending_steps: 0,
            stepping: false,
            refine: None,
            exact_since: None,
            exact_took: Duration::ZERO,
            snapshot: Snapshot::default(),
            rate: 1.0,
            last_publish: Instant::now(),
        })
    }

    fn playing(&self) -> bool {
        self.loaded && !self.snapshot.paused && !self.snapshot.ended
    }

    fn event_loop(&mut self, rx: &Receiver<Msg>) {
        loop {
            // Frames are delivered by the appsink callback; this loop only
            // handles commands, bus messages and the clock.
            let timeout = if self.playing() || self.busy { Duration::from_millis(50) } else { Duration::from_millis(250) };
            let first = match rx.recv_timeout(timeout) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            for msg in first.into_iter().chain(rx.try_iter()) {
                match msg {
                    Msg::Quit => return,
                    Msg::Cmd(cmd) => self.handle_command(cmd),
                    Msg::Event { .. } | Msg::Nudge => {}
                }
            }
            self.pump_bus();
            self.tick();
        }
    }

    fn handle_command(&mut self, cmd: Command) {
        match cmd {
            Command::Open(path) => self.open(path, None),
            Command::OpenAt(path, at) => self.open(path, Some(at).filter(|&at| at > 0.0)),
            Command::Release => self.release(),
            Command::Play if self.loaded => {
                if self.snapshot.ended {
                    self.snapshot.ended = false;
                    self.seek_now(0.0, false);
                }
                self.pending_steps = 0;
                let _ = self.playbin.set_state(gst::State::Playing);
                self.snapshot.paused = false;
            }
            Command::Pause if self.loaded => self.pause(),
            Command::Seek { to, fast } if self.loaded => self.seek(to, fast),
            Command::SeekBy(delta) if self.loaded => self.seek(self.target() + delta, false),
            Command::FrameStep if self.loaded => {
                self.pause();
                self.pending_steps += 1;
            }
            Command::FrameBack if self.loaded => {
                self.pause();
                let frame = 1.0 / if self.snapshot.frame_rate > 0.0 { self.snapshot.frame_rate } else { 30.0 };
                let still = !self.busy && self.pending_seek.is_none() && self.refine.is_none();
                let to = if still {
                    // The middle of the frame before the one on screen.
                    self.view.shown_until.load(Ordering::Relaxed) as f64 / 1e9 - 1.5 * frame
                } else {
                    self.target() - frame
                };
                // Straight there: a keyframe from seconds ago in between would flicker.
                (self.refine, self.pending_steps) = (None, 0);
                self.pending_seek = Some(Target { to, fast: false, ended: false });
            }
            Command::SetRate(rate) => {
                self.rate = rate;
                if self.loaded {
                    // The rate is part of the playback segment: re-seek in place.
                    self.reseek();
                }
            }
            Command::SetVolume(volume) => self.playbin.set_property("volume", volume.clamp(0.0, 1.0)),
            Command::SetMuted(muted) => self.playbin.set_property("mute", muted),
            Command::SetRotation(rotation) => {
                self.view.rotation.store(rotation % 360, Ordering::Relaxed);
                self.update_scale();
                self.redraw();
            }
            Command::SetViewport(w, h) => {
                self.view.fit.lock().unwrap().viewport = (w, h);
                self.update_scale();
            }
            Command::SetCrop(crop) => {
                let crop = crop.filter(|c| !c.is_full());
                if std::mem::replace(&mut self.view.fit.lock().unwrap().crop, crop) != crop {
                    self.update_scale();
                    self.redraw();
                }
            }
            Command::Capture(reply) if self.loaded && self.snapshot.has_video => self.capture(reply),
            Command::SetAudioTrack(track) if self.loaded && track < self.sounds() => {
                self.pending_audio = Some(track);
            }
            Command::SetSubtitleTrack(track) => self.subtitles.select(track, self.target()),
            Command::AddSubtitles(file) => self.subtitles.add(file, self.target()),
            _ => {}
        }
    }

    fn pause(&mut self) {
        if !self.snapshot.paused {
            let _ = self.playbin.set_state(gst::State::Paused);
            self.snapshot.paused = true;
        }
    }

    /// Stops playing and forgets the file, which is closed after this.
    fn unload(&mut self) {
        let _ = self.playbin.set_state(gst::State::Null);
        self.loaded = false;
        self.busy = false;
        self.pending_seek = None;
        self.pending_audio = None;
        (self.pending_steps, self.stepping) = (0, false);
        self.refine = None;
        self.exact_since = None;
        self.exact_took = Duration::ZERO;
        self.start_at = None;
        self.view.own_turn.store(0, Ordering::Relaxed);
        self.view.playing.store(false, Ordering::Relaxed);
        self.view.held.store(false, Ordering::Relaxed);
        self.view.fit.lock().unwrap().scaled_to = (0, 0);
        self.capsfilter.set_property("caps", bgra_caps(None));
        *self.shared.frame.lock().unwrap() = None;
        let opened = self.snapshot.opened;
        self.snapshot = Snapshot { status: Status::Loading, opened, paused: true, ..Default::default() };
    }

    fn release(&mut self) {
        self.unload();
        self.subtitles.close();
        self.publish(true);
    }

    fn open(&mut self, path: PathBuf, at: Option<f64>) {
        self.unload();
        self.snapshot.opened = self.snapshot.opened.wrapping_add(1);
        self.start_at = at;
        self.view.held.store(at.is_some(), Ordering::Relaxed);
        self.publish(true);

        // A file given on the command line may be relative; a URI can't be.
        let path = std::path::absolute(&path).unwrap_or(path);
        let uri = match gst::glib::filename_to_uri(&path, None) {
            Ok(uri) => uri,
            Err(err) => {
                self.snapshot.status = Status::Error(format!("Could not open the file ({err})"));
                return self.publish(true);
            }
        };
        self.subtitles.open(&path);
        self.path = path;
        self.playbin.set_property("uri", uri.as_str());
        // Preroll first: the first ASYNC_DONE says the file is understood.
        self.busy = true;
        if self.playbin.set_state(gst::State::Paused).is_err() {
            self.busy = false;
            self.fail("The file could not be opened.".into());
        }
    }

    fn pump_bus(&mut self) {
        while let Some(msg) = self.bus.pop() {
            use gst::MessageView;
            match msg.view() {
                MessageView::AsyncDone(_) => {
                    (self.busy, self.stepping) = (false, false);
                    if let Some(since) = self.exact_since.take() {
                        self.exact_took = since.elapsed();
                    }
                    if !self.loaded {
                        self.on_loaded();
                    }
                }
                MessageView::Eos(_) => {
                    self.snapshot.ended = true;
                    if std::mem::take(&mut self.stepping) {
                        // Past the last frame.
                        (self.busy, self.pending_steps) = (false, 0);
                    }
                    let _ = self.playbin.set_state(gst::State::Paused);
                    self.snapshot.paused = true;
                }
                MessageView::Error(err) => {
                    let detail = err.error().to_string();
                    let missing_codec = err.error().matches(gst::CoreError::MissingPlugin)
                        || err.error().matches(gst::StreamError::CodecNotFound)
                        || detail.contains("plugin");
                    let message = if missing_codec {
                        format!("This format or codec isn't supported. Install gstreamer1.0-libav and gstreamer1.0-plugins-good/bad/ugly. ({detail})")
                    } else {
                        format!("Playback failed: {detail}")
                    };
                    self.fail(message);
                }
                _ => {}
            }
        }
    }

    fn fail(&mut self, message: String) {
        self.unload();
        self.snapshot.status = Status::Error(message);
        self.publish(true);
    }

    fn on_loaded(&mut self) {
        self.loaded = true;
        self.snapshot.status = Status::Ready;
        self.snapshot.has_video = self.playbin.property::<i32>("n-video") > 0;
        self.snapshot.has_audio = self.sounds() > 0;
        self.snapshot.audio_track = usize::try_from(self.playbin.property::<i32>("current-audio")).unwrap_or(0);
        self.snapshot.video_size = self.display_size().unwrap_or((0, 0));
        self.snapshot.frame_rate = self.frame_rate().unwrap_or(0.0);
        self.update_scale();
        // Going to where playback starts also sets the speed. From the start, a speed
        // picked before the file was opened needs a seek of its own.
        let start = self.start_at.take();
        if start.is_some() || self.rate != 1.0 {
            self.view.held.store(false, Ordering::Relaxed);
            self.snapshot.duration = self.duration().unwrap_or(0.0);
            self.pending_seek = None;
            self.seek_now(start.unwrap_or(0.0), false);
        }
        let _ = self.playbin.set_state(gst::State::Playing);
        self.snapshot.paused = false;
    }

    fn sounds(&self) -> usize {
        usize::try_from(self.playbin.property::<i32>("n-audio")).unwrap_or(0)
    }

    /// The picture as the decoder gives it, before its own turn.
    fn stored(&self) -> Option<gst_video::VideoInfo> {
        let pad = self.playbin.emit_by_name::<Option<gst::Pad>>("get-video-pad", &[&0i32])?;
        gst_video::VideoInfo::from_caps(&*pad.current_caps()?).ok()
    }

    /// Display size (pixel aspect ratio and own turn applied) of the current video stream.
    fn display_size(&self) -> Option<(u32, u32)> {
        upright_size(&self.stored()?, self.view.own_turn.load(Ordering::Relaxed))
    }

    /// Frame rate of the current video stream (0/1 in the caps means variable: `None`).
    fn frame_rate(&self) -> Option<f64> {
        let fps = self.stored()?.fps();
        (fps.numer() > 0 && fps.denom() > 0).then(|| fps.numer() as f64 / fps.denom() as f64)
    }

    /// Points the scaler at the size the video is shown at.
    fn update_scale(&mut self) {
        if !self.loaded || !self.snapshot.has_video {
            return;
        }
        if fit(&self.view, &self.capsfilter, self.snapshot.video_size) {
            // A paused pipeline only renegotiates on the next buffer: re-seek in
            // place so the new size shows up now.
            self.redraw();
        }
    }

    /// Shows the frame on screen another way. Playing, the next frame is copied out
    /// at it anyway. Paused, re-seek in place: the pipeline prerolls the same frame
    /// again, and the preroll callback copies it out.
    fn redraw(&mut self) {
        if self.loaded && self.snapshot.paused {
            self.reseek();
        }
    }

    /// Seeks to where playback already is, unless it is on its way somewhere.
    fn reseek(&mut self) {
        if self.pending_seek.is_none() && self.refine.is_none() {
            self.pending_seek = Some(self.in_place(self.position()));
        }
    }

    /// A seek to the frame on screen, with playback at `position`. At the end that is
    /// after the last frame, where a seek finds none.
    fn in_place(&self, position: f64) -> Target {
        let ended = self.snapshot.ended;
        let shown_until = self.view.shown_until.load(Ordering::Relaxed) as f64 / 1e9;
        let frame = 1.0 / if self.snapshot.frame_rate > 0.0 { self.snapshot.frame_rate } else { 30.0 };
        let to = if ended && self.snapshot.has_video { position.min(shown_until - 0.5 * frame) } else { position };
        Target { to, fast: false, ended }
    }

    /// Reads the frame on screen from the file again, at its own size: what is on
    /// screen was made smaller. Off this thread, since it takes a moment.
    fn capture(&self, reply: flume::Sender<Frame>) {
        let (path, at) = (self.path.clone(), self.in_place(self.position()).to);
        let (crop, turn) = (self.view.crop(), self.view.turn());
        let _ = std::thread::Builder::new().name("capture".into()).spawn(move || {
            if let Some(frame) = frame_at(&path, at, crop, turn) {
                let _ = reply.send(frame);
            }
        });
    }

    /// Where playback is going, or is.
    fn target(&self) -> f64 {
        self.pending_seek.map(|t| t.to).or(self.refine).unwrap_or_else(|| self.position())
    }

    /// Asks for a seek. An exact one can take a second in a large video, so when
    /// the last one was slow the keyframe before is shown on the way.
    fn seek(&mut self, to: f64, fast: bool) {
        let hurry = !fast && self.snapshot.has_video && self.exact_took > SLOW_SEEK;
        self.refine = hurry.then_some(to);
        self.pending_steps = 0;
        self.pending_seek = Some(Target { to, fast: fast || hurry, ended: false });
    }

    fn position(&self) -> f64 {
        self.playbin.query_position::<gst::ClockTime>().map(|t| t.seconds_f64()).unwrap_or(self.snapshot.position)
    }

    fn go(&mut self, Target { to, fast, ended }: Target) {
        self.seek_now(to, fast);
        self.snapshot.ended |= ended;
    }

    fn seek_now(&mut self, to: f64, fast: bool) {
        let to = if self.snapshot.duration > 0.0 { to.clamp(0.0, self.snapshot.duration) } else { to.max(0.0) };
        let flags = if fast {
            // Only keyframes and no sound until the next exact seek: scrubbing goes
            // through far more pictures that way.
            gst::SeekFlags::FLUSH
                | gst::SeekFlags::KEY_UNIT
                | gst::SeekFlags::SNAP_NEAREST
                | gst::SeekFlags::TRICKMODE
                | gst::SeekFlags::TRICKMODE_KEY_UNITS
                | gst::SeekFlags::TRICKMODE_NO_AUDIO
        } else {
            gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE
        };
        let ok = self
            .playbin
            .seek(
                self.rate,
                flags,
                gst::SeekType::Set,
                gst::ClockTime::from_seconds_f64(to),
                gst::SeekType::None,
                gst::ClockTime::NONE,
            )
            .is_ok();
        if ok {
            self.busy = true;
            self.exact_since = (!fast).then(Instant::now);
            self.snapshot.ended = false;
            self.snapshot.position = to;
        }
    }

    /// Changes the sound track, with a seek in place so that nothing queued of the
    /// old one is heard.
    fn switch_audio(&mut self, track: usize) {
        // The old track's thread may be stuck handing sound to a queue that is full,
        // which stays full while paused. The seek would wait for that thread, but
        // after the switch its flush no longer reaches the queue: so flush it first.
        // Only then, and with nothing new coming in: sound that is still agreeing on
        // its format when the flush comes fails for good, and playback with it.
        let selector = self.playbin.emit_by_name::<Option<gst::Pad>>("get-audio-pad", &[&0i32]);
        let out = selector.and_then(|pad| pad.parent_element()).and_then(|e| e.static_pad("src"));
        let mut hushed = None;
        if let Some((out, queue)) = out.as_ref().and_then(|out| Some((out, out.peer()?))) {
            let sound = gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST;
            let hush = out.add_probe(sound | gst::PadProbeType::BLOCK, |_, _| gst::PadProbeReturn::Drop);
            let (tx, rx) = flume::bounded(1);
            out.add_probe(gst::PadProbeType::IDLE, move |_, _| {
                let _ = tx.try_send(());
                gst::PadProbeReturn::Remove
            });
            let stuck = rx.recv_timeout(STUCK).is_err();
            if stuck {
                queue.send_event(gst::event::FlushStart::new());
                let _ = rx.recv_timeout(STUCK);
            }
            // The sound goes on with the seek's own flush.
            let hush = Arc::new(Mutex::new(hush));
            let done = hush.clone();
            out.add_probe(gst::PadProbeType::EVENT_FLUSH, move |pad, info| {
                let stop = matches!(&info.data, Some(gst::PadProbeData::Event(e)) if e.type_() == gst::EventType::FlushStop);
                if !stop {
                    return gst::PadProbeReturn::Ok;
                }
                if let Some(hush) = done.lock().unwrap().take() {
                    pad.remove_probe(hush);
                }
                gst::PadProbeReturn::Remove
            });
            hushed = Some((queue, hush, stuck));
        }
        self.playbin.set_property("current-audio", track as i32);
        self.snapshot.audio_track = track;
        let target = self.pending_seek.take().unwrap_or_else(|| self.in_place(self.snapshot.position));
        self.go(target);
        if let Some((queue, hush, stuck)) = hushed.filter(|_| !self.busy) {
            // A file without seeking: let the sound through again.
            if stuck {
                queue.send_event(gst::event::FlushStop::new(false));
            }
            if let (Some(hush), Some(out)) = (hush.lock().unwrap().take(), out) {
                out.remove_probe(hush);
            }
        }
    }

    fn duration(&self) -> Option<f64> {
        self.playbin.query_duration::<gst::ClockTime>().map(|t| t.seconds_f64())
    }

    fn tick(&mut self) {
        if !self.loaded {
            return;
        }
        // Keep only the newest seek while one is in flight.
        if !self.busy {
            if let Some(track) = self.pending_audio.take() {
                self.switch_audio(track);
            } else if let Some(target) = self.pending_seek.take() {
                self.go(target);
            } else if let Some(to) = self.refine.take() {
                self.seek_now(to, false);
            } else if self.pending_steps > 0 {
                // One at a time too: a step during a seek would be taken before it.
                self.pending_steps -= 1;
                self.stepping = self.playbin.send_event(gst::event::Step::new(gst::format::Buffers::ONE, 1.0, true, false));
                self.busy = self.stepping;
            }
        }
        if let Some(duration) = self.duration() {
            self.snapshot.duration = duration;
        }
        if !self.busy {
            self.snapshot.position = self.position();
        }
        self.view.playing.store(self.playing() && !self.busy, Ordering::Relaxed);
        let clock_due = self.playing() && self.last_publish.elapsed() >= Duration::from_millis(200);
        self.publish(clock_due);
    }

    fn publish(&mut self, force: bool) {
        let sounds = if self.loaded { self.sounds() } else { 0 };
        self.subtitles.update(&mut self.snapshot, sounds);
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

/// Watches what comes out of the decoder: learns its size and turn before the first
/// frame is made, and leaves frames out while the window is hidden.
fn watch_input(pad: &gst::Pad, capsfilter: &gst::Element, view: &Arc<View>, shared: &Arc<Shared>) {
    let (view, shared) = (view.clone(), shared.clone());
    let capsfilter = capsfilter.downgrade();
    let last = Mutex::new(Duration::ZERO);
    let kinds = gst::PadProbeType::EVENT_DOWNSTREAM | gst::PadProbeType::BUFFER;
    pad.add_probe(kinds, move |pad, info| {
        match &info.data {
            Some(gst::PadProbeData::Event(event)) => {
                let caps = match event.view() {
                    gst::EventView::Caps(caps) => Some(caps.caps_owned()),
                    gst::EventView::Tag(tag) => {
                        let Some(turn) = orientation(tag.tag()) else { return gst::PadProbeReturn::Ok };
                        view.own_turn.store(turn, Ordering::Relaxed);
                        pad.current_caps()
                    }
                    _ => None,
                };
                let info = caps.and_then(|c| gst_video::VideoInfo::from_caps(&c).ok());
                if let (Some(info), Some(capsfilter)) = (info, capsfilter.upgrade()) {
                    let turn = view.own_turn.load(Ordering::Relaxed);
                    if let Some(size) = upright_size(&info, turn) {
                        fit(&view, &capsfilter, size);
                    }
                }
            }
            Some(gst::PadProbeData::Buffer(buffer)) if view.playing.load(Ordering::Relaxed) => {
                // Counted in the video's time: frames that are left out don't wait for
                // their turn, so by the clock the decoder would race to the end.
                let Some(now) = buffer.pts().map(Duration::from) else { return gst::PadProbeReturn::Ok };
                let mut last = last.lock().unwrap();
                if shared.unseen() && now.checked_sub(*last).is_some_and(|d| d < UNSEEN_INTERVAL) {
                    // Not `Drop`, which GStreamer up to 1.24 complains about from Rust.
                    return gst::PadProbeReturn::Handled;
                }
                *last = now;
            }
            _ => {}
        }
        gst::PadProbeReturn::Ok
    });
}

/// Sets the size frames are made at for a picture of `display` size (upright).
/// Returns whether that changed.
fn fit(view: &View, capsfilter: &gst::Element, display: (u32, u32)) -> bool {
    let mut fit = view.fit.lock().unwrap();
    let rotation = view.rotation.load(Ordering::Relaxed);
    let (w, h) = whole_size(display, fit.crop, fit.viewport, rotation);
    // Frames come out as stored and are turned when they are copied out.
    let size = if view.own_turn.load(Ordering::Relaxed) % 180 == 90 { (h, w) } else { (w, h) };
    if size == fit.scaled_to {
        return false;
    }
    fit.scaled_to = size;
    drop(fit);
    capsfilter.set_property("caps", bgra_caps(Some(size)));
    true
}

/// Display size of a picture, its pixel shape applied, once it is turned upright.
pub(super) fn upright_size(info: &gst_video::VideoInfo, turn: u16) -> Option<(u32, u32)> {
    let (w, h) = (info.width(), info.height());
    let par = info.par();
    let shape = par.numer().max(1) as f64 / par.denom().max(1) as f64;
    let w = ((w as f64 * shape).round() as u32).max(2);
    (info.width() > 0 && h > 0).then_some(if turn % 180 == 90 { (h, w) } else { (w, h) })
}

/// The clockwise turn a file asks for in its tags. Mirrored pictures are only turned.
pub(super) fn orientation(tags: &gst::TagListRef) -> Option<u16> {
    let value = tags.get::<gst::tags::ImageOrientation>()?;
    Some(value.get().rsplit('-').next().and_then(|n| n.parse::<u16>().ok()).unwrap_or(0) % 360)
}

/// Decodes the frame shown at a time, at the video's own size. Through playbin, as
/// playback does: a graphics card's decoder may keep frames in its own memory
/// (NVIDIA's does), which `uridecodebin` alone can't hand to `videoconvert`.
fn frame_at(path: &Path, at: f64, crop: Option<Region>, turn: u16) -> Option<Frame> {
    let pipeline = gst::ElementFactory::make("playbin").build().ok()?;
    pipeline.set_property_from_str("flags", "video");
    pipeline.set_property("uri", gst::glib::filename_to_uri(path, None).ok()?.as_str());
    let output = gst::parse::bin_from_description(
        "videoconvert ! videoscale ! video/x-raw,format=BGRA,pixel-aspect-ratio=1/1 \
         ! appsink name=sink sync=false max-buffers=1",
        true,
    )
    .ok()?;
    let sink = output.by_name("sink")?.downcast::<gst_app::AppSink>().ok()?;
    pipeline.set_property("video-sink", &output);
    let wait = gst::ClockTime::from_seconds(20);
    let frame = || {
        pipeline.set_state(gst::State::Paused).ok()?;
        pipeline.state(wait).0.ok()?;
        let flags = gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE;
        pipeline.seek_simple(flags, gst::ClockTime::from_seconds_f64(at.max(0.0))).ok()?;
        pipeline.state(wait).0.ok()?;
        frame_from_sample(&sink.pull_preroll().ok()?, crop, turn)
    };
    let frame = frame();
    let _ = pipeline.set_state(gst::State::Null);
    frame
}

pub(super) fn bgra_caps(size: Option<(u32, u32)>) -> gst::Caps {
    let mut caps = gst_video::VideoCapsBuilder::new()
        .format(gst_video::VideoFormat::Bgra)
        .pixel_aspect_ratio(gst::Fraction::new(1, 1));
    if let Some((w, h)) = size {
        caps = caps.width(w as i32).height(h as i32);
    }
    caps.build()
}

pub(super) fn frame_from_sample(sample: &gst::Sample, crop: Option<Region>, rotation: u16) -> Option<Frame> {
    let info = gst_video::VideoInfo::from_caps(sample.caps()?).ok()?;
    let buffer = sample.buffer()?;
    let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &info).ok()?;
    let data = frame.plane_data(0).ok()?;
    let stride = frame.plane_stride()[0] as usize;
    // Converted from YUV, so alpha is already opaque.
    let size = (info.width(), info.height());
    let (x, y, w, h) = crop.map_or((0, 0, size.0, size.1), |c| c.pixels(size));
    Some(copy_rotated(&data[y as usize * stride + x as usize * 4..], stride, w, h, rotation))
}
