//! Linux clip export: GStreamer decodes the range and encodes it again as H.264 and
//! AAC, with whichever encoders are installed.
//!
//! Two pipelines with this thread between them. One plays the source as fast as it
//! goes into appsinks; the other takes frames from appsrcs, encodes them and writes
//! the MP4. In between, frames before and after the marks are dropped, sound is cut
//! to the sample, and times are moved to start at zero. That is what makes the range
//! exact, and the same as on the other systems.

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;

use super::{Error, Request, Watch, Written, video_rate};
use crate::media::{Info, Kind, Track};

/// H.264 encoders in the order they are tried: software first, which behaves the
/// same on every PC, then the graphics card's.
const VIDEO_ENCODERS: [&str; 7] =
    ["x264enc", "openh264enc", "nvh264enc", "vah264enc", "vah264lpenc", "vaapih264enc", "v4l2h264enc"];
const AUDIO_ENCODERS: [&str; 4] = ["fdkaacenc", "avenc_aac", "voaacenc", "faac"];

/// An AAC encoder needs a packet or more before the first sound comes out, and none
/// of GStreamer's say so in the file. Measured by `every_encoder_keeps_step`.
fn warmup(encoder: &str) -> u32 {
    match encoder {
        "fdkaacenc" => 2048,
        "voaacenc" => 1600,
        _ => 1024,
    }
}

/// How long the pipelines may stand still before the export gives up.
const PATIENCE: Duration = Duration::from_secs(30);

fn init() -> Result<(), Error> {
    gst::init().map_err(|err| Error::Failed(format!("GStreamer could not start ({err}).")))
}

fn installed(names: &'static [&'static str]) -> Vec<&'static str> {
    names.iter().copied().filter(|name| gst::ElementFactory::find(name).is_some()).collect()
}

/// Names the package to install when this system can't encode a file with `info`.
pub(super) fn missing(info: &Info) -> Option<String> {
    if init().is_err() {
        return Some("GStreamer could not start.".into());
    }
    if gst::ElementFactory::find("mp4mux").is_none() || gst::ElementFactory::find("h264parse").is_none() {
        return Some(
            "Saving clips needs GStreamer's MP4 parts. Install gstreamer1.0-plugins-good and gstreamer1.0-plugins-bad \
             (on Fedora, gstreamer1-plugins-good and gstreamer1-plugins-bad-free)."
                .into(),
        );
    }
    if info.count(Kind::Video) > 0 && installed(&VIDEO_ENCODERS).is_empty() {
        return Some(
            "Saving clips needs an H.264 encoder. Install gstreamer1.0-plugins-ugly \
             (on Fedora, gstreamer1-plugin-openh264)."
                .into(),
        );
    }
    if info.count(Kind::Audio) > 0 && installed(&AUDIO_ENCODERS).is_empty() {
        return Some(
            "Saving clips needs an AAC encoder. Install gstreamer1.0-libav (on Fedora, gstreamer1-plugin-libav).".into(),
        );
    }
    None
}

pub(super) fn inspect(path: &Path) -> Result<Info, Error> {
    init()?;
    let source = Source::open(path)?;
    let track = |kind| Track { kind, name: None, language: None, text: None, channels: 0, hdr: false, turn: 0 };
    let mut tracks = Vec::new();
    tracks.extend(source.video.iter().map(|_| track(Kind::Video)));
    tracks.extend(source.sounds.iter().map(|_| track(Kind::Audio)));
    let duration = source.pipeline.query_duration::<gst::ClockTime>().map_or(0.0, gst::ClockTime::seconds_f64);
    Ok(Info { duration, tracks, chapters: false, attachments: false })
}

