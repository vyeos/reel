//! Small real video files for the tests, made on the spot.
//!
//! The picture is H.264, written without an encoder: every block that changes is
//! stored as plain pixels, everything else is marked "same as before". So each
//! system's decoder can be checked against pictures known to the pixel, with
//! keyframes exactly where a test wants them.
//!
//! The picture is 320×192 at 30 frames a second. Its top 32 rows spell the frame's
//! number in ten black or white squares, the first one the highest bit. Below are
//! four areas: red, green, blue and grey, left to right and top to bottom.
//!
//! The sound (`samples/`) is AAC made with ffmpeg: `beeps` is a short 1 kHz beep on
//! every full second, `tone` a steady 440 Hz.

use std::path::{Path, PathBuf};

use super::mkv::testing as mkv;
use super::mp4::testing as mp4;

pub const WIDTH: usize = 320;
pub const HEIGHT: usize = 192;
pub const FPS: usize = 30;
/// Frames in a file: 5 seconds.
pub const FRAMES: usize = 150;
/// A keyframe every second.
pub const GOP: usize = 30;

pub const BEEPS: &[u8] = include_bytes!("samples/beeps.aac");
pub const TONE: &[u8] = include_bytes!("samples/tone.aac");

/// Colours of the four areas as Y, Cb, Cr (BT.601, video range).
pub const AREAS: [[u8; 3]; 4] = [[81, 90, 240], [145, 54, 34], [41, 240, 110], [126, 128, 128]];

/// What goes into a test file beside the picture.
#[derive(Clone, Default)]
pub struct Spec {
    pub sounds: Vec<Sound>,
    pub subtitles: Vec<Lines>,
    /// Stored turn of the picture, clockwise (MP4 only).
    pub rotation: u16,
    /// Leaves the picture out.
    pub sound_only: bool,
}

#[derive(Clone)]
pub struct Sound {
    pub adts: &'static [u8],
    pub language: &'static str,
    pub name: &'static str,
}

#[derive(Clone)]
pub struct Lines {
    pub language: &'static str,
    pub name: &'static str,
    /// Milliseconds and text. Empty text makes a track of pictures instead (MKV only).
    pub cues: Vec<(u32, u32, &'static str)>,
}

/// A picture with two sound tracks and one of subtitles.
pub fn full() -> Spec {
    Spec {
        sounds: vec![
            Sound { adts: BEEPS, language: "eng", name: "Main" },
            Sound { adts: TONE, language: "deu", name: "Kommentar" },
        ],
        subtitles: vec![Lines {
            language: "fra",
            name: "",
            cues: vec![(500, 1500, "un"), (2200, 3400, "deux\ntrois"), (4000, 4500, "quatre")],
        }],
        ..Spec::default()
    }
}

/// A directory for one test, emptied first and removed when dropped.
pub struct Dir(pub PathBuf);

impl Dir {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("reel-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub fn mp4(&self, name: &str, spec: &Spec) -> PathBuf {
        self.write(name, mp4::file(spec))
    }

    pub fn mkv(&self, name: &str, spec: &Spec) -> PathBuf {
        self.write(name, mkv::file(spec))
    }

    pub fn write(&self, name: &str, data: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, data).unwrap();
        path
    }

    /// The names of what is in it.
    pub fn list(&self) -> Vec<String> {
        let mut names: Vec<String> =
            std::fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn read(path: &Path) -> super::Movie {
    super::open(path).unwrap().expect("a container Reel knows")
}

/// The number a picture shows. `luma` gives the brightness (0 to 255) at a pixel of
/// the original 320×192 picture.
pub fn number(luma: impl Fn(usize, usize) -> u8) -> usize {
    (0..10).fold(0, |n, bit| n << 1 | usize::from(luma(bit * 32 + 16, 16) > 128))
}

// ----- sound ---------------------------------------------------------------

/// The packets of an ADTS file, without their headers. The first one is left out: it
/// only warms the decoder up, and without it the sound starts at zero.
pub fn packets(adts: &[u8]) -> Vec<&[u8]> {
    let mut rest = adts;
    let mut out = Vec::new();
    while rest.len() > 7 {
        let size = usize::from(rest[3] & 3) << 11 | usize::from(rest[4]) << 3 | usize::from(rest[5] >> 5);
        out.push(&rest[7..size]);
        rest = &rest[size..];
    }
    out.remove(0);
    out
}

/// AAC settings for the sounds: low complexity, 48 kHz, mono.
pub const AAC_SETTINGS: [u8; 2] = [0x11, 0x88];

// ----- picture -------------------------------------------------------------

#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    left: u32,
}

impl Bits {
    fn put(&mut self, value: u32, bits: u32) {
        for bit in (0..bits).rev() {
            if self.left == 0 {
                self.out.push(0);
                self.left = 8;
            }
            self.left -= 1;
            *self.out.last_mut().unwrap() |= ((value >> bit & 1) as u8) << self.left;
        }
    }

