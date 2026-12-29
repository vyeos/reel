//! Writes the procedural dusk clip the README screenshots were taken with
//! (Windows only, through Media Foundation; no external tools needed).
//!
//! cargo run --release --example make_demo_video -- dusk.mp4 [seconds]

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::HSTRING;

const W: u32 = 1920;
const H: u32 = 1080;
const FPS: u32 = 24;
/// Unless a second argument says otherwise.
const SECONDS: u32 = 30;

fn main() -> windows::core::Result<()> {
    let out = std::env::args().nth(1).unwrap_or_else(|| "dusk.mp4".into());
    let out = std::path::absolute(&out).unwrap();
    let seconds = std::env::args().nth(2).map_or(SECONDS, |s| s.parse().expect("seconds as a whole number"));
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(out.as_os_str()), None, None)?;

        let output = MFCreateMediaType()?;
        output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        output.SetUINT32(&MF_MT_AVG_BITRATE, 12_000_000)?;
        output.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        output.SetUINT64(&MF_MT_FRAME_SIZE, ((W as u64) << 32) | H as u64)?;
        output.SetUINT64(&MF_MT_FRAME_RATE, ((FPS as u64) << 32) | 1)?;
        output.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
        let stream = writer.AddStream(&output)?;

        let input = MFCreateMediaType()?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        input.SetUINT32(&MF_MT_DEFAULT_STRIDE, W * 4)?;
        input.SetUINT64(&MF_MT_FRAME_SIZE, ((W as u64) << 32) | H as u64)?;
        input.SetUINT64(&MF_MT_FRAME_RATE, ((FPS as u64) << 32) | 1)?;
        input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
        writer.SetInputMediaType(stream, &input, None)?;
        writer.BeginWriting()?;

        let frames = FPS * seconds;
        let duration = 10_000_000i64 / FPS as i64;
        let len = W * H * 4;
        for i in 0..frames {
            let buffer = MFCreateMemoryBuffer(len)?;
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            let px = std::slice::from_raw_parts_mut(ptr as *mut u32, (W * H) as usize);
            draw(px, i as f32 / frames as f32);
            buffer.Unlock()?;
            buffer.SetCurrentLength(len)?;

            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(i as i64 * duration)?;
            sample.SetSampleDuration(duration)?;
            writer.WriteSample(stream, &sample)?;
        }
        writer.Finalize()?;
        MFShutdown()?;
    }
    println!("wrote {}", out.display());
    Ok(())
}

type Rgb = [f32; 3];

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn hex(c: u32) -> Rgb {
    [((c >> 16) & 255) as f32, ((c >> 8) & 255) as f32, (c & 255) as f32]
}

fn hash(x: u32, y: u32) -> u32 {
    let mut h = x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^ (h >> 16)
}

/// Height (0 = top, 1 = bottom) of a mountain ridge at `x`.
fn ridge(x: f32, base: f32, amp: f32, freq: f32, seed: f32, drift: f32) -> f32 {
    let u = x * freq + drift;
    let shape = (u + seed).sin() * 0.55 + (u * 2.3 + seed * 1.7).sin() * 0.3 + (u * 5.1 + seed * 0.4).sin() * 0.15;
    base - amp * shape
}

/// A slow dusk over three layers of hills, drifting at different speeds.
fn draw(px: &mut [u32], t: f32) {
    let (w, h) = (W as f32, H as f32);
    let horizon = 0.64;
    let sun = (0.63, horizon - 0.10 + t * 0.07, 0.055);

    let zenith = hex(0x121829);
    let mid = hex(0x3a2846);
    let glow = hex(0xe07a3c);
    let haze = hex(0xf2b071);
    let sun_core = hex(0xffe2b8);
    let layers = [
        (0.66, 0.07, 3.0, 0.4, 0.03, hex(0x5a3a52)),
        (0.74, 0.09, 4.4, 2.1, 0.07, hex(0x33233a)),
        (0.86, 0.10, 6.0, 4.2, 0.14, hex(0x17131d)),
    ];

    let ridges: Vec<[f32; 3]> = (0..W)
        .map(|x| layers.map(|(base, amp, freq, seed, speed, _)| ridge(x as f32 / w, base, amp, freq, seed, t * speed * 6.0)))
        .collect();
    let row = |y: u32, line: &mut [u32]| {
        let gy = y as f32 / h;
        for (x, (pixel, ridges)) in line.iter_mut().zip(&ridges).enumerate() {
            let x = x as u32;
            let gx = x as f32 / w;

            // Sky: deep blue at the top, violet, then a warm band at the horizon.
            let mut c = if gy < 0.35 {
                mix(zenith, mid, gy / 0.35)
            } else {
                mix(mid, glow, ((gy - 0.35) / (horizon - 0.35)).powf(1.6))
            };
            c = mix(c, haze, ((gy - horizon + 0.06) / 0.08).max(0.0));

            // Stars, fading out towards the glow.
            if gy < 0.4 && hash(x, y) % 1400 == 0 {
                let twinkle = 0.6 + 0.4 * ((t * 40.0 + (hash(y, x) % 100) as f32).sin() * 0.5 + 0.5);
                c = mix(c, [255.0, 244.0, 230.0], (1.0 - gy / 0.4) * twinkle);
            }

            // Sun and its halo.
            let (dx, dy) = ((gx - sun.0) * w / h, gy - sun.1);
            let d = (dx * dx + dy * dy).sqrt();
            if d < sun.2 {
                c = mix(c, sun_core, 1.0);
            } else {
                c = mix(c, haze, (0.5 * (-(d - sun.2) * 9.0).exp()).min(0.5));
            }

            // Hills, near over far; distant ones take on the haze.
            for (i, &(_, _, _, _, _, color)) in layers.iter().enumerate() {
                if gy >= ridges[i] {
                    let depth = ((gy - ridges[i]) * 6.0).min(1.0);
                    let rim = mix(color, glow, 0.25 * (1.0 - depth) * (1.0 - i as f32 / 3.0));
                    c = mix(rim, color, depth);
                }
            }

            // Vignette.
            let vx = gx - 0.5;
            let vy = gy - 0.5;
            let v = 1.0 - (vx * vx + vy * vy) * 0.55;
            let out = |ch: f32| (ch * v).clamp(0.0, 255.0) as u32;
            *pixel = (out(c[0]) << 16) | (out(c[1]) << 8) | out(c[2]);
        }
    };
    // A few rows at a time on every other core: the encoder has the rest.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2));
    let rows = H.div_ceil(threads as u32);
    std::thread::scope(|scope| {
        for (part, lines) in px.chunks_mut((rows * W) as usize).enumerate() {
            let row = &row;
            scope.spawn(move || {
                for (i, line) in lines.chunks_mut(W as usize).enumerate() {
                    row(part as u32 * rows + i as u32, line);
                }
            });
        }
    });
}