pub(super) fn export(request: &Request, dest: &Path, rate: Option<f64>, watch: &Watch) -> Result<Written, Error> {
    init()?;
    // An encoder can be installed and still not work here (no graphics card, a
    // picture larger than it takes), so the next one gets a try.
    let mut result = None;
    for video in installed(&VIDEO_ENCODERS).into_iter().map(Some).chain([None]) {
        for audio in installed(&AUDIO_ENCODERS).into_iter().map(Some).chain([None]) {
            match transcode(request, dest, rate, video, audio, watch) {
                Err(Trouble::Encoder { sound, message }) => {
                    result = Some(message);
                    let _ = std::fs::remove_file(dest);
                    if !sound {
                        break;
                    }
                }
                Err(Trouble::Other(err)) => return Err(err),
                Ok(written) => return Ok(written),
            }
        }
    }
    Err(Error::Failed(result.unwrap_or_else(|| "No encoder works for this video.".into())))
}

enum Trouble {
    /// Another encoder may do better.
    Encoder { sound: bool, message: String },
    Other(Error),
}

impl<E: Into<Error>> From<E> for Trouble {
    fn from(err: E) -> Self {
        Trouble::Other(err.into())
    }
}

fn make(name: &str) -> Result<gst::Element, Error> {
    let missing = |_| {
        Error::Failed(format!(
            "GStreamer's '{name}' is missing. Install gstreamer1.0-plugins-base, -good and -bad."
        ))
    };
    gst::ElementFactory::make(name).build().map_err(missing)
}

fn broken(err: impl std::fmt::Display) -> Error {
    Error::Failed(format!("GStreamer couldn't be set up for the clip ({err})."))
}

/// A pipeline that is stopped when it is let go of.
struct Pipeline(gst::Pipeline);

impl Drop for Pipeline {
    fn drop(&mut self) {
        let _ = self.0.set_state(gst::State::Null);
    }
}

impl std::ops::Deref for Pipeline {
    type Target = gst::Pipeline;
    fn deref(&self) -> &gst::Pipeline {
        &self.0
    }
}

impl Pipeline {
    /// The error the pipeline ran into, if it did.
    fn error(&self) -> Option<(String, Option<gst::Object>)> {
        let msg = self.bus()?.pop_filtered(&[gst::MessageType::Error])?;
        match msg.view() {
            gst::MessageView::Error(err) => Some((err.error().to_string(), err.src().cloned())),
            _ => None,
        }
    }
}

// ----- decoding ------------------------------------------------------------

/// The source, decoded into appsinks: the first picture and every sound track.
struct Source {
    pipeline: Pipeline,
    video: Option<Picture>,
    sounds: Vec<Sound>,
}

struct Picture {
    sink: gst_app::AppSink,
    crop: gst::Element,
    /// Turn the file asks for, clockwise.
    turn: u16,
}

struct Sound {
    sink: gst_app::AppSink,
    rate: u32,
    channels: u32,
}

impl Source {
    /// Opens a file and stops at the start.
    fn open(path: &Path) -> Result<Self, Error> {
        let pipeline = Pipeline(gst::Pipeline::new());
        let src = make("filesrc")?;
        src.set_property("location", path);
        let decode = make("decodebin")?;
        pipeline.add_many([&src, &decode]).map_err(broken)?;
        src.link(&decode).map_err(broken)?;

        // Tracks turn up on GStreamer's threads; what is built for them comes here.
        let (tx, rx) = mpsc::channel::<Result<Part, Error>>();
        let weak = pipeline.0.downgrade();
        let has_video = std::sync::atomic::AtomicBool::new(false);
        decode.connect_pad_added(move |_, pad| {
            let Some(pipeline) = weak.upgrade() else { return };
            let caps = pad.current_caps().unwrap_or_else(|| pad.query_caps(None));
            let kind = caps.structure(0).map(|s| s.name().to_string()).unwrap_or_default();
            let first = kind.starts_with("video/") && !has_video.swap(true, std::sync::atomic::Ordering::Relaxed);
            let part = if first {
                add_picture(&pipeline, pad)
            } else if kind.starts_with("audio/") {
                add_sound(&pipeline, pad, &caps)
            } else {
                add_nothing(&pipeline, pad).map(|()| Part::Nothing)
            };
            let _ = tx.send(part);
        });

        pipeline.set_state(gst::State::Paused).map_err(|_| Error::new("The file could not be opened."))?;
        wait_until_ready(&pipeline)?;
        let (mut video, mut sounds) = (None, Vec::new());
        for part in rx.try_iter() {
            match part? {
                Part::Picture(mut picture) => {
                    // Tags come after the track does, but before its first frame.
                    picture.turn = picture.crop.static_pad("sink").map_or(0, |pad| turn_of(&pad));
                    video = Some(picture);
                }
                Part::Sound(id, sound) => sounds.push((id, sound)),
                Part::Nothing => {}
            }
        }
        // In the order they have in the file: stream ids end in the track's number.
        sounds.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(Self { pipeline, video, sounds: sounds.into_iter().map(|s| s.1).collect() })
    }

