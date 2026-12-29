//! A `playbin` of its own that never plays: it is paused, and goes to the moment
//! a frame is wanted of.

use std::path::Path;
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;

use super::super::linux::{bgra_caps, frame_from_sample, orientation, upright_size};
use super::super::Frame;
use super::View;

/// How long the pipeline may take to open a file or to seek in it.
const WAIT: gst::ClockTime = gst::ClockTime::from_seconds(10);

pub struct Session;

impl Session {
    pub fn start() -> Option<Self> {
        gst::init().ok().map(|()| Self)
    }
}

pub struct Reader {
    playbin: gst::Element,
    capsfilter: gst::Element,
    sink: gst_app::AppSink,
    /// The upright picture, the shape of its pixels applied.
    display: (u32, u32),
    /// The turn the file asks for.
    turn: u16,
    size: (u32, u32),
    /// Going to the very frame took too long here: a keyframe has to do.
    slow: bool,
}

impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.playbin.set_state(gst::State::Null);
    }
}

impl Reader {
    pub fn open(path: &Path) -> Option<Self> {
        let make = |name: &str| gst::ElementFactory::make(name).build().ok();
        let playbin = make("playbin")?;
        playbin.set_property_from_str("flags", "video");
        playbin.set_property("uri", gst::glib::filename_to_uri(path, None).ok()?.as_str());
        let (convert, scale, capsfilter) = (make("videoconvert")?, make("videoscale")?, make("capsfilter")?);
        capsfilter.set_property("caps", bgra_caps(None));
        let sink = gst_app::AppSink::builder().max_buffers(1).sync(false).build();
        let chain = [&convert, &scale, &capsfilter, sink.upcast_ref()];
        let bin = gst::Bin::new();
        bin.add_many(chain).ok()?;
        gst::Element::link_many(chain).ok()?;
        let pad = convert.static_pad("sink")?;
        bin.add_pad(&gst::GhostPad::with_target(&pad).ok()?).ok()?;
        playbin.set_property("video-sink", &bin);

        // From here on it is stopped when it is let go of, whatever comes.
        let mut reader = Self { playbin, capsfilter, sink, display: (0, 0), turn: 0, size: (0, 0), slow: false };
        reader.playbin.set_state(gst::State::Paused).ok()?;
        reader.playbin.state(WAIT).0.ok()?;
        pad.sticky_events_foreach(|event| {
            if let gst::EventView::Tag(tag) = event.view()
                && let Some(turn) = orientation(tag.tag())
            {
                reader.turn = turn;
            }
            std::ops::ControlFlow::Continue(gst::EventForeachAction::Keep)
        });
        let info = gst_video::VideoInfo::from_caps(&*pad.current_caps()?).ok()?;
        reader.display = upright_size(&info, reader.turn)?;
        Some(reader)
    }

    pub fn frame(&mut self, at: f64, view: View, enough: &dyn Fn(Duration) -> bool) -> Option<Frame> {
        let size = view.size(self.display);
        // Frames come as they are stored, and are turned when they are copied out.
        let size = if self.turn % 180 == 90 { (size.1, size.0) } else { size };
        if size != self.size {
            self.size = size;
            self.capsfilter.set_property("caps", bgra_caps(Some(size)));
        }
        let how = if self.slow {
            gst::SeekFlags::KEY_UNIT | gst::SeekFlags::SNAP_BEFORE
        } else {
            gst::SeekFlags::ACCURATE
        };
        let began = Instant::now();
        self.playbin.seek_simple(gst::SeekFlags::FLUSH | how, gst::ClockTime::from_seconds_f64(at)).ok()?;
        self.playbin.state(WAIT).0.ok()?;
        self.slow |= enough(began.elapsed()) && began.elapsed() > super::PATIENCE;
        let crop = view.crop.map(|c| c.turned(u32::from((360 - self.turn) % 360)));
        frame_from_sample(&self.sink.pull_preroll().ok()?, crop, (self.turn + view.rotation) % 360)
    }
}
