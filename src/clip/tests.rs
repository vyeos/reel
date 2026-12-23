//! Clips cut from real little files (see `media::sample`) with this system's own
//! decoders and encoders, then opened again and compared with what should be there.
//!
//! A system without the codecs fails these tests: a skipped one would look like a
//! clip that works.

use std::sync::atomic::{AtomicBool, AtomicU32};

use super::*;
use crate::media::sample::{self, AREAS, Dir, HEIGHT, Lines, Spec, WIDTH};

/// A file as this system decodes it.
#[derive(Default)]
pub struct Seen {
    pub pictures: Vec<Picture>,
    /// Rate and the first channel of each sound track.
    pub sounds: Vec<(u32, Vec<i16>)>,
    /// Turn still to be made by a player, clockwise.
    pub turn: u16,
}

pub struct Picture {
    pub time: f64,
    pub width: usize,
    pub height: usize,
    pub luma: Vec<u8>,
    /// At half the size.
    pub cb: Vec<u8>,
    pub cr: Vec<u8>,
}

impl Picture {
    /// The frame number a whole test picture shows.
    pub fn number(&self) -> usize {
        assert_eq!((self.width, self.height), (WIDTH, HEIGHT));
        sample::number(|x, y| self.luma[y * self.width + x])
    }

    /// Which of the test picture's areas is at a place (0 to 1 each way), once the
    /// picture is turned the way a player would.
    fn area(&self, turn: u16, x: f32, y: f32) -> Option<usize> {
        let (x, y) = match turn {
            90 => (y, 1.0 - x),
            180 => (1.0 - x, 1.0 - y),
            270 => (1.0 - y, x),
            _ => (x, y),
        };
        let at = |v: f32, size: usize| ((v * size as f32) as usize).min(size - 1);
        let luma = self.luma[at(y, self.height) * self.width + at(x, self.width)];
        let half = at(y, self.height / 2) * (self.width / 2) + at(x, self.width / 2);
        let found = [luma, self.cb[half], self.cr[half]];
        AREAS.iter().position(|area| area.iter().zip(found).all(|(&a, b)| a.abs_diff(b) < 24))
    }
}

/// When the beeps start, in seconds.
pub fn beeps((rate, samples): &(u32, Vec<i16>)) -> Vec<f64> {
    let window = *rate as usize / 500;
    let loud: Vec<bool> = samples.chunks(window).map(|w| w.iter().any(|s| s.unsigned_abs() > 5000)).collect();
    // A beep starts where it was quiet for a while (a beep crosses zero all the time).
    let starts = (0..loud.len()).filter(|&n| loud[n] && !loud[n.saturating_sub(20)..n].contains(&true));
    starts.map(|n| (n * window) as f64 / f64::from(*rate)).collect()
}

pub fn request(source: &Path, dest: &Path, start: f64, end: f64) -> Request {
    Request { source: source.into(), dest: dest.into(), start, end, rotation: 0, crop: None, mode: Mode::Exact }
}

fn export(request: &Request) -> Report {
    match run(request, &AtomicU32::new(0), &AtomicBool::new(false)) {
        Outcome::Done(report) => report,
        Outcome::Cancelled => panic!("the export was cancelled"),
        Outcome::Failed(message) => panic!("the export failed: {message}"),
    }
}

fn numbers(seen: &Seen) -> Vec<usize> {
    seen.pictures.iter().map(Picture::number).collect()
}