    /// Goes to `at` (from the keyframe before it; the frames between are decoded and
    /// dropped), with everything that was waiting thrown away.
    fn seek(&self, at: f64) -> Result<(), Error> {
        let flags = gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE;
        self.pipeline
            .seek_simple(flags, gst::ClockTime::from_seconds_f64(at.max(0.0)))
            .map_err(|_| Error::new("This file can't be read from the middle."))?;
        wait_until_ready(&self.pipeline)
    }
}

fn wait_until_ready(pipeline: &Pipeline) -> Result<(), Error> {
    let kinds = [gst::MessageType::AsyncDone, gst::MessageType::Error];
    let bus = pipeline.bus().ok_or_else(|| Error::new("GStreamer couldn't be set up for the clip."))?;
    let msg = bus.timed_pop_filtered(gst::ClockTime::from_seconds(30), &kinds);
    match msg.as_ref().map(|m| m.view()) {
        Some(gst::MessageView::AsyncDone(_)) => Ok(()),
        Some(gst::MessageView::Error(err)) => Err(Error::Failed(format!("The file couldn't be read ({}).", err.error()))),
        _ => Err(Error::new("The file took too long to open.")),
    }
}

enum Part {
    Picture(Picture),
    /// With the id of its stream.
    Sound(String, Sound),
    Nothing,
}

/// Adds a chain of elements to a running pipeline and links `pad` to it.
fn extend(pipeline: &gst::Pipeline, pad: &gst::Pad, chain: &[&gst::Element]) -> Result<(), Error> {
    pipeline.add_many(chain.iter().copied()).map_err(broken)?;
    gst::Element::link_many(chain.iter().copied()).map_err(broken)?;
    for element in chain {
        element.sync_state_with_parent().map_err(broken)?;
    }
    let sink = chain[0].static_pad("sink").ok_or_else(|| broken("no sink pad"))?;
    pad.link(&sink).map_err(broken)?;
    Ok(())
}

fn add_picture(pipeline: &gst::Pipeline, pad: &gst::Pad) -> Result<Part, Error> {
    // A few frames wait at most: they are large.
    let sink = gst_app::AppSink::builder().max_buffers(4).sync(false).build();
    sink.set_caps(Some(&gst_video::VideoCapsBuilder::new().format(gst_video::VideoFormat::I420).build()));
    let (queue, convert, crop) = (make("queue")?, make("videoconvert")?, make("videocrop")?);
    // Only does something to interlaced pictures; every frame stays one frame.
    let deinterlace = make("deinterlace")?;
    deinterlace.set_property_from_str("fields", "top");
    extend(pipeline, pad, &[&queue, &convert, &deinterlace, &crop, sink.upcast_ref()])?;
    Ok(Part::Picture(Picture { sink, crop, turn: 0 }))
}

/// The turn the file asks for, from its tags. Mirrored pictures are only turned.
fn turn_of(pad: &gst::Pad) -> u16 {
    let mut turn = 0;
    pad.sticky_events_foreach(|event| {
        if let gst::EventView::Tag(tag) = event.view() {
            if let Some(value) = tag.tag().get::<gst::tags::ImageOrientation>() {
                turn = value.get().rsplit('-').next().and_then(|n| n.parse().ok()).unwrap_or(0) % 360;
            }
        }
        std::ops::ControlFlow::Continue(gst::EventForeachAction::Keep)
    });
    turn
}

