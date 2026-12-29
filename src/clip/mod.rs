//! Clip export: copies a time range of a file into a new one, in one of two ways
//! ([`Mode`]).
//!
//! Exact: the picture is decoded and re-encoded as H.264 and the sound as AAC, so
//! the clip starts and ends on the frames that were marked, not on the nearest
//! keyframe. Like playback, this uses the system's own codecs:
//!
//! - Windows: Media Foundation's Source Reader and Sink Writer ([`windows`]).
//! - macOS: AVFoundation's asset reader and writer ([`macos`]).
//! - Linux: GStreamer, with whichever encoders are installed ([`linux`]).
//!
//! Fast: the file's own data is copied, untouched, from the keyframe at or before
//! the start. That is done by Reel itself, the same way everywhere ([`crate::media`]).
//!
//! An export runs on its own thread. The UI polls [`Job::progress`] and picks
//! the outcome up from [`Job::poll`].

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::crop::Region;
use crate::media::{self, Error, Info, Kind, Track, Watch, mp4};

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;
#[cfg(test)]
mod tests;

/// Shortest clip that can be exported, in seconds.
pub const MIN_LENGTH: f64 = 0.1;

/// How a clip is made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Re-encoded, to start and end on exactly the frames that were marked.
    #[default]
    Exact,
    /// Copied without encoding: nearly instant and nothing lost, but it starts on
    /// the keyframe at or before the mark.
    Fast,
}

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
    pub mode: Mode,
}

/// What an export would do, read from the file before starting it.
#[derive(Clone, Debug)]
pub struct Plan {
    /// Where a fast clip would really start, in seconds, or why there can't be one.
    pub fast: Result<f64, String>,
    /// What the clip won't have that the source does, ready to list.
    pub lost: Vec<String>,
    /// Whether picture and sound are re-encoded.
    pub encoded: bool,
    /// Why this system can't make the clip at all (a missing package, say).
    pub blocked: Option<String>,
}

/// What an export kept, in the source's time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Report {
    pub start: f64,
    pub end: f64,
}

pub enum Outcome {
    /// The clip is written, checked and in place.
    #[cfg_attr(not(test), allow(dead_code))] // What was kept is for the tests.
    Done(Report),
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

/// What a file holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Probe {
    pub duration: f64,
    pub has_video: bool,
    pub audio_tracks: usize,
    pub subtitle_tracks: usize,
}

impl From<&Info> for Probe {
    fn from(info: &Info) -> Self {
        Self {
            duration: info.duration,
            has_video: info.count(Kind::Video) > 0,
            audio_tracks: info.count(Kind::Audio),
            subtitle_tracks: info.count(Kind::Subtitle),
        }
    }
}

/// Opens a file and says what is in it. Not for the UI thread.
#[allow(dead_code)] // The export checks itself; this is for anyone who wants to look again.
pub fn probe(path: &Path) -> Result<Probe, String> {
    match read(path) {
        Ok((_, info)) => Ok(Probe::from(&info)),
        Err(Error::Failed(message)) => Err(message),
        Err(Error::Cancelled) => Err("Cancelled.".into()),
    }
}

/// Reads a file's tracks: with Reel's own reader, or for other containers with the
/// system's (which knows less about them).
fn read(path: &Path) -> Result<(Option<media::Movie>, Info), Error> {
    match media::open(path)? {
        Some(movie) => {
            let info = movie.info().clone();
            Ok((Some(movie), info))
        }
        None => Ok((None, system::inspect(path)?)),
    }
}

/// Works out what `request` would do. Reads the file's headers, so not for the UI thread.
pub fn plan(request: &Request) -> Plan {
    let encoded = request.mode == Mode::Exact;
    let (movie, info) = match read(&request.source) {
        Ok(read) => read,
        Err(err) => {
            let message = match err {
                Error::Failed(message) => message,
                Error::Cancelled => String::new(),
            };
            return Plan { fast: Err(message.clone()), lost: Vec::new(), encoded, blocked: Some(message) };
        }
    };
    let fast = fast_start(request, movie.as_ref());
    let blocked = if encoded { system::missing(&info) } else { fast.clone().err() };
    Plan { fast, lost: lost(&info, request.mode), encoded, blocked }
}

fn fast_start(request: &Request, movie: Option<&media::Movie>) -> Result<f64, String> {
    if request.crop.is_some_and(|c| !c.is_full()) {
        return Err("A cropped picture has to be encoded.".into());
    }
    movie
        .ok_or("Only MP4, MOV, MKV and WebM files can be copied without encoding.")?
        .fast_start(request.start, request.rotation)
}

