//! Reading and writing media files without the system's help.
//!
//! The systems' own frameworks decode and encode, but each hides something else:
//! which tracks a file has, what its subtitles say, where its keyframes are. Reel
//! reads that itself for the two containers nearly every video comes in ([`mp4`],
//! which is also MOV and M4A, and [`mkv`], which is also WebM), so it is the same
//! on every system. That also makes the fast kind of clip possible: the file's own
//! data is copied into a new file, with every track, and nothing is encoded.
//!
//! No picture or sound is ever decoded here, only moved.

mod bytes;
pub mod mkv;
pub mod mp4;
#[cfg(any(windows, test))]
pub mod order;
#[cfg(test)]
pub mod sample;
pub mod text;

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use text::Cue;

/// Why an export stopped.
#[derive(Debug)]
pub enum Error {
    Cancelled,
    Failed(String),
}

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Error::Failed(message.into())
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Failed(match err.kind() {
            io::ErrorKind::PermissionDenied => "Reel isn't allowed to write to that folder.".into(),
            io::ErrorKind::StorageFull => "The disk is full.".into(),
            io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData => {
                "The file is damaged or incomplete and couldn't be read.".into()
            }
            _ => format!("Reading or writing the file failed ({err})."),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Video,
    Audio,
    Subtitle,
    /// Time codes, sensor data and the like.
    Other,
}

/// A track as the file describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub kind: Kind,
    pub name: Option<String>,
    /// Language code (`eng`, `en-GB`), when the file names one.
    pub language: Option<String>,
    /// How to read the text of a subtitle track; `None` for pictures.
    pub text: Option<text::Format>,
    /// Sound channels, 0 when unknown.
    pub channels: u32,
    /// High dynamic range or wide colour, which an 8-bit re-encode can't keep.
    pub hdr: bool,
    /// How far players turn the picture, clockwise.
    pub turn: u16,
}

/// What is in a file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub duration: f64,
    pub tracks: Vec<Track>,
    pub chapters: bool,
    /// Attached files (fonts, cover pictures).
    pub attachments: bool,
}

impl Info {
    pub fn count(&self, kind: Kind) -> usize {
        self.of(kind).count()
    }

    pub fn of(&self, kind: Kind) -> impl Iterator<Item = &Track> {
        self.tracks.iter().filter(move |t| t.kind == kind)
    }
}

/// A file in a container Reel reads itself.
pub enum Movie {
    Mp4(mp4::Movie),
    Mkv(mkv::Movie),
}

/// Opens a file. `None` when it is some other kind of file, which only the
/// system's own framework may know.
pub fn open(path: &Path) -> io::Result<Option<Movie>> {
    if let Some(movie) = mkv::Movie::open(path)? {
        return Ok(Some(Movie::Mkv(movie)));
    }
    Ok(mp4::Movie::open(path)?.map(Movie::Mp4))
}

impl Movie {
    pub fn info(&self) -> &Info {
        match self {
            Movie::Mp4(movie) => &movie.info,
            Movie::Mkv(movie) => &movie.info,
        }
    }

    /// Where a copy that has to start on a keyframe would start for `start`, or
    /// why this file can't be cut without encoding.
    pub fn fast_start(&self, start: f64, rotation: u16) -> Result<f64, String> {
        match self {
            Movie::Mp4(movie) => movie.fast_start(start),
            Movie::Mkv(_) if rotation % 360 != 0 => Err("MKV files can't store a turned picture.".into()),
            Movie::Mkv(movie) => movie.fast_start(start),
        }
    }

    /// Copies a range into `dest`, every track included. Returns where it really
    /// starts and ends. `rotation` is a further turn, clockwise.
    pub fn cut(&self, dest: &Path, range: (f64, f64), rotation: u16, watch: &Watch) -> Result<(f64, f64), Error> {
        match self {
            Movie::Mp4(movie) => movie.cut(dest, range, rotation, watch),
            Movie::Mkv(movie) => movie.cut(dest, range, watch),
        }
    }

    /// Reads the text of a subtitle track (counted among the subtitle tracks),
    /// what is shown from `from` on first. `each` returns false to stop.
    pub fn subtitles(&self, index: usize, from: f64, each: &mut dyn FnMut(Cue) -> bool) -> io::Result<()> {
        match self {
            Movie::Mp4(movie) => movie.subtitles(index, each),
            Movie::Mkv(movie) => movie.subtitles(index, from, each),
        }
    }
}

impl Movie {
    /// When the picture's keyframes are shown, in seconds and in order. Empty for an
    /// MKV, where finding them all means reading the whole file.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn keyframes(&self) -> Vec<f64> {
        match self {
            Movie::Mp4(movie) => movie.keyframes(),
            Movie::Mkv(_) => Vec::new(),
        }
    }

    /// Bits per second the picture has between two moments.
    pub fn video_rate(&self, start: f64, end: f64) -> Option<f64> {
        match self {
            Movie::Mp4(movie) => movie.video_rate(start, end),
            Movie::Mkv(movie) => movie.video_rate(start, end),
        }
    }

    /// Checks that everything the file's tables mention is really in it.
    pub fn verify(&self) -> io::Result<()> {
        match self {
            Movie::Mp4(movie) => movie.verify(),
            Movie::Mkv(movie) => movie.verify(),
        }
    }
}

/// How an export is watched and stopped from outside.
pub struct Watch<'a> {
    /// Thousandths done.
    pub progress: &'a AtomicU32,
    pub cancel: &'a AtomicBool,
}

impl Watch<'_> {
    /// Reports how far along the export is (0 to 1). An error once it was cancelled.
    pub fn step(&self, done: f64) -> Result<(), Error> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        self.progress.store((done.clamp(0.0, 0.999) * 1000.0) as u32, Ordering::Relaxed);
        Ok(())
    }
}