fn add_sound(pipeline: &gst::Pipeline, pad: &gst::Pad, caps: &gst::Caps) -> Result<Part, Error> {
    // What every AAC encoder takes: 44.1 or 48 kHz, mono or stereo.
    let field = |name| caps.structure(0).and_then(|s| s.get::<i32>(name).ok());
    let rate = if field("rate") == Some(44_100) { 44_100 } else { 48_000 };
    let channels = if field("channels") == Some(1) { 1 } else { 2 };
    // Never full, so waiting for the picture can't hold up the sound or the other
    // way round. It doesn't run away either: the picture's queue stops the reading.
    let sink = gst_app::AppSink::builder().sync(false).build();
    sink.set_caps(Some(&pcm_caps(rate, channels)));
    let (queue, convert, resample) = (make("queue")?, make("audioconvert")?, make("audioresample")?);
    extend(pipeline, pad, &[&queue, &convert, &resample, sink.upcast_ref()])?;
    let id = pad.stream_id().map(|id| id.to_string()).unwrap_or_default();
    Ok(Part::Sound(id, Sound { sink, rate: rate as u32, channels: channels as u32 }))
}

fn pcm_caps(rate: i32, channels: i32) -> gst::Caps {
    gst::Caps::builder("audio/x-raw")
        .field("format", "S16LE")
        .field("layout", "interleaved")
        .field("rate", rate)
        .field("channels", channels)
        .build()
}

fn add_nothing(pipeline: &gst::Pipeline, pad: &gst::Pad) -> Result<(), Error> {
    let sink = make("fakesink")?;
    // Not waited for: a subtitle may be minutes away.
    sink.set_property("async", false);
    sink.set_property("sync", false);
    extend(pipeline, pad, &[&sink])
}

/// A decoded buffer and when it plays in the file, in nanoseconds.
struct Decoded {
    buffer: gst::Buffer,
    from: i64,
    until: Option<i64>,
}

fn decoded(sample: &gst::Sample) -> Option<Decoded> {
    let buffer = sample.buffer_owned()?;
    let segment = sample.segment()?.downcast_ref::<gst::ClockTime>()?;
    // Times before the segment come out negative rather than not at all.
    let from = match segment.to_stream_time_full(buffer.pts()?)? {
        gst::Signed::Positive(t) => t.nseconds() as i64,
        gst::Signed::Negative(t) => -(t.nseconds() as i64),
    };
    let until = buffer.duration().map(|d| from + d.nseconds() as i64);
    Some(Decoded { buffer, from, until })
}

// ----- encoding ------------------------------------------------------------

/// The clip being written: an appsrc for each track, encoders, and the file.
struct Sink {
    pipeline: Pipeline,
    video: Option<gst_app::AppSrc>,
    sounds: Vec<gst_app::AppSrc>,
    /// Bins the encoders are in, to tell which of them failed.
    sound_encoders: Vec<gst::Element>,
}

fn appsrc(caps: &gst::Caps) -> gst_app::AppSrc {
    gst_app::AppSrc::builder().caps(caps).format(gst::Format::Time).max_bytes(0).build()
}

fn build_sink(source: &Source, dest: &Path, caps: Option<&gst::Caps>, rate: u32, video: Option<&str>, audio: Option<&str>) -> Result<Sink, Error> {
    let pipeline = Pipeline(gst::Pipeline::new());
    let mux = make("mp4mux")?;
    let file = make("filesink")?;
    file.set_property("location", dest);
    pipeline.add_many([&mux, &file]).map_err(broken)?;
    mux.link(&file).map_err(broken)?;
    let chain = |elements: &[&gst::Element]| -> Result<(), Error> {
        pipeline.add_many(elements.iter().copied()).map_err(broken)?;
        gst::Element::link_many(elements.iter().copied().chain([&mux])).map_err(broken)?;
        Ok(())
    };

    let mut sink = None;
    if let (Some(caps), Some(name)) = (caps, video) {
        let src = appsrc(caps);
        let (convert, encoder, parse) = (make("videoconvert")?, video_encoder(name, rate, caps)?, make("h264parse")?);
        chain(&[src.upcast_ref(), &convert, &encoder, &parse])?;
        sink = Some(src);
    }
    let (mut sounds, mut sound_encoders) = (Vec::new(), Vec::new());
    for sound in &source.sounds {
        let Some(name) = audio else { break };
        let src = appsrc(&pcm_caps(sound.rate as i32, sound.channels as i32));
        let (convert, encoder, parse) = (make("audioconvert")?, make(name)?, make("aacparse")?);
        encoder.set_property_from_str("bitrate", if sound.channels == 1 { "128000" } else { "192000" });
        chain(&[src.upcast_ref(), &convert, &encoder, &parse])?;
        sounds.push(src);
        sound_encoders.push(encoder);
    }
    Ok(Sink { pipeline, video: sink, sounds, sound_encoders })
}

