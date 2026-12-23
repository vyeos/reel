//! Headless check of clip export against the clip from `make_test_video`.
//!
//! cargo run --release --example clip_probe -- test.mp4 [start end]
//!
//! Cuts ranges out of the test clip, then decodes each result and checks that
//! it starts on the right frame, has the right length, and that its sound is
//! still in step with the picture. Also checks that a cancelled export leaves
//! no file behind and a failed one leaves an existing file alone.

#[allow(dead_code)]
#[path = "../src/crop.rs"]
mod crop;
#[allow(dead_code)]
#[path = "../src/clip/mod.rs"]
mod clip;
#[allow(dead_code)]
#[path = "../src/folder.rs"]
mod folder;
#[allow(dead_code)]
#[path = "../src/media/mod.rs"]
mod media;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::time::{Duration, Instant};

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::HSTRING;

const FPS: f64 = 30.0;
const W: usize = 1280;

fn main() {
    let source = std::path::absolute(std::env::args().nth(1).expect("usage: clip_probe <test.mp4> [start end]")).unwrap();
    let dir = std::env::temp_dir().join(format!("reel-clip-probe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
        MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
    }

    // `clip_probe --check clip.mp4 start end`: check a clip that was cut from the test video elsewhere.
    if std::env::args().nth(1).as_deref() == Some("--check") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        let clip = std::path::absolute(&args[0]).unwrap();
        check(&clip, args[1].parse().unwrap(), args[2].parse().unwrap());
        println!("clip checks passed");
        return;
    }

    let ranges: Vec<(f64, f64)> = match (std::env::args().nth(2), std::env::args().nth(3)) {
        (Some(a), Some(b)) => vec![(a.parse().unwrap(), b.parse().unwrap())],
        _ => vec![(3.5, 8.25), (0.0, 2.0), (17.1, 20.0)],
    };
    for (start, end) in ranges {
        let dest = dir.join(format!("clip-{start}-{end}.mp4"));
        let request = clip::Request { source: source.clone(), dest: dest.clone(), start, end, rotation: 0, crop: None, mode: clip::Mode::Exact };
        let began = Instant::now();
        match clip::run(&request, &AtomicU32::new(0), &AtomicBool::new(false)) {
            clip::Outcome::Done(_) => {}
            clip::Outcome::Cancelled => panic!("export was cancelled"),
            clip::Outcome::Failed(message) => panic!("export failed: {message}"),
        }
        println!("ok  exported {start}s..{end}s in {:.2}s", began.elapsed().as_secs_f64());
        check(&dest, start, end);
    }

    // Cancelling part way leaves nothing behind.
    let dest = dir.join("cancelled.mp4");
    let job = clip::start(clip::Request { source: source.clone(), dest: dest.clone(), start: 0.0, end: 20.0, rotation: 0, crop: None, mode: clip::Mode::Exact });
    let deadline = Instant::now() + Duration::from_secs(20);
    while job.progress() < 0.05 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    job.cancel();
    let outcome = loop {
        if let Some(outcome) = job.poll() {
            break outcome;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(matches!(outcome, clip::Outcome::Cancelled), "expected the export to be cancelled");
    let left: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("cancelled"))
        .collect();
    assert!(left.is_empty(), "cancelled export left files behind: {left:?}");
    println!("ok  cancel removes the partial file");

    // An existing file is only replaced once the new clip is complete.
    let keep = dir.join("existing.mp4");
    std::fs::write(&keep, b"old").unwrap();
    let bad = clip::Request { source: dir.join("missing.mp4"), dest: keep.clone(), start: 0.0, end: 1.0, rotation: 0, crop: None, mode: clip::Mode::Exact };
    let clip::Outcome::Failed(message) = clip::run(&bad, &AtomicU32::new(0), &AtomicBool::new(false)) else {
        panic!("a missing source should fail")
    };
    println!("ok  missing source fails: {message}");
    assert_eq!(std::fs::read(&keep).unwrap(), b"old");
    println!("ok  failed export leaves the existing file alone");

    // A turn picked in Reel is written as the MP4's rotation, clockwise as shown.
    for rotation in [0u16, 90, 180, 270] {
        let dest = dir.join(format!("turned-{rotation}.mp4"));
        let request = clip::Request { source: source.clone(), dest: dest.clone(), start: 1.0, end: 2.0, rotation, crop: None, mode: clip::Mode::Exact };
        let clip::Outcome::Done(_) = clip::run(&request, &AtomicU32::new(0), &AtomicBool::new(false)) else {
            panic!("turned export failed")
        };
        let shown = display_rotation(&dest);
        println!("ok  turned {rotation}°: the file asks players for {shown}° clockwise");
        assert_eq!(shown, rotation, "the clip should play turned {rotation}° clockwise");
    }
    // A file that is already turned is read upright (the reader turns it), so the
    // clip stores upright frames and asks players only for Reel's turn: 90° in
    // the file and 180° in Reel still play as 270°.
    let dest = dir.join("turned-twice.mp4");
    let request =
        clip::Request { source: dir.join("turned-90.mp4"), dest: dest.clone(), start: 0.0, end: 0.5, rotation: 180, crop: None, mode: clip::Mode::Exact };
    let clip::Outcome::Done(_) = clip::run(&request, &AtomicU32::new(0), &AtomicBool::new(false)) else {
        panic!("turned export failed")
    };
    assert_eq!(stored_size(&dest), (720, 1280), "the frames are stored upright, not squeezed into 1280×720");
    assert_eq!(display_rotation(&dest), 180, "only Reel's turn is left for players");
    println!("ok  a file's own turn is baked in upright, and Reel's is added on top");

    // A crop keeps that part of the picture as it plays: the middle quarter of the
    // test clip, and the left half of the turned clip (which plays 720×1280).
    let middle = crop::Region { left: 0.25, top: 0.25, right: 0.75, bottom: 0.75 };
    let left_half = crop::Region { left: 0.0, top: 0.0, right: 0.5, bottom: 1.0 };
    for (from, region, size) in [(source.clone(), middle, (640, 360)), (dir.join("turned-90.mp4"), left_half, (360, 1280))] {
        let dest = dir.join(format!("cropped-{}x{}.mp4", size.0, size.1));
        let _ = std::fs::remove_file(&dest);
        let request = clip::Request { source: from, dest: dest.clone(), start: 0.0, end: 0.5, rotation: 0, crop: Some(region), mode: clip::Mode::Exact };
        let clip::Outcome::Done(_) = clip::run(&request, &AtomicU32::new(0), &AtomicBool::new(false)) else {
            panic!("cropped export failed")
        };
        assert_eq!(stored_size(&dest), size);
        assert_eq!(display_rotation(&dest), 0);
        println!("ok  cropped to {}x{}", size.0, size.1);
    }

    std::fs::remove_dir_all(&dir).unwrap();
    println!("all checks passed");
}

/// Decodes `path` and checks picture and sound against the range it was cut from.
fn check(path: &Path, start: f64, end: f64) {
    let length = end - start;
    unsafe {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 1).unwrap();
        let attributes = attributes.unwrap();
        attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1).unwrap();
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), &attributes).unwrap();
        let duration = reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            .map(|v| v.Anonymous.Anonymous.Anonymous.uhVal as f64 / 1e7)
            .unwrap();
        println!("    duration {duration:.3}s (wanted {length:.3}s)");
        assert!((duration - length).abs() < 0.08, "duration {duration} should be {length}");

        // Picture as RGB32, so each frame can be identified; sound as 16-bit PCM.
        let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let audio = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
        let rgb = MFCreateMediaType().unwrap();
        rgb.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
        rgb.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).unwrap();
        reader.SetCurrentMediaType(video, None, &rgb).unwrap();
        let pcm = MFCreateMediaType().unwrap();
        pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).unwrap();
        pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).unwrap();
        pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).unwrap();
        reader.SetCurrentMediaType(audio, None, &pcm).unwrap();
        let format = reader.GetCurrentMediaType(audio).unwrap();
        let rate = format.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap() as f64;
        let channels = format.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap() as usize;
        let video_index = (0..)
            .find(|&i| reader.GetNativeMediaType(i, 0).unwrap().GetMajorType().unwrap() == MFMediaType_Video)
            .unwrap();

        let mut frames = Vec::new();
        let mut first_click = None;
        let mut audio_samples = 0usize;
        let (mut video_ended, mut audio_ended) = (false, false);
        loop {
            let (mut index, mut flags, mut time) = (0u32, 0u32, 0i64);
            let mut sample = None;
            reader
                .ReadSample(
                    MF_SOURCE_READER_ANY_STREAM.0 as u32,
                    0,
                    Some(&mut index),
                    Some(&mut flags),
                    Some(&mut time),
                    Some(&mut sample),
                )
                .unwrap();
            if let Some(sample) = sample {
                let buffer = sample.ConvertToContiguousBuffer().unwrap();
                let (mut ptr, mut len) = (std::ptr::null_mut(), 0u32);
                buffer.Lock(&mut ptr, None, Some(&mut len)).unwrap();
                let bytes = std::slice::from_raw_parts(ptr, len as usize);
                if index == video_index {
                    frames.push((time as f64 / 1e7, frame_number(bytes)));
                } else {
                    let pcm: Vec<i16> = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
                    if first_click.is_none()
                        && let Some(i) = pcm.chunks_exact(channels).position(|f| f[0].unsigned_abs() > 16_000)
                    {
                        first_click = Some(time as f64 / 1e7 + i as f64 / rate);
                    }
                    audio_samples += pcm.len() / channels;
                }
                buffer.Unlock().unwrap();
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                // Keep reading until every stream has ended.
                if index == video_index {
                    video_ended = true;
                } else {
                    audio_ended = true;
                }
                if video_ended && audio_ended {
                    break;
                }
            }
        }

        let (first_time, first_frame) = frames[0];
        let wanted_first = (start * FPS).floor() as i64;
        println!(
            "    {} frames, first at {first_time:.3}s is source frame {first_frame} (wanted {wanted_first}), last is {}",
            frames.len(),
            frames.last().unwrap().1
        );
        assert!(first_time.abs() < 0.001, "the first frame should be at 0");
        assert_eq!(first_frame, wanted_first, "the clip should start on the frame on screen at {start}s");
        let wanted_frames = ((end * FPS).ceil() - (start * FPS).floor()) as usize;
        assert!(frames.len().abs_diff(wanted_frames) <= 1, "{} frames, wanted {wanted_frames}", frames.len());
        for pair in frames.windows(2) {
            assert_eq!(pair[1].1, pair[0].1 + 1, "frames should follow on with none missing");
        }

        let audio_length = audio_samples as f64 / rate;
        println!("    sound {audio_length:.3}s");
        assert!((audio_length - length).abs() < 0.06, "sound should last {length}s, lasts {audio_length}s");
        // The first click after the start (AAC smears the one at 0 s in the source itself).
        let wanted_click = start.floor() + 1.0 - start;
        let click = first_click.expect("the clip should contain a click");
        println!("    first click at {click:.3}s (wanted {wanted_click:.3}s)");
        // Anything under a frame is in step.
        assert!((click - wanted_click).abs() < 1.0 / FPS, "sound is out of step with the picture");
    }
}

