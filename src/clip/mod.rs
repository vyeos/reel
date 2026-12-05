//! Clip export: copies a time range of a file into a new MP4 (or M4A for audio).
//!
//! The range is cut exactly: the picture is decoded and re-encoded as H.264 and
//! the sound as AAC, so the clip starts and ends on the frames that were marked,
//! not on the nearest keyframe. Like playback, this uses the system's own codecs.
//!
//! - Windows: Media Foundation's Source Reader and Sink Writer ([`windows`]).
//! - Elsewhere: not available yet ([`SUPPORTED`] is false and the UI hides it).
//!
//! An export runs on its own thread. The UI polls [`Job::progress`] and picks
//! the outcome up from [`Job::poll`].

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::crop::Region;

#[cfg(windows)]
mod windows;

/// Whether this build can export clips.
pub const SUPPORTED: bool = cfg!(windows);

/// Shortest clip that can be exported, in seconds.
pub const MIN_LENGTH: f64 = 0.1;

#[derive(Clone, Debug)]
pub struct Request {
    pub source: PathBuf,
    pub dest: PathBuf,
    /// Range to keep, in seconds.
    pub start: f64,
    pub end: f64,
    /// Turn the picture this many degrees clockwise (0, 90, 180 or 270), on top
    /// of any turn the file already asks for. Written as the MP4's rotation, the
    /// way phones do it, so players show the clip the way it looked in Reel.
    pub rotation: u16,
    /// Keep only this part of the picture (as the engine plays it, before
    /// `rotation`); `None` keeps all of it.
    pub crop: Option<Region>,
}

pub enum Outcome {
    Done,
    Cancelled,
    Failed(String),
}

pub struct Job {
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    done: flume::Receiver<Outcome>,
}

impl Job {
    /// Fraction of the clip written so far, 0 to 1.
    pub fn progress(&self) -> f32 {
        self.progress.load(Ordering::Relaxed) as f32 / 1000.0
    }

    /// Asks the export to stop. It removes its partial file and reports [`Outcome::Cancelled`].
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// The outcome, once the export has finished.
    pub fn poll(&self) -> Option<Outcome> {
        self.done.try_recv().ok()
    }
}

/// Starts exporting `request` on a new thread.
pub fn start(request: Request) -> Job {
    let progress = Arc::new(AtomicU32::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, done) = flume::bounded(1);
    {
        let progress = progress.clone();
        let cancel = cancel.clone();
        std::thread::Builder::new()
            .name("clip-export".into())
            .spawn(move || {
                let _ = tx.send(run(&request, &progress, &cancel));
            })
            .expect("failed to start the export thread");
    }
    Job { progress, cancel, done }
}

/// Runs an export on the calling thread. The clip is written next to `dest` under a
/// scratch name and only moved into place once it is complete, so a failed or
/// cancelled export leaves nothing behind (and an existing `dest` untouched).
pub fn run(request: &Request, progress: &AtomicU32, cancel: &AtomicBool) -> Outcome {
    if request.end - request.start < MIN_LENGTH {
        return Outcome::Failed("The clip is too short.".into());
    }
    if same_file(&request.source, &request.dest) {
        return Outcome::Failed("A clip can't be saved over the file it comes from.".into());
    }

    let part = part_path(&request.dest);
    #[cfg(windows)]
    let result = windows::export(request, &part, progress, cancel);
    #[cfg(not(windows))]
    let result: Result<(), Error> = {
        let _ = progress;
        Err(Error::Failed("Saving clips isn't available on this system yet.".into()))
    };
    let result = result.and_then(|()| {
        std::fs::rename(&part, &request.dest)
            .map_err(|err| Error::Failed(format!("Couldn't save {} ({err}).", request.dest.display())))
    });

    match result {
        Ok(()) => {
            progress.store(1000, Ordering::Relaxed);
            Outcome::Done
        }
        Err(err) => {
            let _ = std::fs::remove_file(&part);
            match err {
                _ if cancel.load(Ordering::Relaxed) => Outcome::Cancelled,
                Error::Cancelled => Outcome::Cancelled,
                Error::Failed(message) => Outcome::Failed(message),
            }
        }
    }
}

#[allow(dead_code)] // Only built into a working exporter on Windows.
#[derive(Debug)]
enum Error {
    Cancelled,
    Failed(String),
}

/// File extension for a clip: MP4 when there is a picture, M4A for sound only.
pub fn extension(has_video: bool) -> &'static str {
    if has_video { "mp4" } else { "m4a" }
}

