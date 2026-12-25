//! The tracks a file has, and its subtitles, read by Reel itself so that every
//! system lists the same tracks and shows the same words.
//!
//! All reading happens on a thread of its own: subtitles in an MKV are spread over
//! the whole file, and finding them must not hold up playback. What is found is
//! used as it comes in, starting with what is due now.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use super::{Snapshot, Track};
use crate::media::{self, Kind, text::Cue};

/// Subtitle files are small; anything larger is something else with the wrong name.
const MAX_SRT: u64 = 20 << 20;

/// What the threads have found so far.
#[derive(Default)]
struct Found {
    audio: Vec<Track>,
    /// The file's own subtitle tracks.
    inside: Vec<Track>,
    /// Lines of the track that is shown, in order of time.
    cues: Vec<Cue>,
    /// The track that is shown couldn't be read.
    failed: Option<String>,
    /// When the picture's keyframes are shown, for an engine that can't find them.
    #[cfg(windows)]
    keyframes: Vec<f64>,
}

pub(super) struct Subtitles {
    /// Tells the engine there is something new.
    nudge: Arc<dyn Fn() + Send + Sync>,
    video: PathBuf,
    /// `.srt` files, listed after the file's own tracks.
    files: Vec<PathBuf>,
    selected: Option<usize>,
    error: Option<String>,
    found: Arc<Mutex<Found>>,
    /// The threads that may have the file open, and how to stop them.
    opening: Option<Worker>,
    reading: Option<Worker>,
}

struct Worker {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Worker {
    fn start(name: &str, work: impl FnOnce(&AtomicBool) + Send + 'static) -> Option<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new().name(name.into()).spawn(move || work(&flag)).ok()?;
        Some(Self { stop, thread })
    }

    /// Lets the thread end by itself.
    fn abandon(self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Waits until it has: afterwards it has no file open.
    fn end(self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.thread.join();
    }
}

impl Subtitles {
    pub(super) fn new(nudge: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            nudge: Arc::new(nudge),
            video: PathBuf::new(),
            files: Vec::new(),
            selected: None,
            error: None,
            found: Arc::default(),
            opening: None,
            reading: None,
        }
    }

    /// Forgets the last file and looks at the tracks of a new one.
    pub(super) fn open(&mut self, video: &Path) {
        self.forget(Worker::abandon);
        self.video = video.to_path_buf();
        self.files = files_beside(video);
        let (found, nudge, video) = (self.found.clone(), self.nudge.clone(), self.video.clone());
        self.opening = Worker::start("tracks", move |_| {
            // Other containers have no list of their own; the engine still counts
            // the sound tracks.
            let Ok(Some(movie)) = media::open(&video) else { return };
            let list = |kind| -> Vec<Track> {
                (1..).zip(movie.info().of(kind)).map(|(n, t)| describe(t, n, kind == Kind::Audio)).collect()
            };
            let (audio, inside) = (list(Kind::Audio), list(Kind::Subtitle));
            #[cfg(windows)]
            let keyframes = movie.keyframes();
            let mut found = found.lock().unwrap();
            #[cfg(windows)]
            found.keyframes.extend(keyframes);
            (found.audio, found.inside) = (audio, inside);
            drop(found);
            nudge();
        });
    }

    /// Lets go of every file.
    pub(super) fn close(&mut self) {
        self.forget(Worker::end);
        self.files.clear();
    }

    fn forget(&mut self, stop: fn(Worker)) {
        self.opening.take().into_iter().chain(self.reading.take()).for_each(stop);
        // Threads that are left keep the old place to write to.
        self.found = Arc::default();
        self.selected = None;
        self.error = None;
    }

    /// Shows a track, or none. What is shown at `position` is looked up first.
    pub(super) fn select(&mut self, track: Option<usize>, position: f64) {
        self.reading.take().into_iter().for_each(Worker::abandon);
        self.selected = None;
        self.error = None;
        let inside = {
            let mut found = self.found.lock().unwrap();
            found.cues.clear();
            found.failed = None;
            found.inside.len()
        };
        let Some(track) = track.filter(|&t| t < inside + self.files.len()) else { return };
        self.selected = Some(track);
        let (found, nudge) = (self.found.clone(), self.nudge.clone());
        let source = match track.checked_sub(inside) {
            Some(file) => Err(self.files[file].clone()),
            None => Ok((self.video.clone(), track)),
        };
        self.reading = Worker::start("subtitles", move |stop| {
            // Asked with the list in hand: once another track is chosen and the list
            // cleared, nothing of this one gets into it.
            let add = |cues: Vec<Cue>| {
                let mut found = found.lock().unwrap();
                let wanted = !stop.load(Ordering::Relaxed);
                if wanted {
                    cues.into_iter().for_each(|cue| insert(&mut found.cues, cue));
                }
                wanted
            };
            let result = match source {
                Err(file) => read_srt(&file).map(|cues| {
                    add(cues);
                }),
                Ok((video, track)) => read_track(&video, track, position, &add),
            };
            if let Err(message) = result {
                let mut found = found.lock().unwrap();
                if !stop.load(Ordering::Relaxed) {
                    found.failed = Some(message);
                }
            }
            nudge();
        });
    }

