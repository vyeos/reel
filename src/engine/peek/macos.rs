//! AVFoundation's asset reader, set to the moment a frame is wanted of.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::super::Frame;
use super::super::macos::frame_at;
use super::View;

/// Nothing to set up: AVFoundation is always there.
pub struct Session;

impl Session {
    pub fn start() -> Option<Self> {
        Some(Self)
    }
}

pub struct Reader {
    path: PathBuf,
}

impl Reader {
    pub fn open(path: &Path) -> Option<Self> {
        Some(Self { path: path.into() })
    }

    pub fn frame(&mut self, at: f64, view: View, enough: &dyn Fn(Duration) -> bool) -> Option<Frame> {
        objc2::rc::autoreleasepool(|_| unsafe {
            frame_at(&self.path, at, &|display| view.size(display), enough, &|own_turn| {
                (view.crop.map(|c| c.turned(u32::from((360 - own_turn) % 360))), (own_turn + view.rotation) % 360)
            })
        })
    }
}