/// Default file for a new clip: next to the source, `name (clip).mp4`, then
/// `name (clip 2).mp4` and so on if that is taken.
pub fn suggested_path(source: &Path, has_video: bool) -> PathBuf {
    let dir = source.parent().unwrap_or(Path::new(""));
    let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "clip".into());
    let ext = extension(has_video);
    (1..)
        .map(|n| {
            let name = if n == 1 { format!("{stem} (clip).{ext}") } else { format!("{stem} (clip {n}).{ext}") };
            dir.join(name)
        })
        .find(|path| !path.exists())
        .unwrap()
}

/// The save dialog accepts any name: make sure the clip ends up with an extension
/// that says what it is.
pub fn with_clip_extension(path: PathBuf, has_video: bool) -> PathBuf {
    let ok = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["mp4", "m4v", "mov", "m4a"].contains(&e.to_ascii_lowercase().as_str()));
    if ok {
        path
    } else {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(".");
        name.push(extension(has_video));
        path.with_file_name(name)
    }
}

/// Where a trimmed file ends up. Containers the exporter writes keep their name;
/// anything else (MKV, AVI, MP3...) becomes the same name as `.mp4` / `.m4a`.
pub fn trimmed_path(source: &Path, has_video: bool) -> PathBuf {
    let keeps_name = source.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        let e = e.to_ascii_lowercase();
        if has_video { ["mp4", "m4v", "mov"].contains(&e.as_str()) } else { e == "m4a" }
    });
    if keeps_name { source.to_path_buf() } else { source.with_extension(extension(has_video)) }
}

/// Scratch file a trim is written to before it replaces the original.
pub fn trim_scratch_path(source: &Path, has_video: bool) -> PathBuf {
    let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "clip".into());
    source.with_file_name(format!(".{stem}.reel-trim.{}", extension(has_video)))
}

/// Where an export writes before it is complete: a hidden-style name next to `dest`.
fn part_path(dest: &Path) -> PathBuf {
    let name = dest.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "clip".into());
    let ext = dest.extension().and_then(|e| e.to_str()).unwrap_or("mp4");
    dest.with_file_name(format!(".{name}.reel-part.{ext}"))
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_extension_is_added_when_missing() {
        assert_eq!(with_clip_extension("a/b".into(), true), PathBuf::from("a/b.mp4"));
        assert_eq!(with_clip_extension("a/b.mkv".into(), true), PathBuf::from("a/b.mkv.mp4"));
        assert_eq!(with_clip_extension("a/b.MP4".into(), true), PathBuf::from("a/b.MP4"));
        assert_eq!(with_clip_extension("a/song".into(), false), PathBuf::from("a/song.m4a"));
    }

    #[test]
    fn trim_keeps_the_name_only_for_formats_it_writes() {
        assert_eq!(trimmed_path(Path::new("v/x.mp4"), true), PathBuf::from("v/x.mp4"));
        assert_eq!(trimmed_path(Path::new("v/x.MOV"), true), PathBuf::from("v/x.MOV"));
        assert_eq!(trimmed_path(Path::new("v/x.mkv"), true), PathBuf::from("v/x.mp4"));
        assert_eq!(trimmed_path(Path::new("v/x.mp3"), false), PathBuf::from("v/x.m4a"));
        assert_eq!(trimmed_path(Path::new("v/x.mp4"), false), PathBuf::from("v/x.m4a"));
    }

    #[test]
    fn suggested_name_skips_taken_names() {
        let dir = std::env::temp_dir().join(format!("reel-clip-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("holiday.mkv");
        assert_eq!(suggested_path(&source, true), dir.join("holiday (clip).mp4"));
        std::fs::write(dir.join("holiday (clip).mp4"), b"").unwrap();
        assert_eq!(suggested_path(&source, true), dir.join("holiday (clip 2).mp4"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn too_short_or_self_overwriting_requests_fail() {
        let progress = AtomicU32::new(0);
        let cancel = AtomicBool::new(false);
        let short = Request { source: "a.mp4".into(), dest: "b.mp4".into(), start: 1.0, end: 1.05, rotation: 0, crop: None };
        assert!(matches!(run(&short, &progress, &cancel), Outcome::Failed(_)));

        let file = std::env::temp_dir().join(format!("reel-clip-self-{}.mp4", std::process::id()));
        std::fs::write(&file, b"keep me").unwrap();
        let onto_self = Request { source: file.clone(), dest: file.clone(), start: 0.0, end: 1.0, rotation: 0, crop: None };
        assert!(matches!(run(&onto_self, &progress, &cancel), Outcome::Failed(_)));
        assert_eq!(std::fs::read(&file).unwrap(), b"keep me");
        std::fs::remove_file(&file).unwrap();
    }
}