/// Checks a clip of 1.5 to 3.5 s of a [`sample::full`] file.
fn check_exact(clip: &Path) {
    let seen = system::decode(clip);
    assert_eq!(numbers(&seen), (45..105).collect::<Vec<_>>());
    assert!(seen.pictures[0].time.abs() < 0.001, "the first frame is at {}", seen.pictures[0].time);
    assert_eq!(seen.sounds.len(), 2, "both sound tracks");
    let beeps = beeps(&seen.sounds[0]);
    assert!(beeps.len() == 2 && (beeps[0] - 0.5).abs() < 0.03 && (beeps[1] - 1.5).abs() < 0.03, "beeps at {beeps:?}");

    let movie = sample::read(clip);
    let info = movie.info();
    assert!((info.duration - 2.0).abs() < 0.1, "{} s long", info.duration);
    let sounds: Vec<_> = info.of(Kind::Audio).map(|t| (t.language.as_deref(), t.name.as_deref())).collect();
    assert_eq!(sounds, [(Some("eng"), Some("Main")), (Some("deu"), Some("Kommentar"))]);
    assert_eq!(info.of(Kind::Subtitle).next().unwrap().language.as_deref(), Some("fra"));
    let mut cues = Vec::new();
    movie.subtitles(0, 0.0, &mut |cue| {
        cues.push((cue.start, cue.end, cue.text.to_string()));
        true
    })
    .unwrap();
    cues.retain(|c| !c.2.is_empty());
    assert_eq!(cues.len(), 1, "{cues:?}");
    assert!((cues[0].0 - 0.7).abs() < 0.002 && (cues[0].1 - 1.9).abs() < 0.002 && cues[0].2 == "deux\ntrois", "{cues:?}");
}

#[test]
fn exact_clip_of_an_mp4() {
    let dir = Dir::new("exact-mp4");
    let source = dir.mp4("source.mp4", &sample::full());
    let request = request(&source, &dir.0.join("clip.mp4"), 1.5, 3.5);
    let plan = plan(&request);
    assert_eq!((plan.fast, plan.blocked, plan.lost), (Ok(1.0), None, Vec::<String>::new()));
    let report = export(&request);
    assert!((report.start - 1.5).abs() < 0.001 && (report.end - 3.5).abs() < 0.04, "{report:?}");
    check_exact(&request.dest);
    assert_eq!(dir.list(), ["clip.mp4", "source.mp4"]);
}

/// macOS neither plays nor decodes MKV, so there is nothing to export there.
#[cfg(not(target_os = "macos"))]
#[test]
fn exact_clip_of_an_mkv() {
    let dir = Dir::new("exact-mkv");
    let source = dir.mkv("source.mkv", &sample::full());
    let request = request(&source, &dir.0.join("clip.mp4"), 1.5, 3.5);
    assert_eq!(plan(&request).blocked, None);
    export(&request);
    check_exact(&request.dest);
}

#[test]
fn exact_clip_to_the_end() {
    let dir = Dir::new("exact-end");
    let source = dir.mp4("source.mp4", &sample::full());
    let request = request(&source, &dir.0.join("clip.mp4"), 4.0, 5.0);
    export(&request);
    assert_eq!(numbers(&system::decode(&request.dest)), (120..150).collect::<Vec<_>>());
}

#[test]
fn exact_clip_is_cropped_and_turned() {
    let dir = Dir::new("exact-crop");
    let source = dir.mp4("source.mp4", &sample::full());
    // The lower three quarters of the right half: green above blue's neighbour, grey.
    let crop = Region { left: 0.5, top: 0.25, right: 1.0, bottom: 1.0 };
    for rotation in [0, 90, 180, 270] {
        let dest = dir.0.join(format!("clip-{rotation}.mp4"));
        let request = Request { rotation, crop: Some(crop), ..request(&source, &dest, 2.0, 2.5) };
        assert!(plan(&request).fast.is_err(), "a crop can't be copied");
        export(&request);
        let seen = system::decode(&dest);
        assert_eq!(seen.pictures.len(), 15);
        let picture = &seen.pictures[7];
        let upright = (WIDTH / 2, HEIGHT * 3 / 4);
        let turned = if rotation % 180 == 90 && seen.turn == 0 { (upright.1, upright.0) } else { upright };
        assert_eq!((picture.width, picture.height), turned);
        // Turned clockwise, what was on top (green) goes right, below, left.
        let areas = |x, y| picture.area(seen.turn, x, y);
        let expected = match rotation {
            90 => [areas(0.9, 0.5), areas(0.1, 0.5)],
            180 => [areas(0.5, 0.9), areas(0.5, 0.1)],
            270 => [areas(0.1, 0.5), areas(0.9, 0.5)],
            _ => [areas(0.5, 0.1), areas(0.5, 0.9)],
        };
        assert_eq!(expected, [Some(1), Some(3)], "turned {rotation}");
    }
}