    /// Adds a file to the tracks and shows it.
    pub(super) fn add(&mut self, file: PathBuf, position: f64) {
        let index = self.files.iter().position(|f| *f == file).unwrap_or_else(|| {
            self.files.push(file);
            self.files.len() - 1
        });
        let inside = self.found.lock().unwrap().inside.len();
        self.select(Some(inside + index), position);
    }

    /// The file that is open.
    #[cfg(windows)]
    pub(super) fn video(&self) -> &Path {
        &self.video
    }

    /// The keyframe nearest to a moment, if they are known.
    #[cfg(windows)]
    pub(super) fn keyframe_near(&self, at: f64) -> Option<f64> {
        let found = self.found.lock().unwrap();
        let next = found.keyframes.partition_point(|&k| k < at);
        let near = found.keyframes[next.saturating_sub(1)..].iter().take(2);
        near.copied().min_by(|a, b| (a - at).abs().total_cmp(&(b - at).abs()))
    }

    /// Brings the parts of the snapshot that are kept here up to date. `sounds` is
    /// how many sound tracks the engine sees.
    pub(super) fn update(&mut self, snapshot: &mut Snapshot, sounds: usize) {
        let mut found = self.found.lock().unwrap();
        if let Some(message) = found.failed.take() {
            self.error = Some(message);
            self.selected = None;
        }
        let same = |old: &[Track], new: &[Track]| old == new;
        // Names go with tracks by their order, so only when the counts agree.
        if found.audio.len() == sounds {
            if !same(&snapshot.audio_tracks, &found.audio) {
                snapshot.audio_tracks = found.audio.clone().into();
            }
        } else if snapshot.audio_tracks.len() != sounds {
            let plain = |n| Track { name: format!("Track {n}"), language: None, readable: true };
            snapshot.audio_tracks = (1..=sounds).map(plain).collect();
        }
        if snapshot.subtitle_tracks.len() != found.inside.len() + self.files.len() {
            let files = self.files.iter().map(|file| {
                let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
                Track { name, language: language_of(file, &self.video), readable: true }
            });
            snapshot.subtitle_tracks = found.inside.iter().cloned().chain(files).collect();
        }
        snapshot.subtitle_track = self.selected;
        snapshot.subtitle_error = self.error.clone();
        snapshot.subtitle = shown(&found.cues, snapshot.position).filter(|_| self.selected.is_some());
    }
}

/// What is shown at a time: usually one line, sometimes several at once.
fn shown(cues: &[Cue], position: f64) -> Option<Arc<str>> {
    let started = cues.partition_point(|c| c.start <= position);
    // Lines that started long ago and are still up are not worth going back for.
    let mut up: Vec<&Cue> = cues[started.saturating_sub(16)..started].iter().filter(|c| c.end > position).collect();
    match up.len() {
        0 => None,
        1 => up.pop().map(|c| c.text.clone()),
        _ => Some(up.iter().map(|c| &*c.text).collect::<Vec<_>>().join("\n").into()),
    }
}

/// Puts a line in its place, unless it is there already.
fn insert(cues: &mut Vec<Cue>, cue: Cue) {
    let at = cues.partition_point(|c| c.start < cue.start);
    if !cues[at..].iter().take_while(|c| c.start == cue.start).any(|c| *c == cue) {
        cues.insert(at, cue);
    }
}

/// Hands every line of a track to `add`, until that says to stop.
fn read_track(video: &Path, track: usize, from: f64, add: &dyn Fn(Vec<Cue>) -> bool) -> Result<(), String> {
    let unreadable = || "The subtitles in this file can't be read.".to_string();
    let movie = media::open(video).ok().flatten().ok_or_else(unreadable)?;
    if movie.info().of(Kind::Subtitle).nth(track).is_none_or(|t| t.text.is_none()) {
        return Err("These subtitles are stored as pictures, which can't be shown.".into());
    }
    let result =
        movie.subtitles(track, from, &mut |cue| add(if cue.text.is_empty() { Vec::new() } else { vec![cue] }));
    result.map_err(|_| unreadable())
}

fn read_srt(file: &Path) -> Result<Vec<Cue>, String> {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let wrong = |why: String| format!("Couldn't read {name}: {why}.");
    let size = std::fs::metadata(file).map_err(|err| wrong(err.to_string()))?.len();
    if size > MAX_SRT {
        return Err(wrong("it is too large for a subtitle file".into()));
    }
    let data = std::fs::read(file).map_err(|err| wrong(err.to_string()))?;
    media::text::parse_srt(&data).map_err(wrong)
}

/// The `.srt` files that belong to a video: its own name, with or without a
/// language or a note after it (`film.srt`, `film.en.srt`).
fn files_beside(video: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(stem)) = (video.parent(), video.file_stem()) else { return Vec::new() };
    let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    let stem = stem.to_string_lossy().to_lowercase();
    let belongs = |path: &PathBuf| {
        let is_srt = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("srt"));
        let name = path.file_stem().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        is_srt && name.strip_prefix(&stem).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    };
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(belongs).collect();
    files.sort();
    files
}

