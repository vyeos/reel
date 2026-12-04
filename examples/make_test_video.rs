//! Writes a synthetic H.264 test clip with Media Foundation (no external tools needed).
//!
//! cargo run --release --example make_test_video -- out.mp4
//!
//! The picture has an orange marker in the top-left corner (to check rotation), a
//! sweeping bar (to check smoothness) and a progress strip along the bottom. The
//! sound is a quiet 440 Hz tone with a loud 10 ms click on every whole second
//! (to check that cuts keep sound and picture in step).

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::core::HSTRING;

const W: u32 = 1280;
const H: u32 = 720;
const FPS: u32 = 30;
const SECONDS: u32 = 20;
const RATE: u32 = 48_000;
const CHANNELS: u32 = 2;

fn main() -> windows::core::Result<()> {
    let out = std::env::args().nth(1).unwrap_or_else(|| "test.mp4".into());
    let out = std::path::absolute(&out).unwrap();
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;

        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(out.as_os_str()), None, None)?;

        let output = MFCreateMediaType()?;
        output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        output.SetUINT32(&MF_MT_AVG_BITRATE, 6_000_000)?;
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

        let aac = MFCreateMediaType()?;
        aac.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        aac.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
        aac.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        aac.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
        aac.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS)?;
        aac.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)?;
        let audio = writer.AddStream(&aac)?;
        let pcm = MFCreateMediaType()?;
        pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        pcm.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
        pcm.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS)?;
        pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, CHANNELS * 2)?;
        pcm.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * CHANNELS * 2)?;
        writer.SetInputMediaType(audio, &pcm, None)?;
        writer.BeginWriting()?;

        let frames = FPS * SECONDS;
        let duration = 10_000_000i64 / FPS as i64;
        let len = W * H * 4;
        for i in 0..frames {
            let buffer = MFCreateMemoryBuffer(len)?;
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            let px = std::slice::from_raw_parts_mut(ptr as *mut u32, (W * H) as usize);
            draw(px, i, frames);
            buffer.Unlock()?;
            buffer.SetCurrentLength(len)?;

            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(i as i64 * duration)?;
            sample.SetSampleDuration(duration)?;
            writer.WriteSample(stream, &sample)?;

            // One video frame's worth of sound.
            let per_frame = RATE / FPS;
            let bytes = per_frame * CHANNELS * 2;
            let buffer = MFCreateMemoryBuffer(bytes)?;
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            let out = std::slice::from_raw_parts_mut(ptr as *mut i16, (per_frame * CHANNELS) as usize);
            for (n, frame) in out.chunks_exact_mut(CHANNELS as usize).enumerate() {
                let s = i * per_frame + n as u32;
                let t = s as f32 / RATE as f32;
                let click = s % RATE < RATE / 100;
                let v = if click { 0.8 * (t * 2000.0 * std::f32::consts::TAU).sin().signum() } else { 0.05 * (t * 440.0 * std::f32::consts::TAU).sin() };
                frame.fill((v * i16::MAX as f32) as i16);
            }
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(i as i64 * duration)?;
            sample.SetSampleDuration(duration)?;
            writer.WriteSample(audio, &sample)?;
        }
        writer.Finalize()?;
        MFShutdown()?;
    }
    println!("wrote {}", out.display());
    Ok(())
}

fn draw(px: &mut [u32], frame: u32, frames: u32) {
    let t = frame as f32 / frames as f32;
    let bar_x = ((frame * 12) % W) as usize;
    for y in 0..H as usize {
        for x in 0..W as usize {
            let gx = x as f32 / W as f32;
            let gy = y as f32 / H as f32;
            // Cool charcoal gradient background.
            let mut r = (24.0 + 30.0 * gy) as u32;
            let mut g = (28.0 + 34.0 * gx) as u32;
            let mut b = (36.0 + 50.0 * (1.0 - gy)) as u32;
            // Grid every 80px.
            if x % 80 == 0 || y % 80 == 0 {
                r += 22;
                g += 22;
                b += 22;
            }
            // Orientation marker: top-left orange block.
            if x < 160 && y < 90 {
                (r, g, b) = (232, 133, 61);
            }
            // Sweeping bar.
            if x >= bar_x && x < bar_x + 24 {
                (r, g, b) = (220, 224, 229);
            }
            // Progress strip.
            if y > H as usize - 14 && gx < t {
                (r, g, b) = (232, 133, 61);
            }
            px[y * W as usize + x] = (r.min(255) << 16) | (g.min(255) << 8) | b.min(255);
        }
    }
}