/// The clockwise turn the video track's `tkhd` matrix asks players for, in degrees.
/// The coded size of the first video stream.
fn stored_size(path: &Path) -> (u32, u32) {
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None).unwrap();
        let native = reader.GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0).unwrap();
        let size = native.GetUINT64(&MF_MT_FRAME_SIZE).unwrap();
        ((size >> 32) as u32, size as u32)
    }
}

fn display_rotation(path: &Path) -> u16 {
    let bytes = std::fs::read(path).unwrap();
    let be32 = |i: usize| i32::from_be_bytes(bytes[i..i + 4].try_into().unwrap());
    // Each `tkhd`; the video track's is the one with a width.
    for at in (4..bytes.len() - 4).filter(|&i| &bytes[i..i + 4] == b"tkhd") {
        let body = at + 4;
        let matrix = body + if bytes[body] == 1 { 52 } else { 40 };
        let width = be32(matrix + 36);
        if width == 0 {
            continue;
        }
        // 16.16 fixed point: [a b; c d], with x' = a x + c y and y' = b x + d y.
        let (a, b) = (be32(matrix) >> 16, be32(matrix + 4) >> 16);
        return match (a, b) {
            (1, 0) => 0,
            (0, 1) => 90,
            (-1, 0) => 180,
            (0, -1) => 270,
            other => panic!("unexpected tkhd matrix {other:?}"),
        };
    }
    panic!("no video tkhd in {}", path.display())
}

