//! Linux backend: GStreamer's `playbin`.
//!
//! `playbin` picks the demuxer and decoders (VA-API in hardware where the
//! plugins are installed), plays audio and keeps A/V in sync. Video goes into a
//! small sink bin:
//!
//! ```text
//! videoconvert ! videoscale ! capsfilter (BGRA, display size) ! appsink
//! ```
//!
//! so frames arrive already converted and scaled to the size they are shown at.
//! The appsink keeps one buffer and drops late ones; its callback hands each
//! frame straight to the UI.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use gstreamer_video::prelude::*;

use super::{Command, Frame, Msg, Shared, Snapshot, Status, copy_rotated, output_size, publish_error};

pub(super) fn run(rx: Receiver<Msg>, _tx: Sender<Msg>, shared: Arc<Shared>, wake: flume::Sender<()>) {
    if let Err(err) = gst::init() {
        publish_error(&shared, &wake, format!("GStreamer could not start ({err}). Install gstreamer1.0-plugins-base."));
        return drain_until_quit(&rx);
    }
    let mut backend = match Backend::new(shared.clone(), wake.clone()) {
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

struct Backend {
    shared: Arc<Shared>,
    wake: flume::Sender<()>,
    playbin: gst::Element,
    capsfilter: gst::Element,
    bus: gst::Bus,
    /// Newest sample, kept so rotation can be redrawn while paused.
    last_sample: Arc<Mutex<Option<gst::Sample>>>,
    rotation: Arc<AtomicU16>,
    loaded: bool,
    /// A seek or state change is in flight (until the next ASYNC_DONE).
    busy: bool,
    pending_seek: Option<(f64, bool)>,
    snapshot: Snapshot,
    rate: f64,
    viewport: (u32, u32),
    scaled_to: (u32, u32),
    last_publish: Instant,
}

impl Backend {
    fn new(shared: Arc<Shared>, wake: flume::Sender<()>) -> Result<Self, String> {
        let missing = |name: &str| format!("GStreamer element '{name}' is missing. Install gstreamer1.0-plugins-base.");
        let make = |name: &str| gst::ElementFactory::make(name).build().map_err(|_| missing(name));

        let playbin = make("playbin")?;
        let convert = make("videoconvert")?;
        let scale = make("videoscale")?;
        let capsfilter = make("capsfilter")?;
        capsfilter.set_property("caps", bgra_caps(None));

        let last_sample = Arc::new(Mutex::new(None::<gst::Sample>));
        let rotation = Arc::new(AtomicU16::new(0));
        let appsink = gst_app::AppSink::builder().max_buffers(1).drop(true).sync(true).build();
        {
            let deliver = {
                let shared = shared.clone();
                let wake = wake.clone();
                let last_sample = last_sample.clone();
                let rotation = rotation.clone();
                move |sample: gst::Sample| {
                    if let Some(frame) = frame_from_sample(&sample, rotation.load(Ordering::Relaxed)) {
                        *shared.frame.lock().unwrap() = Some(frame);
                        let _ = wake.try_send(());
                    }
                    *last_sample.lock().unwrap() = Some(sample);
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
            last_sample,
            rotation,
            loaded: false,
            busy: false,
            pending_seek: None,
            snapshot: Snapshot::default(),
            rate: 1.0,
            viewport: (0, 0),
            scaled_to: (0, 0),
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
                    Msg::Event(_) => {}
                }
            }
            self.pump_bus();
            self.tick();
        }
    }

    fn handle_command(&mut self, cmd: Command) {
        match cmd {
            Command::Open(path) => self.open(path),
            Command::Play if self.loaded => {
                if self.snapshot.ended {
                    self.snapshot.ended = false;
                    self.seek_now(0.0, false);
                }
                let _ = self.playbin.set_state(gst::State::Playing);
                self.snapshot.paused = false;
            }
            Command::Pause if self.loaded => {
                let _ = self.playbin.set_state(gst::State::Paused);
                self.snapshot.paused = true;
            }
            Command::Seek { to, fast } if self.loaded => self.pending_seek = Some((to, fast)),
            Command::SeekBy(delta) if self.loaded => {
                let base = self.pending_seek.map(|(t, _)| t).unwrap_or_else(|| self.position());
                self.pending_seek = Some((base + delta, false));
            }
            Command::FrameStep if self.loaded => {
                if !self.snapshot.paused {
                    let _ = self.playbin.set_state(gst::State::Paused);
                    self.snapshot.paused = true;
                }
                self.playbin.send_event(gst::event::Step::new(gst::format::Buffers::ONE, 1.0, true, false));
            }
            Command::SetRate(rate) => {
                self.rate = rate;
                if self.loaded {
                    // The rate is part of the playback segment: re-seek in place.
                    self.pending_seek = Some((self.pending_seek.map(|(t, _)| t).unwrap_or_else(|| self.position()), false));
                }
            }
            Command::SetVolume(volume) => self.playbin.set_property("volume", volume.clamp(0.0, 1.0)),
            Command::SetMuted(muted) => self.playbin.set_property("mute", muted),
            Command::SetRotation(rotation) => {
                self.rotation.store(rotation % 360, Ordering::Relaxed);
                self.update_scale();
                self.redraw();
            }
            Command::SetViewport(w, h) => {
                if (w, h) != self.viewport {
                    self.viewport = (w, h);
                    self.update_scale();
                }
            }
            _ => {}
        }
    }

    fn open(&mut self, path: PathBuf) {
        let _ = self.playbin.set_state(gst::State::Null);
        self.loaded = false;
        self.busy = false;
        self.pending_seek = None;
        self.scaled_to = (0, 0);
        self.capsfilter.set_property("caps", bgra_caps(None));
        *self.last_sample.lock().unwrap() = None;
        *self.shared.frame.lock().unwrap() = None;
        self.snapshot = Snapshot { status: Status::Loading, paused: true, ..Default::default() };
        self.publish(true);

        let uri = match gst::glib::filename_to_uri(&path, None) {
            Ok(uri) => uri,
            Err(err) => {
                self.snapshot.status = Status::Error(format!("Could not open the file ({err})"));
                return self.publish(true);
            }
        };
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
                    self.busy = false;
                    if !self.loaded {
                        self.on_loaded();
                    }
                }
                MessageView::Eos(_) => {
                    self.snapshot.ended = true;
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
        let _ = self.playbin.set_state(gst::State::Null);
        self.loaded = false;
        self.busy = false;
        self.snapshot.status = Status::Error(message);
        self.publish(true);
    }

    fn on_loaded(&mut self) {
        self.loaded = true;
        self.snapshot.status = Status::Ready;
        self.snapshot.has_video = self.playbin.property::<i32>("n-video") > 0;
        self.snapshot.has_audio = self.playbin.property::<i32>("n-audio") > 0;
        self.snapshot.video_size = self.display_size().unwrap_or((0, 0));
        self.snapshot.frame_rate = self.frame_rate().unwrap_or(0.0);
        self.update_scale();
        let _ = self.playbin.set_state(gst::State::Playing);
        self.snapshot.paused = false;
    }

    /// Display size (pixel aspect ratio applied) of the current video stream.
    fn display_size(&self) -> Option<(u32, u32)> {
        let pad = self.playbin.emit_by_name::<Option<gst::Pad>>("get-video-pad", &[&0i32])?;
        let caps = pad.current_caps()?;
        let info = gst_video::VideoInfo::from_caps(&caps).ok()?;
        let (w, h) = (info.width(), info.height());
        let par = info.par();
        let (n, d) = (par.numer().max(1) as f64, par.denom().max(1) as f64);
        (w > 0 && h > 0).then(|| (((w as f64 * n / d).round() as u32).max(2), h))
    }

    /// Frame rate of the current video stream (0/1 in the caps means variable: `None`).
    fn frame_rate(&self) -> Option<f64> {
        let pad = self.playbin.emit_by_name::<Option<gst::Pad>>("get-video-pad", &[&0i32])?;
        let info = gst_video::VideoInfo::from_caps(&pad.current_caps()?).ok()?;
        let fps = info.fps();
        (fps.numer() > 0 && fps.denom() > 0).then(|| fps.numer() as f64 / fps.denom() as f64)
    }

    /// Points the scaler at the size the video is shown at.
    fn update_scale(&mut self) {
        if !self.loaded || !self.snapshot.has_video {
            return;
        }
        let rotation = self.rotation.load(Ordering::Relaxed);
        let size = output_size(self.snapshot.video_size, self.viewport, rotation);
        if size == self.scaled_to {
            return;
        }
        self.scaled_to = size;
        self.capsfilter.set_property("caps", bgra_caps(Some(size)));
        // A paused pipeline only renegotiates on the next buffer: re-seek in
        // place so the new size shows up now.
        if self.snapshot.paused && self.pending_seek.is_none() {
            self.pending_seek = Some((self.position(), false));
        }
    }

    fn redraw(&self) {
        let rotation = self.rotation.load(Ordering::Relaxed);
        let frame = self.last_sample.lock().unwrap().as_ref().and_then(|s| frame_from_sample(s, rotation));
        if let Some(frame) = frame {
            *self.shared.frame.lock().unwrap() = Some(frame);
            let _ = self.wake.try_send(());
        }
    }

    fn position(&self) -> f64 {
        self.playbin.query_position::<gst::ClockTime>().map(|t| t.seconds_f64()).unwrap_or(self.snapshot.position)
    }

    fn seek_now(&mut self, to: f64, fast: bool) {
        let to = if self.snapshot.duration > 0.0 { to.clamp(0.0, self.snapshot.duration) } else { to.max(0.0) };
        let flags = if fast {
            gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT | gst::SeekFlags::SNAP_NEAREST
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
            self.snapshot.ended = false;
            self.snapshot.position = to;
        }
    }

    fn tick(&mut self) {
        if !self.loaded {
            return;
        }
        // Keep only the newest seek while one is in flight.
        if !self.busy {
            if let Some((to, fast)) = self.pending_seek.take() {
                self.seek_now(to, fast);
            }
        }
        if let Some(duration) = self.playbin.query_duration::<gst::ClockTime>() {
            self.snapshot.duration = duration.seconds_f64();
        }
        if !self.busy {
            self.snapshot.position = self.position();
        }
        let clock_due = self.last_publish.elapsed() >= Duration::from_millis(200);
        self.publish(clock_due);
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

fn bgra_caps(size: Option<(u32, u32)>) -> gst::Caps {
    let mut caps = gst_video::VideoCapsBuilder::new()
        .format(gst_video::VideoFormat::Bgra)
        .pixel_aspect_ratio(gst::Fraction::new(1, 1));
    if let Some((w, h)) = size {
        caps = caps.width(w as i32).height(h as i32);
    }
    caps.build()
}

fn frame_from_sample(sample: &gst::Sample, rotation: u16) -> Option<Frame> {
    let info = gst_video::VideoInfo::from_caps(sample.caps()?).ok()?;
    let buffer = sample.buffer()?;
    let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &info).ok()?;
    let data = frame.plane_data(0).ok()?;
    let stride = frame.plane_stride()[0] as usize;
    // Converted from YUV, so alpha is already opaque.
    Some(copy_rotated(data, stride, info.width(), info.height(), rotation))
}
