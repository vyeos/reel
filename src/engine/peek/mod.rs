//! Small pictures of a file at other moments than the one that plays: over the
//! seek bar, and of the files to go on with.
//!
//! The engine that plays stays out of it. A file is opened a second time, the
//! picture alone, on a thread that decodes one frame when it is asked for one.
//! Of several questions only the last is answered, and the file is closed again
//! soon after, so this costs nothing while nobody looks.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{Frame, copy_rotated, whole_size};
use crate::crop::Region;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

/// How long a file stays open after the last question.
const IDLE: Duration = Duration::from_secs(5);
/// Between keyframes that are far apart, a frame somewhat before the one asked
/// for has to do.
const PATIENCE: Duration = Duration::from_millis(120);

/// How a picture is wanted: as the video is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct View {
    /// What it has to fit in, in device pixels.
    pub room: (u32, u32),
    /// Fills the room instead, cut at the sides where its shape is another. Only for
    /// the whole picture, not turned.
    pub fill: bool,
    /// Part of the picture that is shown, as it plays (upright).
    pub crop: Option<Region>,
    /// Turned clockwise, on top of what the file asks for.
    pub rotation: u16,
}

impl View {
    /// The size to make the whole picture at, which is `display` pixels and upright.
    fn size(&self, display: (u32, u32)) -> (u32, u32) {
        let mut room = self.room;
        if self.fill {
            let (w, h) = (f64::from(display.0.max(1)), f64::from(display.1.max(1)));
            let scale = (f64::from(room.0) / w).max(f64::from(room.1) / h);
            room = ((w * scale).ceil() as u32, (h * scale).ceil() as u32);
        }
        whole_size(display, self.crop, room, self.rotation)
    }

    /// Cuts a frame to the shape of the room, from its middle.
    fn cut(&self, frame: Frame) -> Frame {
        let shape = |side: u32, of: u32, to: u32| ((u64::from(side) * u64::from(to)) / u64::from(of.max(1))) as u32;
        let w = shape(frame.height, self.room.1, self.room.0).clamp(1, frame.width);
        let h = shape(frame.width, self.room.0, self.room.1).clamp(1, frame.height);
        if !self.fill || (w, h) == (frame.width, frame.height) {
            return frame;
        }
        let pitch = frame.width as usize * 4;
        let from = (frame.height - h) as usize / 2 * pitch + (frame.width - w) as usize / 2 * 4;
        copy_rotated(&frame.data[from..], pitch, w, h, 0)
    }
}

enum Msg {
    Ask { path: PathBuf, at: f64, view: View, reply: flume::Sender<Frame> },
    Close,
}

/// The thread with the file. It ends when this is dropped.
pub struct Peek {
    tx: flume::Sender<Msg>,
}

impl Peek {
    pub fn new() -> Self {
        let (tx, rx) = flume::unbounded();
        // Without the thread there are no pictures, which is all it is for.
        let _ = std::thread::Builder::new().name("peek".into()).spawn(move || run(&rx));
        Self { tx }
    }

    /// Asks for the frame at `at` seconds, or one shortly before it. The answer
    /// doesn't come when the file has none, or when something else is asked first.
    pub fn ask(&self, path: &Path, at: f64, view: View) -> flume::Receiver<Frame> {
        let (reply, answer) = flume::bounded(1);
        let _ = self.tx.send(Msg::Ask { path: path.into(), at, view, reply });
        answer
    }

    /// Lets go of the file, so that it can be replaced on disk.
    pub fn close(&self) {
        let _ = self.tx.send(Msg::Close);
    }
}

fn run(rx: &flume::Receiver<Msg>) {
    let Some(_session) = system::Session::start() else { return };
    // `None` for a file that can't be read: it isn't tried for every question.
    let mut open: Option<(PathBuf, Option<system::Reader>)> = None;
    loop {
        let next = match &open {
            Some(_) => rx.recv_timeout(IDLE).map_err(|err| err == flume::RecvTimeoutError::Timeout),
            None => rx.recv().map_err(|_| false),
        };
        let first = match next {
            Ok(msg) => msg,
            Err(true) => {
                open = None;
                continue;
            }
            Err(false) => return,
        };
        let mut asked = None;
        for msg in std::iter::once(first).chain(rx.try_iter()) {
            match msg {
                Msg::Ask { path, at, view, reply } => asked = Some((path, at, view, reply)),
                Msg::Close => (open, asked) = (None, None),
            }
        }
        let Some((path, at, view, reply)) = asked else { continue };
        if open.as_ref().is_none_or(|(there, _)| *there != path) {
            // Closed before the next is opened: one at a time.
            drop(open.take());
            let reader = system::Reader::open(&path);
            open = Some((path, reader));
        }
        let reader = open.as_mut().and_then(|(_, reader)| reader.as_mut());
        // Good enough once it took a while or something newer is waiting.
        let enough = |spent: Duration| spent > PATIENCE || !rx.is_empty();
        if let Some(frame) = reader.and_then(|reader| reader.frame(at.max(0.0), view, &enough)) {
            let _ = reply.send(view.cut(frame));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_that_fills_is_cut_from_the_middle() {
        let view = View { room: (4, 2), fill: true, ..View::default() };
        assert_eq!(view.size((400, 800)), (4, 8), "as wide as the room, and higher");
        assert_eq!(view.size((800, 200)), (8, 2));
        // Every pixel says where it was.
        let frame = |w: u32, h: u32| Frame { width: w, height: h, data: (0..w * h).flat_map(|n| [n as u8; 4]).collect() };
        let cut = view.cut(frame(4, 8));
        assert_eq!((cut.width, cut.height, cut.data[0]), (4, 2, 12), "from the fourth row");
        let cut = view.cut(frame(8, 2));
        assert_eq!((cut.width, cut.height, cut.data[0], cut.data[16]), (4, 2, 2, 10));
        // One smaller than the room keeps its size: the window makes it larger.
        let cut = View { room: (40, 20), ..view }.cut(frame(8, 8));
        assert_eq!((cut.width, cut.height), (8, 4));
    }
}