/// Phones store video sideways and say so. The crop is drawn on it upright.
#[test]
fn exact_clip_of_a_sideways_video() {
    let dir = Dir::new("exact-sideways");
    let source = dir.mp4("source.mp4", &Spec { rotation: 90, ..sample::full() });
    // Upright it is 192×320: blue and red on top, grey and green below, the numbers
    // down the right side. Keep the top half without them.
    let crop = Region { left: 0.0, top: 0.0, right: 0.75, bottom: 0.5 };
    let request = Request { crop: Some(crop), ..request(&source, &dir.0.join("clip.mp4"), 1.0, 1.5) };
    export(&request);
    let seen = system::decode(&request.dest);
    let picture = &seen.pictures[3];
    let size = (picture.width, picture.height);
    let shown = if seen.turn % 180 == 90 { (size.1, size.0) } else { size };
    assert_eq!(shown, (144, 160));
    assert_eq!([picture.area(seen.turn, 0.1, 0.5), picture.area(seen.turn, 0.9, 0.5)], [Some(2), Some(0)]);
}

#[test]
fn exact_clip_of_sound() {
    let dir = Dir::new("exact-sound");
    let source = dir.mp4("source.m4a", &Spec { sound_only: true, subtitles: Vec::new(), ..sample::full() });
    let request = request(&source, &dir.0.join("clip.m4a"), 1.5, 3.5);
    export(&request);
    let seen = system::decode(&request.dest);
    assert!(seen.pictures.is_empty());
    let beeps = beeps(&seen.sounds[0]);
    assert!(beeps.len() == 2 && (beeps[0] - 0.5).abs() < 0.03, "beeps at {beeps:?}");
}

/// Encoding anew must not make a file larger than what it was cut from.
#[test]
fn exact_clip_does_not_grow() {
    let dir = Dir::new("exact-size");
    let source = dir.mp4("source.mp4", &sample::full());
    let request = request(&source, &dir.0.join("clip.mp4"), 0.0, 5.0);
    export(&request);
    let size = |path: &Path| std::fs::metadata(path).unwrap().len();
    assert!(size(&request.dest) <= size(&source), "{} from {}", size(&request.dest), size(&source));
    assert_eq!(video_rate(Some(500_000.0), (1920, 1080), 60.0), 500_000);
    assert!(video_rate(None, (1920, 1080), 60.0) > 10_000_000);
}

/// A fast clip starts on the keyframe before the mark and keeps every track.
fn check_fast(source: &Path, dest: &Path) {
    let request = Request { mode: Mode::Fast, ..request(source, dest, 1.5, 3.5) };
    let plan = plan(&request);
    assert!(plan.fast.is_ok_and(|start| (start - 1.0).abs() < 0.001) && !plan.encoded && plan.lost.is_empty());
    let report = export(&request);
    assert!((report.start - 1.0).abs() < 0.001 && (report.end - 3.5).abs() < 0.04, "{report:?}");
    let (before, after) = (sample::read(source), sample::read(dest));
    assert_eq!(before.info().tracks, after.info().tracks);
    if let (media::Movie::Mp4(before), media::Movie::Mp4(after)) = (&before, &after) {
        assert_eq!(before.keyframes(), [0.0, 1.0, 2.0, 3.0, 4.0]);
        assert_eq!(after.keyframes(), [0.0, 1.0, 2.0]);
    }
    assert!((after.info().duration - 2.5).abs() < 0.1);
}