/// An H.264 encoder set to `rate` bits a second at most, without frames that wait
/// for later ones, and a keyframe at least every two seconds or so.
fn video_encoder(name: &str, rate: u32, caps: &gst::Caps) -> Result<gst::Element, Error> {
    let encoder = make(name)?;
    let kbps = (rate / 1000).max(1).to_string();
    let bps = rate.to_string();
    let fps = caps.structure(0).and_then(|s| s.get::<gst::Fraction>("framerate").ok());
    let interval = fps.filter(|f| f.numer() > 0).map_or(60, |f| (2 * f.numer() / f.denom().max(1)).clamp(2, 480));
    // Set what this version of the encoder has; the rest keeps its defaults.
    let set = |property: &str, value: &str| {
        if encoder.find_property(property).is_some() {
            encoder.set_property_from_str(property, value);
        }
    };
    set("bframes", "0");
    set("b-frames", "0");
    for property in ["key-int-max", "gop-size", "keyframe-period"] {
        set(property, &interval.to_string());
    }
    match name {
        "x264enc" => {
            // Aim for a quality and treat the rate as the ceiling: still scenes come
            // out smaller than the source, never larger.
            set("speed-preset", "veryfast");
            set("pass", "qual");
            set("quantizer", "18");
            set("bitrate", &kbps);
        }
        "openh264enc" => {
            set("rate-control", "bitrate");
            set("complexity", "medium");
            set("bitrate", &bps);
            set("max-bitrate", &bps);
            set("multi-thread", "0");
        }
        "v4l2h264enc" => {
            let controls = gst::Structure::builder("controls").field("video_bitrate", rate as i32).build();
            encoder.set_property("extra-controls", controls);
        }
        _ => set("bitrate", &kbps),
    }
    Ok(encoder)
}

// ----- the copy ------------------------------------------------------------