/// Which frame of the test clip this is, read from the sweeping bar and the progress strip.
fn frame_number(rgb32: &[u8]) -> i64 {
    let px = |x: usize, y: usize| {
        let i = (y * W + x) * 4;
        (rgb32[i + 2], rgb32[i + 1], rgb32[i])
    };
    let white = |c: (u8, u8, u8)| c.0 > 190 && c.1 > 190 && c.2 > 190;
    let orange = |c: (u8, u8, u8)| c.0 > 190 && (90..180).contains(&c.1) && c.2 < 110;
    // The bar's left edge (x = frame * 12 mod 1280), on a row clear of the marker.
    let y = 300;
    let bar_x = (0..W).find(|&x| white(px(x, y)) && (x == 0 || !white(px(x - 1, y)))).unwrap_or(0);
    // The bar repeats every 320 / 3 frames; the strip (about 2 px a frame) says which lap.
    let strip = (0..W).take_while(|&x| orange(px(x, 714))).count();
    let approx = strip as f64 / W as f64 * 600.0;
    (0..600i64)
        .filter(|f| ((f * 12) % 1280).abs_diff(bar_x as i64) <= 3)
        .min_by(|a, b| (*a as f64 - approx).abs().total_cmp(&(*b as f64 - approx).abs()))
        .unwrap_or(-1)
}