#[test]
fn fast_clip_of_an_mp4() {
    let dir = Dir::new("fast-mp4");
    let dest = dir.0.join("clip.mp4");
    check_fast(&dir.mp4("source.mp4", &sample::full()), &dest);
    // And this system plays it: the right frames, the sound in step.
    let seen = system::decode(&dest);
    assert_eq!(numbers(&seen), (30..105).collect::<Vec<_>>());
    let beeps = beeps(&seen.sounds[0]);
    let samples = seen.sounds[0].1.len();
    #[cfg(windows)]
    {
        let request = self::request(&dir.0.join("source.mp4"), &dir.0.join("exact.mp4"), 1.5, 3.5);
        export(&request);
        let mkv = dir.mkv("source.mkv", &sample::full());
        println!("DIAG beeps {:?}", sample::packets(sample::BEEPS).iter().map(|p| p.len()).take(12).collect::<Vec<_>>());
        println!("DIAG tone {:?}", sample::packets(sample::TONE).iter().map(|p| p.len()).take(12).collect::<Vec<_>>());
        for file in [&request.source, &dest, &request.dest, &mkv] {
            system::diag(file);
        }
    }
    let loud = |sound: &(u32, Vec<i16>)| -> Vec<(f64, u16)> {
        sound.1.chunks(4800).enumerate().map(|(n, w)| (n as f64 / 10.0, w.iter().map(|s| s.unsigned_abs()).max().unwrap())).collect()
    };
    let bytes = std::fs::read(&dest).unwrap();
    for (what, names) in [("no edts", &[*b"edts"][..]), ("no both", &[*b"edts", *b"sgpd", *b"sbgp"])] {
        let mut bytes = bytes.clone();
        for name in names {
            for at in 0..bytes.len() - 4 {
                if bytes[at..at + 4] == *name {
                    bytes[at..at + 4].copy_from_slice(b"free");
                }
            }
        }
        let seen = system::decode(&dir.write("variant.mp4", bytes));
        println!("DIAG {what}: {:?} {:?}", self::beeps(&seen.sounds[0]), loud(&seen.sounds[0]));
    }
    let source = system::decode(&dir.0.join("source.mp4"));
    println!("DIAG source: {:?} {:?}", self::beeps(&source.sounds[0]), loud(&source.sounds[0]));
    assert!(beeps.len() == 3 && beeps[0] < 0.03 && (beeps[1] - 1.0).abs() < 0.03, "beeps at {beeps:?} in {samples} samples");
}

#[test]
fn fast_clip_of_an_mkv() {
    let dir = Dir::new("fast-mkv");
    let dest = dir.0.join("clip.mkv");
    check_fast(&dir.mkv("source.mkv", &sample::full()), &dest);
    #[cfg(not(target_os = "macos"))]
    assert_eq!(numbers(&system::decode(&dest)), (30..105).collect::<Vec<_>>());
}

#[test]
fn plan_says_what_is_lost() {
    let dir = Dir::new("plan");
    let mut spec = sample::full();
    spec.subtitles.push(Lines { language: "eng", name: "", cues: vec![(0, 1000, "")] });
    let source = dir.mkv("source.mkv", &spec);
    let exact = request(&source, &dir.0.join("clip.mp4"), 1.0, 2.0);
    assert_eq!(plan(&exact).lost, ["1 subtitle track stored as pictures"]);
    assert_eq!(plan(&Request { mode: Mode::Fast, ..exact.clone() }).lost, Vec::<String>::new());
    assert!(plan(&Request { rotation: 90, ..exact }).fast.is_err(), "MKV can't store a turn");
}

#[test]
fn stopped_or_failed_exports_leave_nothing_behind() {
    let dir = Dir::new("stopped");
    let source = dir.mp4("source.mp4", &sample::full());
    let dest = dir.write("clip.mp4", b"keep me");
    for mode in [Mode::Exact, Mode::Fast] {
        let request = Request { mode, ..request(&source, &dest, 1.0, 3.0) };
        assert!(matches!(run(&request, &AtomicU32::new(0), &AtomicBool::new(true)), Outcome::Cancelled));
        let garbage = Request { source: dir.write("garbage.mp4", [7; 5000]), ..request };
        assert!(matches!(run(&garbage, &AtomicU32::new(0), &AtomicBool::new(false)), Outcome::Failed(_)));
        assert_eq!(std::fs::read(&dest).unwrap(), b"keep me");
        assert_eq!(dir.list(), ["clip.mp4", "garbage.mp4", "source.mp4"]);
    }
}

