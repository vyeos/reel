//! What Reel remembers from one launch to the next: how loud it was, and where
//! long files were left. Kept in the folder the apps share, beside the settings.

use std::path::{Path, PathBuf};

use crate::family;

/// Shorter files start from the beginning.
const LONG: f64 = 300.0;
/// Left before this, a file was hardly started.
const STARTED: f64 = 15.0;
/// The newest this many files are remembered.
const FILES: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sound {
    /// 0 to 1.
    pub volume: f64,
    pub muted: bool,
}

impl Default for Sound {
    fn default() -> Self {
        Self { volume: 0.8, muted: false }
    }
}

/// A long file that was left in the middle.
#[derive(Clone, Debug, PartialEq)]
pub struct Unfinished {
    pub path: PathBuf,
    pub seconds: f64,
    pub duration: f64,
}

pub struct Memory {
    /// `None` when there is nowhere to keep anything.
    dir: Option<PathBuf>,
}

impl Memory {
    pub fn new() -> Self {
        Self { dir: family::dir() }
    }

    fn file(&self, what: &str) -> Option<PathBuf> {
        Some(self.dir.as_ref()?.join(format!("{}-{what}.txt", crate::APP.slug)))
    }

    fn read(&self, what: &str) -> String {
        self.file(what).and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default()
    }

    fn write(&self, what: &str, text: &str) {
        if let Some(path) = self.file(what) {
            let _ = family::write_file(&path, text);
        }
    }

    pub fn sound(&self) -> Sound {
        let mut sound = Sound::default();
        for (key, value) in family::pairs(&self.read("sound")) {
            match key {
                "volume" => {
                    if let Ok(percent) = value.parse::<u32>() {
                        sound.volume = f64::from(percent.min(100)) / 100.0;
                    }
                }
                "muted" => sound.muted = value == "true",
                _ => {}
            }
        }
        sound
    }

    pub fn keep_sound(&self, sound: Sound) {
        self.write("sound", &format!("volume = {}\nmuted = {}\n", (sound.volume * 100.0).round(), sound.muted));
    }

    /// Where `path` was left, and the length it had then.
    pub fn place(&self, path: &Path) -> Option<(f64, f64)> {
        let text = self.read("places");
        let place = text.lines().filter_map(Place::parse).find(|p| Path::new(p.path) == path)?;
        worth_keeping(place.seconds, place.duration).then_some((place.seconds, place.duration))
    }

    /// The files that were left in the middle, the last one first.
    pub fn unfinished(&self) -> Vec<Unfinished> {
        let text = self.read("places");
        let places = text.lines().filter_map(Place::parse).filter(|p| worth_keeping(p.seconds, p.duration));
        places.map(|p| Unfinished { path: p.path.into(), seconds: p.seconds, duration: p.duration }).collect()
    }

    /// Notes where `path` is left, or forgets it when there is nothing to come
    /// back to. Read again each time: another window may have written meanwhile.
    pub fn leave(&self, path: &Path, seconds: f64, duration: f64) {
        if !(duration.is_finite() && duration >= LONG) {
            return;
        }
        let here = path.to_str().filter(|p| !p.contains(['\n', '\r']));
        let Some(here) = here else { return };
        let old = self.read("places");
        let place = Place { seconds, duration, path: here };
        let kept = old.lines().filter_map(Place::parse).filter(|p| p.path != here);
        let text: String = worth_keeping(seconds, duration)
            .then_some(place)
            .into_iter()
            .chain(kept)
            .take(FILES)
            .map(|p| format!("{:.2} {:.2} {}\n", p.seconds, p.duration, p.path))
            .collect();
        if text != old {
            self.write("places", &text);
        }
    }

    pub fn forget(&self, path: &Path) {
        self.leave(path, 0.0, LONG);
    }

    pub fn forget_places(&self) {
        if let Some(path) = self.file("places") {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// A line of the list, the newest first: seconds, length, path.
struct Place<'a> {
    seconds: f64,
    duration: f64,
    path: &'a str,
}

impl<'a> Place<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        let mut parts = line.splitn(3, ' ');
        let seconds = parts.next()?.parse().ok()?;
        let duration = parts.next()?.parse().ok()?;
        Some(Self { seconds, duration, path: parts.next()? })
    }
}

/// A long file, left somewhere in the middle: past its start, and before the
/// end or (in a film) the credits.
pub fn worth_keeping(seconds: f64, duration: f64) -> bool {
    duration >= LONG && seconds >= STARTED && duration - seconds >= (duration * 0.03).clamp(10.0, 180.0)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{FILES, Memory, Sound, worth_keeping};

    fn memory(name: &str) -> (Memory, PathBuf) {
        let dir = std::env::temp_dir().join(format!("reel-memory-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (Memory { dir: Some(dir.clone()) }, dir)
    }

    #[test]
    fn the_volume_comes_back() {
        let (memory, dir) = memory("sound");
        assert_eq!(memory.sound(), Sound { volume: 0.8, muted: false }, "the first time");
        memory.keep_sound(Sound { volume: 0.35, muted: true });
        assert_eq!(memory.sound(), Sound { volume: 0.35, muted: true });
        std::fs::write(dir.join("reel-sound.txt"), "volume = loud\nmuted").unwrap();
        assert_eq!(memory.sound(), Sound::default(), "nonsense counts as nothing");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_the_middle_of_long_files_is_kept() {
        assert!(worth_keeping(600.0, 3600.0));
        assert!(!worth_keeping(100.0, 240.0), "short");
        assert!(!worth_keeping(5.0, 3600.0), "hardly started");
        assert!(!worth_keeping(295.0, 301.0), "the last seconds");
        assert!(!worth_keeping(7150.0, 7200.0), "the credits");
        assert!(!worth_keeping(20.0, f64::NAN));
    }

    #[test]
    fn long_files_go_on_where_they_were_left() {
        let (memory, dir) = memory("places");
        let film = Path::new("/films/a film = 2.mkv");
        assert_eq!(memory.place(film), None);
        memory.leave(film, 1234.5, 7200.0);
        memory.leave(Path::new("/films/b.mkv"), 60.0, 1000.0);
        assert_eq!(memory.place(film), Some((1234.5, 7200.0)));
        let listed: Vec<_> = memory.unfinished().into_iter().map(|file| (file.path, file.seconds)).collect();
        assert_eq!(listed, [(PathBuf::from("/films/b.mkv"), 60.0), (film.into(), 1234.5)], "the last one first");
        memory.leave(film, 7199.0, 7200.0);
        assert_eq!(memory.place(film), None, "watched to the end");
        assert_eq!(memory.place(Path::new("/films/b.mkv")), Some((60.0, 1000.0)));

        for i in 0..FILES + 20 {
            memory.leave(Path::new(&format!("/many/{i}.mkv")), 60.0, 1000.0);
        }
        assert_eq!(memory.read("places").lines().count(), FILES);
        assert_eq!(memory.place(Path::new("/films/b.mkv")), None, "the oldest go first");
        let newest = format!("/many/{}.mkv", FILES + 19);
        assert!(memory.place(Path::new(&newest)).is_some());
        memory.forget(Path::new(&newest));
        assert_eq!(memory.place(Path::new(&newest)), None);
        memory.forget_places();
        assert_eq!(memory.read("places"), "");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
