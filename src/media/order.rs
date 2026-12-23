//! Which of a file's tracks is which, where Media Foundation lists them another way.
//!
//! Its source reader lists the tracks of an MP4 last one first and those of an MKV as
//! they come, and its media engine has an order of its own. Names, and what the user
//! picks, go by the order in the file. Nothing says which way round a list is, but the
//! place of the picture and the languages give it away.

use super::{Info, Kind};

/// A track as Media Foundation describes it.
pub struct Listed {
    pub video: bool,
    /// As a rule two letters, where the file has three.
    pub language: Option<String>,
}

/// Whether a list of a file's tracks, or of its sound tracks alone, is the wrong way
/// round. `usual` is the answer when nothing tells.
pub fn is_reversed(listed: &[Listed], info: &Info, usual: bool) -> bool {
    let pictures = listed.iter().any(|l| l.video);
    let is_listed = |kind| kind == Kind::Audio || kind == Kind::Video && pictures;
    let tracks: Vec<_> = info.tracks.iter().filter(|t| is_listed(t.kind)).collect();
    if tracks.len() != listed.len() {
        return usual;
    }
    // Codes of one language nearly always start alike. Where they don't (`es`, `spa`),
    // they count against both ways.
    let start = |code: &Option<String>| code.as_ref().and_then(|c| c.get(..2)).map(str::to_lowercase);
    let unlike = |(track, listed): (&&super::Track, &Listed)| {
        let language = listed.language.is_some() && start(&track.language) != start(&listed.language);
        2 * usize::from((track.kind == Kind::Video) != listed.video) + usize::from(language)
    };
    let forward: usize = tracks.iter().zip(listed).map(unlike).sum();
    let backward: usize = tracks.iter().zip(listed.iter().rev()).map(unlike).sum();
    if forward == backward { usual } else { backward < forward }
}

/// The streams of a reader that has `path` open, in the order of the file.
#[cfg(windows)]
pub fn streams_of(
    reader: &windows::Win32::Media::MediaFoundation::IMFSourceReader,
    path: &std::path::Path,
) -> Vec<(u32, windows::Win32::Media::MediaFoundation::IMFMediaType)> {
    use windows::Win32::Media::MediaFoundation::{MF_SD_LANGUAGE, MFMediaType_Video};

    let streams = (0..).map_while(|index| Some((index, unsafe { reader.GetNativeMediaType(index, 0) }.ok()?)));
    let mut streams: Vec<_> = streams.collect();
    if let Ok(Some(movie)) = super::open(path) {
        let describe = |(index, format): &(u32, windows::Win32::Media::MediaFoundation::IMFMediaType)| unsafe {
            Listed {
                video: format.GetMajorType().is_ok_and(|major| major == MFMediaType_Video),
                language: reader.GetPresentationAttribute(*index, &MF_SD_LANGUAGE).ok().map(|l| l.to_string()),
            }
        };
        let listed: Vec<_> = streams.iter().map(describe).collect();
        if is_reversed(&listed, movie.info(), matches!(movie, super::Movie::Mp4(_))) {
            streams.reverse();
        }
    }
    streams
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::sample::{self, Dir};

    #[test]
    fn tells_which_way_round_tracks_are() {
        let dir = Dir::new("order");
        let movie = sample::read(&dir.mp4("film.mp4", &sample::full()));
        let info = movie.info();
        let list = |tracks: &[(bool, &str)]| -> Vec<Listed> {
            let language = |l: &str| Some(l.to_string()).filter(|l| !l.is_empty());
            tracks.iter().map(|&(video, l)| Listed { video, language: language(l) }).collect()
        };
        let (forward, backward) = ([(true, ""), (false, "en"), (false, "de")], [(false, "de"), (false, "en"), (true, "")]);
        for usual in [true, false] {
            assert!(!is_reversed(&list(&forward), info, usual));
            assert!(is_reversed(&list(&backward), info, usual));
            // The picture tells even where nothing else does, and so do the languages.
            assert!(is_reversed(&list(&[(false, "de"), (false, "en")]), info, usual));
            assert!(!is_reversed(&list(&[(false, "en"), (false, "de")]), info, usual));
            assert!(is_reversed(&list(&[(false, ""), (false, ""), (true, "")]), info, usual));
            // A track is missing: no telling.
            assert_eq!(is_reversed(&list(&forward[..2]), info, usual), usual);
        }
    }
}