/// What a clip of a file with `info` doesn't keep.
fn lost(info: &Info, mode: Mode) -> Vec<String> {
    let mut lost = Vec::new();
    if mode == Mode::Exact {
        let count = |n: usize, one: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") };
        if let n @ 1.. = info.count(Kind::Video).saturating_sub(1) {
            lost.push(count(n, "more video track"));
        }
        if let n @ 1.. = info.of(Kind::Subtitle).filter(|t| t.text.is_none()).count() {
            lost.push(format!("{} stored as pictures", count(n, "subtitle track")));
        }
        if info.of(Kind::Video).next().is_some_and(|t| t.hdr) {
            lost.push("HDR colours".into());
        }
        if info.of(Kind::Audio).any(|t| t.channels > 2) {
            lost.push("Surround sound, which becomes stereo".into());
        }
        if info.attachments {
            lost.push("Attached files, such as fonts".into());
        }
    }
    if info.chapters {
        lost.push("Chapters".into());
    }
    lost
}

/// Runs an export on the calling thread. The clip is written next to `dest` under a
/// scratch name and only moved into place once it is complete, on the disk and
/// checked, so a failed or cancelled export leaves nothing behind (and an existing
/// `dest` untouched).
pub fn run(request: &Request, progress: &AtomicU32, cancel: &AtomicBool) -> Outcome {
    if request.end - request.start < MIN_LENGTH {
        return Outcome::Failed("The clip is too short.".into());
    }
    if same_file(&request.source, &request.dest) {
        return Outcome::Failed("A clip can't be saved over the file it comes from.".into());
    }

    let part = part_path(&request.dest);
    let result = write(request, &part, &Watch { progress, cancel }).and_then(|report| {
        // The last chance to change one's mind.
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        std::fs::rename(&part, &request.dest)
            .map_err(|err| Error::Failed(format!("Couldn't save {} ({err}).", request.dest.display())))?;
        // On Unix the new name itself is only safe once its folder is written too.
        #[cfg(unix)]
        if let Some(dir) = request.dest.parent().and_then(|dir| std::fs::File::open(dir).ok()) {
            let _ = dir.sync_all();
        }
        Ok(report)
    });

    match result {
        Ok(report) => {
            progress.store(1000, Ordering::Relaxed);
            Outcome::Done(report)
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

/// Writes the whole clip to `part`, makes sure it is on the disk, and checks it.
fn write(request: &Request, part: &Path, watch: &Watch) -> Result<Report, Error> {
    let (movie, info) = read(&request.source)?;
    let (report, wanted) = match request.mode {
        Mode::Fast => {
            fast_start(request, movie.as_ref()).map_err(Error::Failed)?;
            let movie = movie.ok_or_else(|| Error::new("This file can't be copied without encoding."))?;
            let (start, end) = movie.cut(part, (request.start, request.end), request.rotation, watch)?;
            (Report { start, end }, Probe { subtitle_tracks: 0, audio_tracks: 0, ..Probe::from(&info) })
        }
        Mode::Exact => {
            if let Some(missing) = system::missing(&info) {
                return Err(Error::Failed(missing));
            }
            let rate = movie.as_ref().and_then(|m| m.video_rate(request.start, request.end));
            let rate = rate.or_else(|| whole_rate(&request.source, info.duration));
            let written = system::export(request, part, rate, watch)?;
            let subtitles = movie.as_ref().map(|m| subtitles(m, request)).transpose()?.unwrap_or_default();
            let sounds: Vec<Track> = info.of(Kind::Audio).cloned().collect();
            // Names go with sound tracks by their order, so only if none went missing.
            let sounds = if sounds.len() == written.sounds { sounds } else { Vec::new() };
            mp4::finish(part, written.turn, &sounds, written.warmup, &subtitles)?;
            let wanted = Probe {
                audio_tracks: written.sounds,
                subtitle_tracks: subtitles.len(),
                ..Probe::from(&info)
            };
            (Report { start: request.start, end: request.start + written.length }, wanted)
        }
    };
    // Windows only flushes files opened for writing.
    std::fs::File::options().write(true).open(part)?.sync_all()?;
    check(part, report.end - report.start, &wanted)?;
    Ok(report)
}

/// What the system's exporter wrote.
struct Written {
    /// Seconds of picture, or of sound when there is no picture.
    length: f64,
    /// Sound tracks in the clip.
    sounds: usize,
    /// How far players must turn the picture, clockwise.
    turn: u16,
    /// Samples of silence at the start of each sound track that the file doesn't
    /// tell players to skip.
    warmup: u32,
}

/// Opens the finished clip again and compares it with what it should be. Trimming
/// replaces the original on the strength of this.
fn check(path: &Path, length: f64, wanted: &Probe) -> Result<(), Error> {
    let movie = media::open(path)?.ok_or_else(|| Error::new("The clip that was written can't be read back."))?;
    movie.verify()?;
    let found = Probe::from(movie.info());
    if (found.duration - length).abs() > 0.5 {
        let message = format!("The clip came out {:.1} s long instead of {length:.1} s, so it wasn't kept.", found.duration);
        return Err(Error::Failed(message));
    }
    if found.has_video != wanted.has_video
        || found.audio_tracks < wanted.audio_tracks
        || found.subtitle_tracks < wanted.subtitle_tracks
    {
        return Err(Error::new("The clip came out with tracks missing, so it wasn't kept."));
    }
    Ok(())
}

/// Bits per second of a whole file: the most its picture can have.
fn whole_rate(path: &Path, duration: f64) -> Option<f64> {
    let size = std::fs::metadata(path).ok()?.len();
    (duration > 0.0).then(|| size as f64 * 8.0 / duration)
}

/// The bit rate for a picture encoded anew. As much as the same part of the source
/// has, so a clip never grows, and at least enough to make out what is in it.
fn video_rate(source: Option<f64>, (w, h): (u32, u32), fps: f64) -> u32 {
    let generous = f64::from(w) * f64::from(h) * fps * 0.12;
    source.unwrap_or(generous.max(1e6)).clamp(150_000.0, 80_000_000.0) as u32
}

/// The text subtitles that show during the clip, in its own time.
fn subtitles(movie: &media::Movie, request: &Request) -> Result<Vec<mp4::Subtitles>, Error> {
    let mut out = Vec::new();
    for (index, track) in movie.info().of(Kind::Subtitle).enumerate().filter(|(_, t)| t.text.is_some()) {
        let mut cues = Vec::new();
        movie.subtitles(index, request.start, &mut |mut cue| {
            if cue.start > request.end + 1.0 {
                return false;
            }
            cue.start = cue.start.max(request.start) - request.start;
            cue.end = cue.end.min(request.end) - request.start;
            if cue.end > cue.start && !cue.text.is_empty() {
                cues.push(cue);
            }
            true
        })?;
        cues.sort_by(|a, b| a.start.total_cmp(&b.start));
        out.push(mp4::Subtitles { language: track.language.clone(), name: track.name.clone(), cues });
    }
    Ok(out)
}

/// File extension for a clip. Exact clips are MP4 when there is a picture, M4A
/// for sound only; fast ones stay in the source's own container.
fn extension(source: &Path, has_video: bool, mode: Mode) -> String {
    let own = source.extension().and_then(|e| e.to_str());
    match (mode, own) {
        (Mode::Fast, Some(own)) => own.to_string(),
        _ if has_video => "mp4".into(),
        _ => "m4a".into(),
    }
}

/// Default file for a new clip: next to the source, `name (clip).mp4`, then
/// `name (clip 2).mp4` and so on if that is taken.
pub fn suggested_path(source: &Path, has_video: bool, mode: Mode) -> PathBuf {
    let dir = source.parent().unwrap_or(Path::new(""));
    let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "clip".into());
    let ext = extension(source, has_video, mode);
    (1..)
        .map(|n| {
            let name = if n == 1 { format!("{stem} (clip).{ext}") } else { format!("{stem} (clip {n}).{ext}") };
            dir.join(name)
        })
        .find(|path| !path.exists())
        .unwrap()
}

/// The save dialog accepts any name: make sure the clip ends up with an extension
/// that says what it is. Another video or sound file's gives way to it; anything
/// else after a dot is part of the name.
pub fn with_clip_extension(path: PathBuf, source: &Path, has_video: bool, mode: Mode) -> PathBuf {
    let wanted = extension(source, has_video, mode);
    let ok = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        let same_kind = ["mp4", "m4v", "mov", "m4a"];
        let e = e.to_ascii_lowercase();
        let wanted = wanted.to_ascii_lowercase();
        e == wanted || same_kind.contains(&e.as_str()) && same_kind.contains(&wanted.as_str())
    });
    if ok {
        path
    } else if crate::folder::is_media(&path) {
        path.with_extension(wanted)
    } else {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(".");
        name.push(wanted);
        path.with_file_name(name)
    }
}

/// Where a trimmed file ends up. Containers the exporter writes keep their name;
/// anything else (MKV, AVI, MP3...) becomes the same name as `.mp4` / `.m4a`.
pub fn trimmed_path(source: &Path, has_video: bool, mode: Mode) -> PathBuf {
    if mode == Mode::Fast {
        return source.to_path_buf();
    }
    let keeps_name = source.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        let e = e.to_ascii_lowercase();
        if has_video { ["mp4", "m4v", "mov"].contains(&e.as_str()) } else { e == "m4a" }
    });
    if keeps_name { source.to_path_buf() } else { source.with_extension(extension(source, has_video, mode)) }
}

/// Scratch file a trim is written to before it replaces the original.
pub fn trim_scratch_path(source: &Path, has_video: bool, mode: Mode) -> PathBuf {
    let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "clip".into());
    source.with_file_name(format!(".{stem}.reel-trim.{}", extension(source, has_video, mode)))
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