    /// An exponential Golomb code.
    fn ue(&mut self, value: u32) {
        let bits = 32 - (value + 1).leading_zeros();
        self.put(0, bits - 1);
        self.put(value + 1, bits);
    }

    /// Ends a unit: a one, then zeros to the full byte.
    fn close(mut self) -> Vec<u8> {
        self.put(1, 1);
        self.out
    }
}

/// A NAL unit, with the byte that keeps start codes from appearing inside it.
fn nal(kind: u8, payload: Vec<u8>) -> Vec<u8> {
    let mut out = vec![kind];
    let mut zeros = 0;
    for byte in payload {
        if zeros == 2 && byte <= 3 {
            out.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

pub fn sps() -> Vec<u8> {
    let mut b = Bits::default();
    // Baseline, also valid as constrained baseline, level 3.
    b.put(66, 8);
    b.put(0b1100_0000, 8);
    b.put(30, 8);
    b.ue(0);
    b.ue(4); // frame numbers of 8 bits
    b.ue(2); // shown in the order they are stored
    b.ue(1); // one frame to refer to
    b.put(0, 1);
    b.ue(WIDTH as u32 / 16 - 1);
    b.ue(HEIGHT as u32 / 16 - 1);
    b.put(0b11, 2); // whole frames, 8×8 direct
    b.put(0, 1); // no cropping
    b.put(1, 1); // more about the video:
    b.put(0, 4); // nothing on aspect, overscan, signal type, chroma place
    b.put(1, 1); // but its timing: 30 frames a second
    b.put(1, 32);
    b.put(FPS as u32 * 2, 32);
    b.put(1, 1);
    b.put(0, 3); // no buffer models, no picture structure
    b.put(1, 1); // and that no frame waits for another
    b.put(1, 1);
    [0, 0, 16, 16, 0, 1].into_iter().for_each(|v| b.ue(v));
    nal(0x67, b.close())
}

pub fn pps() -> Vec<u8> {
    let mut b = Bits::default();
    b.ue(0);
    b.ue(0);
    b.put(0, 2); // CAVLC, no field order
    b.ue(0);
    b.ue(0);
    b.ue(0);
    b.put(0, 3); // no weighting
    b.ue(0);
    b.ue(0);
    b.ue(0);
    b.put(0b100, 3); // slices say how they deblock
    nal(0x68, b.close())
}

/// The pixels of one 16×16 block: brightness and the two colours.
fn block(frame: usize, x: usize, y: usize) -> [u8; 3] {
    if y < 2 {
        let bit = 9 - x / 2;
        return [if frame >> bit & 1 == 1 { 235 } else { 16 }, 128, 128];
    }
    AREAS[usize::from(y >= 7) * 2 + usize::from(x >= WIDTH / 32)]
}

/// One frame as a length and a NAL unit, the way MP4 and MKV store it.
pub fn frame(n: usize) -> Vec<u8> {
    let key = n % GOP == 0;
    let mut b = Bits::default();
    b.ue(0);
    b.ue(if key { 7 } else { 5 });
    b.ue(0);
    b.put((n % GOP) as u32, 8);
    if key {
        b.ue((n / GOP % 2) as u32);
        b.put(0, 2);
    } else {
        b.put(0, 3);
    }
    b.ue(0);
    b.ue(1); // no deblocking
    let mut skipped = 0;
    for y in 0..HEIGHT / 16 {
        for x in 0..WIDTH / 16 {
            let [luma, cb, cr] = block(n, x, y);
            if key {
                b.ue(25);
            } else if block(n - 1, x, y) == [luma, cb, cr] {
                skipped += 1;
                continue;
            } else {
                b.ue(std::mem::take(&mut skipped));
                b.ue(30);
            }
            b.left = 0;
            b.out.extend(std::iter::repeat_n(luma, 256));
            b.out.extend(std::iter::repeat_n(cb, 64));
            b.out.extend(std::iter::repeat_n(cr, 64));
        }
    }
    if skipped > 0 {
        b.ue(skipped);
    }
    let unit = nal(if key { 0x65 } else { 0x61 }, b.close());
    [&(unit.len() as u32).to_be_bytes()[..], &unit].concat()
}

/// Decoder settings (`avcC`).
pub fn avcc() -> Vec<u8> {
    let (sps, pps) = (sps(), pps());
    let mut out = vec![1, sps[1], sps[2], sps[3], 0xff, 0xe1];
    out.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    out.extend_from_slice(&sps);
    out.push(1);
    out.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    out.extend_from_slice(&pps);
    out
}