fn transcode(
    request: &Request,
    dest: &Path,
    source_rate: Option<f64>,
    video: Option<&str>,
    audio: Option<&str>,
    watch: &Watch,
) -> Result<Written, Trouble> {
    let source = Source::open(&request.source)?;
    if source.video.is_none() && source.sounds.is_empty() {
        return Err(Error::new("This file has no picture or sound to save.").into());
    }
    // The list of encoders ends with none, for files that need none.
    if source.video.is_some() != video.is_some() || source.sounds.is_empty() == audio.is_some() {
        return Err(Trouble::Encoder { sound: true, message: "No encoder works for this file.".into() });
    }

    let caps = match &source.video {
        Some(picture) => Some(prepare_picture(picture, request)?),
        None => None,
    };
    // What is waiting was decoded before the crop was set, so also from zero.
    source.seek(request.start)?;
    let mut rate = 0;
    if let Some(info) = caps.as_ref().and_then(|c| gst_video::VideoInfo::from_caps(c).ok()) {
        let fps = info.fps();
        let fps = if fps.numer() > 0 { f64::from(fps.numer()) / f64::from(fps.denom()) } else { 30.0 };
        rate = video_rate(source_rate, (info.width(), info.height()), fps);
    }
    let sink = build_sink(&source, dest, caps.as_ref(), rate, video, audio)?;
    let encoder_trouble = |message: String, from: Option<gst::Object>| {
        let sound = from.is_some_and(|from| sink.sound_encoders.iter().any(|e| from == *e || from.has_as_ancestor(e)));
        Trouble::Encoder { sound, message: format!("Encoding the clip failed ({message}).") }
    };
    if sink.pipeline.set_state(gst::State::Playing).is_err() {
        let (message, from) = sink.pipeline.error().unwrap_or_else(|| ("it could not start".into(), None));
        return Err(encoder_trouble(message, from));
    }
    source.pipeline.set_state(gst::State::Playing).map_err(|_| Error::new("The file couldn't be read."))?;

    let start = (request.start * 1e9).round() as i64;
    let end = (request.end * 1e9).round() as i64;
    let mut picture_done = sink.video.is_none();
    let mut sounds_done = vec![false; sink.sounds.len()];
    let mut reached = 0i64;
    // A frame is only passed on once the next one says how long it lasts.
    let mut waiting: Option<Decoded> = None;
    let mut last_move = Instant::now();
    loop {
        if let Some((message, _)) = source.pipeline.error() {
            return Err(Error::Failed(format!("The file couldn't be read to the end of the clip ({message}).")).into());
        }
        if let Some((message, from)) = sink.pipeline.error() {
            return Err(encoder_trouble(message, from));
        }
        watch.step(reached as f64 / (end - start).max(1) as f64)?;
        if picture_done && sounds_done.iter().all(|&done| done) {
            break;
        }
        if last_move.elapsed() > PATIENCE {
            return Err(Error::new("The export got stuck.").into());
        }

        for ((sound, out), done) in source.sounds.iter().zip(&sink.sounds).zip(&mut sounds_done) {
            let was_done = *done;
            while let Some(sample) = sound.sink.try_pull_sample(gst::ClockTime::ZERO).filter(|_| !*done) {
                last_move = Instant::now();
                let Some(part) = decoded(&sample) else { continue };
                if part.from >= end {
                    *done = true;
                } else if let Some((buffer, until)) = cut_sound(part, sound, start, end) {
                    let _ = out.push_buffer(buffer);
                    if source.video.is_none() {
                        reached = reached.max(until);
                    }
                }
            }
            *done |= sound.sink.is_eos();
            if *done && !was_done {
                let _ = out.end_of_stream();
            }
        }

        let (Some(picture), Some(out)) = (&source.video, &sink.video) else {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        };
        if picture_done {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        // Wait for the encoder rather than pile up frames in memory.
        let frame_bytes = waiting.as_ref().map_or(1, |w| w.buffer.size() as u64);
        if out.current_level_bytes() > 4 * frame_bytes {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        let next = picture.sink.try_pull_sample(gst::ClockTime::from_mseconds(10));
        if next.is_none() && !picture.sink.is_eos() {
            continue;
        }
        last_move = Instant::now();
        let next = next.as_ref().map(decoded);
        if let Some(None) = next {
            continue;
        }
        let next = next.flatten();
        let following = next.as_ref().map(|n| n.from);
        if let Some(frame) = std::mem::replace(&mut waiting, next) {
            // The frame on screen at the start becomes the first one.
            let until = following.or(frame.until).unwrap_or(frame.from + 33_333_333);
            let (from, until) = (frame.from.max(start), until.min(end));
            if until > from {
                let mut buffer = frame.buffer;
                let writable = buffer.make_mut();
                writable.set_pts(gst::ClockTime::from_nseconds((from - start) as u64));
                writable.set_dts(gst::ClockTime::NONE);
                writable.set_duration(gst::ClockTime::from_nseconds((until - from) as u64));
                let _ = out.push_buffer(buffer);
                reached = until - start;
            }
        }
        if waiting.as_ref().is_none_or(|w| w.from >= end) {
            picture_done = true;
            let _ = out.end_of_stream();
        }
    }
    drop(source.pipeline);

    // Let the encoders finish and the file be completed.
    let bus = sink.pipeline.bus().ok_or_else(|| broken("no bus"))?;
    let kinds = [gst::MessageType::Eos, gst::MessageType::Error];
    let began = Instant::now();
    loop {
        watch.step(1.0)?;
        let msg = bus.timed_pop_filtered(gst::ClockTime::from_mseconds(50), &kinds);
        match msg.as_ref().map(|m| m.view()) {
            Some(gst::MessageView::Eos(_)) => break,
            Some(gst::MessageView::Error(err)) => return Err(encoder_trouble(err.error().to_string(), err.src().cloned())),
            _ if began.elapsed() > PATIENCE * 4 => return Err(Error::new("The export got stuck.").into()),
            _ => {}
        }
    }
    let own = source.video.as_ref().map_or(0, |v| v.turn);
    Ok(Written {
        length: reached as f64 / 1e9,
        sounds: sink.sounds.len(),
        turn: (own + request.rotation) % 360,
        warmup: audio.map_or(0, warmup),
    })
}

/// Sets the crop and says what the frames then look like.
fn prepare_picture(picture: &Picture, request: &Request) -> Result<gst::Caps, Error> {
    // The first frame is waiting already; its caps are from before the crop.
    let pad = picture.crop.static_pad("sink").ok_or_else(|| broken("no pad"))?;
    let caps = pad.current_caps().ok_or_else(|| Error::new("The picture couldn't be read."))?;
    let info = gst_video::VideoInfo::from_caps(&caps).map_err(broken)?;
    let (w, h) = (info.width(), info.height());
    // The crop is drawn on the picture as it plays: upright. The frames here are as
    // stored, so it turns back with them.
    let back = u32::from((360 - picture.turn) % 360);
    let (x, y, cw, ch) = match request.crop.filter(|c| !c.is_full()) {
        Some(crop) => crop.turned(back).pixels((w, h)),
        // H.264 needs even sizes.
        None => (0, 0, w & !1, h & !1),
    };
    for (side, value) in [("left", x), ("top", y), ("right", w - x - cw), ("bottom", h - y - ch)] {
        picture.crop.set_property(side, value as i32);
    }
    let mut caps = caps.copy();
    if let Some(s) = caps.make_mut().structure_mut(0) {
        s.set("width", cw as i32);
        s.set("height", ch as i32);
        s.set("interlace-mode", "progressive");
        // Encoders want a rate even where the frames come at their own times.
        if s.get::<gst::Fraction>("framerate").is_ok_and(|f| f.numer() == 0) {
            s.set("framerate", gst::Fraction::new(30, 1));
        }
    }
    Ok(caps)
}

/// The part of a block of sound that falls inside the clip, moved to its time, and
/// where it ends in the clip.
fn cut_sound(part: Decoded, sound: &Sound, start: i64, end: i64) -> Option<(gst::Buffer, i64)> {
    let frame = 2 * sound.channels as usize;
    let frames = part.buffer.size() / frame;
    let count = |time: i64| ((time.max(0) as f64 * f64::from(sound.rate) / 1e9).round() as usize).min(frames);
    let time = |frames: usize| (frames as f64 * 1e9 / f64::from(sound.rate)).round() as i64;
    let (skip, keep) = (count(start - part.from), count(end - part.from));
    if keep <= skip {
        return None;
    }
    let mut buffer = part.buffer.copy_region(gst::BufferCopyFlags::MEMORY, skip * frame..keep * frame).ok()?;
    let from = part.from + time(skip) - start;
    let until = from + time(keep - skip);
    let writable = buffer.make_mut();
    writable.set_pts(gst::ClockTime::from_nseconds(from.max(0) as u64));
    writable.set_duration(gst::ClockTime::from_nseconds((until - from).max(0) as u64));
    Some((buffer, until))
}

/// Decodes a whole file for the tests to look at.
#[cfg(test)]
pub(super) fn decode(path: &Path) -> super::tests::Seen {
    use super::tests::{Picture, Seen};
    use gstreamer_video::prelude::*;
    init().unwrap();
    let source = Source::open(path).unwrap_or_else(|err| panic!("{} doesn't open: {err:?}", path.display()));
    source.pipeline.set_state(gst::State::Playing).unwrap();
    let mut seen = Seen { turn: source.video.as_ref().map_or(0, |v| v.turn), ..Seen::default() };
    seen.sounds = vec![(48_000, Vec::new()); source.sounds.len()];
    let began = Instant::now();
    loop {
        assert!(source.pipeline.error().is_none() && began.elapsed() < PATIENCE, "decoding {} failed", path.display());
        let mut done = true;
        if let Some(video) = &source.video {
            while let Some(sample) = video.sink.try_pull_sample(gst::ClockTime::from_mseconds(5)) {
                let info = gst_video::VideoInfo::from_caps(sample.caps().unwrap()).unwrap();
                let time = decoded(&sample).unwrap().from as f64 / 1e9;
                let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(sample.buffer().unwrap(), &info).unwrap();
                let (w, h) = (info.width() as usize, info.height() as usize);
                let plane = |n: usize, w: usize, h: usize| -> Vec<u8> {
                    let stride = frame.plane_stride()[n] as usize;
                    (0..h).flat_map(|y| frame.plane_data(n as u32).unwrap()[y * stride..y * stride + w].to_vec()).collect()
                };
                let (cb, cr) = (plane(1, w / 2, h / 2), plane(2, w / 2, h / 2));
                seen.pictures.push(Picture { time, width: w, height: h, luma: plane(0, w, h), cb, cr });
            }
            done &= video.sink.is_eos();
        }
        for (sound, out) in source.sounds.iter().zip(&mut seen.sounds) {
            out.0 = sound.rate;
            while let Some(sample) = sound.sink.try_pull_sample(gst::ClockTime::from_mseconds(1)) {
                let part = decoded(&sample).unwrap();
                // Sound that says it starts later is preceded by silence.
                if out.1.is_empty() {
                    out.1.resize((part.from.max(0) as f64 * f64::from(sound.rate) / 1e9).round() as usize, 0);
                }
                let map = part.buffer.map_readable().unwrap();
                let step = 2 * sound.channels as usize;
                out.1.extend(map.chunks_exact(step).map(|s| i16::from_le_bytes([s[0], s[1]])));
            }
            done &= sound.sink.is_eos();
        }
        if done {
            return seen;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{beeps, request};
    use super::*;
    use crate::media::{mp4, sample};

    /// Which encoder a clip gets depends on what is installed, so each one that is
    /// here has to give the same clip, not just the first.
    #[test]
    fn every_encoder_keeps_step() {
        init().unwrap();
        let dir = sample::Dir::new("encoders");
        let source = dir.mp4("source.mp4", &sample::full());
        let request = request(&source, &dir.0.join("clip.mp4"), 1.5, 3.5);
        let (progress, cancel) = Default::default();
        let watch = Watch { progress: &progress, cancel: &cancel };
        let (videos, sounds) = (installed(&["x264enc", "openh264enc"]), installed(&AUDIO_ENCODERS));
        println!("encoders here: {videos:?} {sounds:?}");
        assert!(!videos.is_empty() && !sounds.is_empty(), "no encoder to test is installed");
        let pairs = videos.iter().map(|&v| (v, sounds[0])).chain(sounds.iter().map(|&s| (videos[0], s)));
        for (video, sound) in pairs {
            let written = match transcode(&request, &request.dest, Some(8e6), Some(video), Some(sound), &watch) {
                Ok(written) => written,
                Err(Trouble::Encoder { message, .. }) => panic!("{video} and {sound}: {message}"),
                Err(Trouble::Other(err)) => panic!("{video} and {sound}: {err:?}"),
            };
            mp4::finish(&request.dest, written.turn, &[], written.warmup, &[]).unwrap();
            let seen = decode(&request.dest);
            let numbers: Vec<usize> = seen.pictures.iter().map(|p| p.number()).collect();
            assert_eq!(numbers, (45..105).collect::<Vec<_>>(), "frames with {video}");
            let beeps = beeps(&seen.sounds[0]);
            println!("{video} and {sound}: beeps at {beeps:?}");
            assert!(beeps.len() == 2 && (beeps[0] - 0.5).abs() < 0.005 && (beeps[1] - 1.5).abs() < 0.005, "{sound}: {beeps:?}");
        }
    }
}
