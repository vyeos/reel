//! The other files in the open file's folder, for the next and previous keys.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

const VIDEO: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "mpg", "mpeg", "ts", "mts", "m2ts", "3gp", "flv", "ogv",
];
const SOUND: &[&str] = &["mp3", "m4a", "aac", "flac", "wav", "ogg", "oga", "opus", "wma", "aif", "aiff"];

/// Whether the name says it is a video or sound file.
pub fn is_media(path: &Path) -> bool {
    is(path, VIDEO) || is(path, SOUND)
}

/// Whether the name says it is only sound.
pub fn is_sound(path: &Path) -> bool {
    is(path, SOUND)
}

/// The files next to `path` that are of its kind (videos with a video, sound
/// with sound), itself among them, ordered by name with numbers by value.
pub fn siblings(path: &Path) -> Vec<PathBuf> {
    let kind = if is(path, SOUND) { SOUND } else { VIDEO };
    let mut files: Vec<PathBuf> = path
        .parent()
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        // Not the hidden files an export writes to.
        .filter(|p| is(p, kind) && !hidden(p) && p.is_file())
        .collect();
    if !files.iter().any(|p| p == path) {
        files.push(path.to_path_buf());
    }
    files.sort_by(|a, b| natural_cmp(&key(a), &key(b)));
    files
}

/// The next (`1`) or previous (`-1`) file that is still there, wrapping around.
pub fn step(files: &[PathBuf], from: &Path, direction: isize) -> Option<PathBuf> {
    let index = files.iter().position(|p| p == from)? as isize;
    let len = files.len() as isize;
    (1..len)
        .map(|n| &files[(index + n * direction).rem_euclid(len) as usize])
        .find(|p| p.is_file())
        .cloned()
}

fn is(path: &Path, kinds: &[&str]) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| kinds.iter().any(|k| k.eq_ignore_ascii_case(e)))
}

fn hidden(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))
}

fn key(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Compares names with runs of digits ordered by value: "episode 2" before "episode 10".
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    loop {
        let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) else { return a.len().cmp(&b.len()) };
        let order = if x.is_ascii_digit() && y.is_ascii_digit() {
            let digits = |s: &str| s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            let ((da, ra), (db, rb)) = (a.split_at(digits(a)), b.split_at(digits(b)));
            (a, b) = (ra, rb);
            let (na, nb) = (da.trim_start_matches('0'), db.trim_start_matches('0'));
            na.len().cmp(&nb.len()).then_with(|| na.cmp(nb)).then_with(|| da.len().cmp(&db.len()))
        } else {
            (a, b) = (&a[x.len_utf8()..], &b[y.len_utf8()..]);
            x.cmp(&y)
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{siblings, step};

    #[test]
    fn steps_through_a_folder() {
        let dir = std::env::temp_dir().join(format!("reel-folder-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["Show 10.mkv", "show 2.MP4", "Show 1.mkv", "theme.mp3", "notes.txt", ".show 2.reel-trim.mp4"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let at = |name: &str| dir.join(name);
        let files = siblings(&at("Show 1.mkv"));
        assert_eq!(files, [at("Show 1.mkv"), at("show 2.MP4"), at("Show 10.mkv")]);
        assert_eq!(siblings(&at("theme.mp3")), [at("theme.mp3")], "sound with sound");

        assert_eq!(step(&files, &at("Show 1.mkv"), 1), Some(at("show 2.MP4")));
        assert_eq!(step(&files, &at("Show 1.mkv"), -1), Some(at("Show 10.mkv")), "around the end");
        std::fs::remove_file(at("show 2.MP4")).unwrap();
        assert_eq!(step(&files, &at("Show 1.mkv"), 1), Some(at("Show 10.mkv")), "a deleted file is passed over");
        std::fs::remove_file(at("Show 10.mkv")).unwrap();
        assert_eq!(step(&files, &at("Show 1.mkv"), 1), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