/// The check that trimming relies on: a clip cut short on its way to the disk must
/// never pass for a good one.
#[test]
fn a_damaged_clip_is_noticed() {
    let dir = Dir::new("damaged");
    let whole = Probe { duration: 5.0, has_video: true, audio_tracks: 2, subtitle_tracks: 1 };
    for source in [dir.mp4("source.mp4", &sample::full()), dir.mkv("source.mkv", &sample::full())] {
        assert!(check(&source, 5.0, &whole).is_ok());
        assert!(check(&source, 9.0, &whole).is_err(), "too short");
        assert!(check(&source, 5.0, &Probe { audio_tracks: 3, ..whole }).is_err(), "a track missing");
    }
    let data = std::fs::read(dir.0.join("source.mp4")).unwrap();
    assert!(check(&dir.write("half.mp4", &data[..data.len() / 2]), 5.0, &whole).is_err());
}

#[test]
fn clip_extension_is_added_when_missing() {
    let source = Path::new("a/source.mkv");
    let named = |path: &str, video, mode| with_clip_extension(path.into(), source, video, mode);
    assert_eq!(named("a/b", true, Mode::Exact), PathBuf::from("a/b.mp4"));
    assert_eq!(named("a/b.mkv", true, Mode::Exact), PathBuf::from("a/b.mkv.mp4"));
    assert_eq!(named("a/b.MP4", true, Mode::Exact), PathBuf::from("a/b.MP4"));
    assert_eq!(named("a/song", false, Mode::Exact), PathBuf::from("a/song.m4a"));
    // A fast clip holds the source's own container, whatever the name says.
    assert_eq!(named("a/b.mkv", true, Mode::Fast), PathBuf::from("a/b.mkv"));
    assert_eq!(named("a/b.mp4", true, Mode::Fast), PathBuf::from("a/b.mp4.mkv"));
}

#[test]
fn trim_keeps_the_name_only_for_formats_it_writes() {
    assert_eq!(trimmed_path(Path::new("v/x.mp4"), true, Mode::Exact), PathBuf::from("v/x.mp4"));
    assert_eq!(trimmed_path(Path::new("v/x.MOV"), true, Mode::Exact), PathBuf::from("v/x.MOV"));
    assert_eq!(trimmed_path(Path::new("v/x.mkv"), true, Mode::Exact), PathBuf::from("v/x.mp4"));
    assert_eq!(trimmed_path(Path::new("v/x.mp3"), false, Mode::Exact), PathBuf::from("v/x.m4a"));
    assert_eq!(trimmed_path(Path::new("v/x.mp4"), false, Mode::Exact), PathBuf::from("v/x.m4a"));
    assert_eq!(trimmed_path(Path::new("v/x.mkv"), true, Mode::Fast), PathBuf::from("v/x.mkv"));
}

#[test]
fn suggested_name_skips_taken_names() {
    let dir = std::env::temp_dir().join(format!("reel-clip-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("holiday.mkv");
    assert_eq!(suggested_path(&source, true, Mode::Exact), dir.join("holiday (clip).mp4"));
    std::fs::write(dir.join("holiday (clip).mp4"), b"").unwrap();
    assert_eq!(suggested_path(&source, true, Mode::Exact), dir.join("holiday (clip 2).mp4"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn too_short_or_self_overwriting_requests_fail() {
    let progress = AtomicU32::new(0);
    let cancel = AtomicBool::new(false);
    let short = Request { source: "a.mp4".into(), dest: "b.mp4".into(), start: 1.0, end: 1.05, rotation: 0, crop: None, mode: Mode::Exact };
    assert!(matches!(run(&short, &progress, &cancel), Outcome::Failed(_)));

    let file = std::env::temp_dir().join(format!("reel-clip-self-{}.mp4", std::process::id()));
    std::fs::write(&file, b"keep me").unwrap();
    let onto_self = Request { source: file.clone(), dest: file.clone(), start: 0.0, end: 1.0, rotation: 0, crop: None, mode: Mode::Exact };
    assert!(matches!(run(&onto_self, &progress, &cancel), Outcome::Failed(_)));
    assert_eq!(std::fs::read(&file).unwrap(), b"keep me");
    std::fs::remove_file(&file).unwrap();
}