/// The language in a name like `film.en.srt`.
fn language_of(file: &Path, video: &Path) -> Option<String> {
    let name = file.file_stem()?.to_string_lossy().into_owned();
    if name.len() <= video.file_stem()?.to_string_lossy().len() {
        return None;
    }
    let code = name.rsplit('.').next()?.to_lowercase();
    language_name(&code).map(|_| code)
}

/// A track's name the way it is shown.
fn describe(track: &media::Track, number: usize, audio: bool) -> Track {
    let language = track.language.as_deref();
    let spoken = language.map(|code| language_name(code).map_or_else(|| code.to_string(), str::to_string));
    let name = match (track.name.as_deref(), spoken) {
        (Some(name), Some(spoken)) if !name.to_lowercase().contains(&spoken.to_lowercase()) => format!("{name} ({spoken})"),
        (Some(name), _) => name.to_string(),
        (None, Some(spoken)) => spoken,
        (None, None) => format!("Track {number}"),
    };
    Track { name, language: track.language.clone(), readable: audio || track.text.is_some() }
}

/// English name of a language by its two- or three-letter code.
fn language_name(code: &str) -> Option<&'static str> {
    const NAMES: [(&str, &str); 62] = [
        ("ar ara", "Arabic"), ("bg bul", "Bulgarian"), ("bn ben", "Bengali"), ("bs bos", "Bosnian"),
        ("ca cat", "Catalan"), ("cs ces cze", "Czech"), ("cy cym wel", "Welsh"), ("da dan", "Danish"),
        ("de deu ger", "German"), ("el ell gre", "Greek"), ("en eng", "English"), ("es spa", "Spanish"),
        ("et est", "Estonian"), ("eu eus baq", "Basque"), ("fa fas per", "Persian"), ("fi fin", "Finnish"),
        ("fil", "Filipino"), ("fr fra fre", "French"), ("ga gle", "Irish"), ("gl glg", "Galician"),
        ("gu guj", "Gujarati"), ("he heb", "Hebrew"), ("hi hin", "Hindi"), ("hr hrv", "Croatian"),
        ("hu hun", "Hungarian"), ("hy hye arm", "Armenian"), ("id ind", "Indonesian"), ("is isl ice", "Icelandic"),
        ("it ita", "Italian"), ("ja jpn", "Japanese"), ("ka kat geo", "Georgian"), ("kk kaz", "Kazakh"),
        ("kn kan", "Kannada"), ("ko kor", "Korean"), ("la lat", "Latin"), ("lt lit", "Lithuanian"),
        ("lv lav", "Latvian"), ("mk mkd mac", "Macedonian"), ("ml mal", "Malayalam"), ("mr mar", "Marathi"),
        ("ms msa may", "Malay"), ("nl nld dut", "Dutch"), ("no nor nb nob nn nno", "Norwegian"), ("pa pan", "Punjabi"),
        ("pl pol", "Polish"), ("pt por", "Portuguese"), ("ro ron rum", "Romanian"), ("ru rus", "Russian"),
        ("sk slk slo", "Slovak"), ("sl slv", "Slovenian"), ("sq sqi alb", "Albanian"), ("sr srp", "Serbian"),
        ("sv swe", "Swedish"), ("sw swa", "Swahili"), ("ta tam", "Tamil"), ("te tel", "Telugu"),
        ("th tha", "Thai"), ("tr tur", "Turkish"), ("uk ukr", "Ukrainian"), ("ur urd", "Urdu"),
        ("vi vie", "Vietnamese"), ("zh zho chi", "Chinese"),
    ];
    // `en-GB` is English too.
    let code = code.split('-').next()?.to_lowercase();
    NAMES.iter().find(|(codes, _)| codes.split(' ').any(|c| c == code)).map(|n| n.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::sample;
    use std::time::{Duration, Instant};

    /// Asks for the snapshot at `position` until `ready` likes it.
    fn wait(subtitles: &mut Subtitles, position: f64, ready: impl Fn(&Snapshot) -> bool) -> Snapshot {
        let mut snapshot = Snapshot { position, ..Snapshot::default() };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            subtitles.update(&mut snapshot, 2);
            if ready(&snapshot) {
                return snapshot;
            }
            assert!(Instant::now() < deadline, "never came: {snapshot:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn lists_and_shows_tracks() {
        let dir = sample::Dir::new("subtitles");
        dir.write("film.srt", "1\n00:00:00,000 --> 00:00:09,000\nfrom a file\n");
        dir.write("Film.de.SRT", "1\n00:00:00,000 --> 00:00:09,000\naus einer Datei\n");
        dir.write("films.srt", "1\n00:00:00,000 --> 00:00:09,000\nanother film\n");
        for video in [dir.mp4("film.mp4", &sample::full()), dir.mkv("film.mkv", &sample::full())] {
            let mut subtitles = Subtitles::new(|| {});
            subtitles.open(&video);
            let snapshot = wait(&mut subtitles, 2.5, |s| s.subtitle_tracks.len() == 3 && !s.audio_tracks.is_empty());
            let names = |tracks: &[Track]| tracks.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
            assert_eq!(names(&snapshot.audio_tracks), ["Main (English)", "Kommentar (German)"]);
            assert_eq!(names(&snapshot.subtitle_tracks), ["French", "Film.de.SRT", "film.srt"]);
            assert_eq!(snapshot.subtitle_tracks[1].language.as_deref(), Some("de"));
            // Off until asked for.
            assert_eq!((snapshot.subtitle_track, snapshot.subtitle), (None, None));

            subtitles.select(Some(0), 2.5);
            let snapshot = wait(&mut subtitles, 2.5, |s| s.subtitle.is_some());
            assert_eq!(snapshot.subtitle.as_deref(), Some("deux\ntrois"));
            // What came before is found as well.
            assert_eq!(wait(&mut subtitles, 1.0, |s| s.subtitle.is_some()).subtitle.as_deref(), Some("un"));
            assert_eq!(wait(&mut subtitles, 1.8, |_| true).subtitle, None);

            subtitles.select(Some(1), 0.0);
            let snapshot = wait(&mut subtitles, 1.8, |s| s.subtitle.is_some());
            assert_eq!(snapshot.subtitle.as_deref(), Some("aus einer Datei"));
            subtitles.select(None, 0.0);
            assert_eq!(wait(&mut subtitles, 1.8, |_| true).subtitle, None);
        }
    }

    #[test]
    fn says_when_subtitles_cannot_be_read() {
        let dir = sample::Dir::new("subtitles-bad");
        let mut spec = sample::full();
        spec.subtitles = vec![sample::Lines { language: "eng", name: "", cues: vec![(0, 1000, "")] }];
        let mut subtitles = Subtitles::new(|| {});
        subtitles.open(&dir.mkv("film.mkv", &spec));
        let snapshot = wait(&mut subtitles, 0.0, |s| !s.subtitle_tracks.is_empty());
        assert!(!snapshot.subtitle_tracks[0].readable);

        subtitles.add(dir.write("notes.srt", "not subtitles"), 0.0);
        let snapshot = wait(&mut subtitles, 0.0, |s| s.subtitle_error.is_some());
        assert_eq!(snapshot.subtitle_error.as_deref(), Some("Couldn't read notes.srt: no subtitles in it."));
        assert_eq!((snapshot.subtitle_track, snapshot.subtitle_tracks.len()), (None, 2));
        // The next choice clears the message.
        subtitles.add(dir.write("good.srt", "00:00:00,000 --> 00:00:09,000\nyes"), 0.0);
        let snapshot = wait(&mut subtitles, 1.0, |s| s.subtitle.is_some());
        assert_eq!((snapshot.subtitle_track, snapshot.subtitle_error), (Some(2), None));
    }
}
