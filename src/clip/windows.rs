//! Windows clip export: Media Foundation's Source Reader feeds decoded frames
//! (NV12) and sound (16-bit PCM) to a Sink Writer that encodes H.264 and AAC
//! into an MP4.
//!
//! Cutting decoded media is what makes the range exact: frames before the
//! start are decoded (the reader seeks to the keyframe before it) and dropped,
//! the frame on screen at the start becomes time zero, and the sound is cut to
//! the sample.

use std::path::Path;
use std::sync::atomic::Ordering;

use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::System::Variant::{VT_I8, VT_UI8};
use windows::core::{GUID, HSTRING};

use super::{Error, Request, Watch, Written, video_rate};
use crate::crop::Region;
use crate::media::{self, Info, Kind};

/// Media Foundation time unit: 100 ns.
const HNS: f64 = 10_000_000.0;

/// Samples of silence Windows' AAC encoder puts first, which its MP4 files don't mention.
const AAC_WARMUP: u32 = 1024;

impl From<windows::core::Error> for Error {
    fn from(err: windows::core::Error) -> Self {
        Error::Failed(describe(&err))
    }
}

fn describe(err: &windows::core::Error) -> String {
    match err.code() {
        MF_E_UNSUPPORTED_BYTESTREAM_TYPE => "This file's format can't be read.".into(),
        MF_E_INVALIDMEDIATYPE | MF_E_TOPO_CODEC_NOT_FOUND => {
            "This PC has no encoder for this video's size or format.".into()
        }
        E_ACCESSDENIED => "Reel isn't allowed to write to that folder.".into(),
        code => {
            let message = err.message();
            let message = message.trim().trim_end_matches('.');
            if message.is_empty() {
                format!("Saving the clip failed (error {:#010x}).", code.0)
            } else {
                format!("{message} (error {:#010x}).", code.0)
            }
        }
    }
}

/// Says at what an export failed, for errors that don't explain themselves.
fn during(what: &str, err: windows::core::Error) -> Error {
    match describe(&err) {
        message if message.contains("(error 0x") => Error::Failed(format!("{} While {what}.", message)),
        message => Error::Failed(message),
    }
}

/// Runs `work` with COM and Media Foundation up on this thread.
fn with_media_foundation<T>(work: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let result = match MFStartup(MF_VERSION, MFSTARTUP_FULL) {
            Ok(()) => {
                let result = work();
                let _ = MFShutdown();
                result
            }
            Err(err) => Err(Error::Failed(format!("Media Foundation is unavailable ({err})."))),
        };
        if com {
            CoUninitialize();
        }
        result
    }
}

/// What this PC lacks to make a clip of a file with `info`: the N editions of Windows
/// come without encoders.
pub(super) fn missing(info: &Info) -> Option<String> {
    let has = |category, major, subtype| unsafe {
        let wanted = MFT_REGISTER_TYPE_INFO { guidMajorType: major, guidSubtype: subtype };
        let (mut found, mut count) = (std::ptr::null_mut(), 0);
        let flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_HARDWARE;
        let listed = MFTEnumEx(category, flags, None, Some(&wanted), &mut found, &mut count);
        if !found.is_null() {
            for n in 0..count as usize {
                drop(std::ptr::read(found.add(n)));
            }
            CoTaskMemFree(Some(found as *const _));
        }
        listed.is_ok() && count > 0
    };
    let result = with_media_foundation(|| {
        let video = info.count(Kind::Video) > 0;
        let audio = info.count(Kind::Audio) > 0;
        Ok((!video || has(MFT_CATEGORY_VIDEO_ENCODER, MFMediaType_Video, MFVideoFormat_H264))
            && (!audio || has(MFT_CATEGORY_AUDIO_ENCODER, MFMediaType_Audio, MFAudioFormat_AAC)))
    });
    match result {
        Ok(true) => None,
        _ => Some(
            "This PC has no H.264 and AAC encoders. Install the Media Feature Pack: Settings > System > Optional features."
                .into(),
        ),
    }
}

/// The tracks of a file in a container Reel doesn't read itself.
pub(super) fn inspect(path: &Path) -> Result<Info, Error> {
    with_media_foundation(|| unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)?;
        let mut tracks = Vec::new();
        for index in 0.. {
            let Ok(native) = reader.GetNativeMediaType(index, 0) else { break };
            let kind = match native.GetMajorType()? {
                major if major == MFMediaType_Video => Kind::Video,
                major if major == MFMediaType_Audio => Kind::Audio,
                _ => continue,
            };
            tracks.push(media::Track { kind, name: None, language: None, text: None, channels: 0, hdr: false, turn: 0 });
        }
        let duration = reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION);
        let duration = duration.ok().filter(|v| v.Anonymous.Anonymous.vt == VT_UI8);
        let duration = duration.map_or(0.0, |v| v.Anonymous.Anonymous.Anonymous.uhVal as f64 / HNS);
        Ok(Info { duration, tracks, chapters: false, attachments: false })
    })
}

pub(super) fn export(request: &Request, dest: &Path, rate: Option<f64>, watch: &Watch) -> Result<Written, Error> {
    with_media_foundation(|| unsafe {
        // The software encoder comes first: fed from system memory it beats the
        // hardware ones (which pay for an upload per frame and a slow start), and
        // it behaves the same on every PC. Hardware is the fallback for what it
        // can't take, such as pictures larger than 4K.
        let mut result = transcode(request, dest, rate, false, watch);
        if matches!(result, Err(Error::Failed(_))) && !watch.cancel.load(Ordering::Relaxed) {
            let _ = std::fs::remove_file(dest);
            watch.progress.store(0, Ordering::Relaxed);
            result = transcode(request, dest, rate, true, watch);
        }
        result
    })
}

struct Track {
    /// Stream index in the source.
    source: u32,
    /// Stream index in the writer.
    sink: u32,
    done: bool,
    /// How far into the clip it is written, in 100 ns units.
    until: i64,
    /// Layout of the decoded sound; `None` for the picture.
    pcm: Option<Pcm>,
}

unsafe fn transcode(
    request: &Request,
    dest: &Path,
    rate: Option<f64>,
    hardware: bool,
    watch: &Watch,
) -> Result<Written, Error> {
    let start = (request.start * HNS).round() as i64;
    let end = (request.end * HNS).round() as i64;

    unsafe {
        // Decoding stays in software: without a D3D device to keep frames on the GPU a
        // hardware decoder gains nothing here, and some fail to drain at the end of a file.
        let attributes = attributes()?;
        // Lets the reader convert to NV12, scale and deinterlace.
        attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(request.source.as_os_str()), &attributes)?;

        // The first picture and all the sound; everything else is left out.
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        let (mut video, mut sounds) = (None, Vec::new());
        for index in 0.. {
            let Ok(native) = reader.GetNativeMediaType(index, 0) else { break };
            match native.GetMajorType()? {
                major if major == MFMediaType_Video && video.is_none() => video = Some((index, native)),
                major if major == MFMediaType_Audio => sounds.push((index, native)),
                _ => {}
            }
        }
        media::order::sort_streams(&mut sounds, &media::order::track_ids(&reader), |s| s.0);
        if video.is_none() && sounds.is_empty() {
            return Err(Error::Failed("This file has no picture or sound to save.".into()));
        }

        let attributes = attributes_for_writer(hardware)?;
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(dest.as_os_str()), None, &attributes)?;

        let mut frame_duration = 333_333;
        let mut cut = None;
        let has_video = video.is_some();
        let mut tracks = Vec::new();
        if let Some((index, native)) = video {
            reader.SetStreamSelection(index, true)?;
            let added = add_video(&reader, &writer, index, &native, rate, request.crop)?;
            (frame_duration, cut) = (added.frame_duration, added.cut);
            tracks.push(Track { source: index, sink: added.stream, done: false, until: 0, pcm: None });
        }
        for (index, native) in &sounds {
            reader.SetStreamSelection(*index, true)?;
            let (sink, pcm) = add_audio(&reader, &writer, *index, native)?;
            tracks.push(Track { source: *index, sink, done: false, until: 0, pcm: Some(pcm) });
        }

        if start > 0 {
            // The reader lands on the keyframe before `start`; frames up to it are dropped below.
            let mut position = PROPVARIANT::default();
            (*position.Anonymous.Anonymous).vt = VT_I8;
            (*position.Anonymous.Anonymous).Anonymous.hVal = start;
            // An MKV without an index can't be seeked in. It is then read from its start,
            // which takes longer and gives the same clip.
            let _ = reader.SetCurrentPosition(&GUID::zeroed(), &position);
        }

        writer.BeginWriting().map_err(|err| during("starting to write", err))?;

        let span = (end - start).max(1) as f64;
        loop {
            if tracks.iter().all(|t| t.done) {
                break;
            }
            if watch.cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }

            let (mut index, mut flags, mut time) = (0u32, 0u32, 0i64);
            let mut sample = None;
            reader.ReadSample(
                MF_SOURCE_READER_ANY_STREAM.0 as u32,
                0,
                Some(&mut index),
                Some(&mut flags),
                Some(&mut time),
                Some(&mut sample),
            )
            .map_err(|err| during("reading", err))?;
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                return Err(Error::Failed("The file couldn't be read to the end of the clip.".into()));
            }

            let Some(track) = tracks.iter_mut().find(|t| t.source == index && !t.done) else { continue };
            let is_video = track.pcm.is_none();

            if flags & MF_SOURCE_READERF_STREAMTICK.0 as u32 != 0 && time >= start && time < end {
                writer.SendStreamTick(track.sink, time - start)?;
            }
            if let Some(sample) = sample.filter(|_| time < end) {
                let until = match &track.pcm {
                    Some(pcm) => write_audio(&writer, track.sink, &sample, time, pcm, start, end)
                        .map_err(|err| during("writing sound", err))?,
                    None => {
                        let sample = match &cut {
                            Some(cut) => crop_nv12(&sample, cut)?,
                            None => sample,
                        };
                        write_video(&writer, track.sink, &sample, time, frame_duration, start, end)
                            .map_err(|err| during("writing the picture", err))?
                    }
                };
                track.until = track.until.max(until);
                if is_video || !has_video {
                    let done = (time - start) as f64 / span;
                    watch.progress.store((done.clamp(0.0, 0.999) * 1000.0) as u32, Ordering::Relaxed);
                }
            } else if time >= end {
                track.done = true;
            }
            // A stream that has ended or passed the end of the clip is simply done, and
            // stays selected: the reader's next read could fail if it wasn't.
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                track.done = true;
            }
        }

        for track in tracks.iter().filter(|t| t.until == 0) {
            let Some(pcm) = &track.pcm else {
                return Err(Error::Failed("The video has no picture in this part.".into()));
            };
            // A track with nothing in it is still a track, but the writer wants something.
            let silence = vec![0; (pcm.bytes_per_second / 10 / pcm.block * pcm.block) as usize];
            let sample = copy_into_sample(&silence)?;
            sample.SetSampleTime(0)?;
            sample.SetSampleDuration(HNS as i64 / 10)?;
            writer.WriteSample(track.sink, &sample)?;
        }
        writer.Finalize().map_err(|err| during("finishing", err))?;
        let picture = tracks.iter().find(|t| t.pcm.is_none()).map(|t| t.until);
        let length = picture.or_else(|| tracks.iter().map(|t| t.until).max()).unwrap_or(0);
        // The frames were upright already (see `add_video`), so only Reel's turn is left.
        Ok(Written { length: length as f64 / HNS, sounds: sounds.len(), turn: request.rotation % 360, warmup: AAC_WARMUP })
    }
}

unsafe fn attributes() -> windows::core::Result<IMFAttributes> {
    let mut attributes = None;
    unsafe { MFCreateAttributes(&mut attributes, 4)? };
    Ok(attributes.unwrap())
}

unsafe fn attributes_for_writer(hardware: bool) -> windows::core::Result<IMFAttributes> {
    unsafe {
        let attributes = attributes()?;
        attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, hardware as u32)?;
        // A file-to-file copy has no clock to keep up with: write as fast as it decodes.
        attributes.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        // The scratch name's extension isn't trusted to pick the container.
        attributes.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
        Ok(attributes)
    }
}

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

/// The part of each decoded NV12 frame that is kept, in pixels of the frame as
/// stored. All even, as NV12 needs.
struct Cut {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    /// Size of the decoded frame.
    from: (u32, u32),
    /// Bytes from one row of the decoded frame to the next.
    stride: u32,
}

struct AddedVideo {
    stream: u32,
    /// Length of one frame, in 100 ns units.
    frame_duration: i64,
    cut: Option<Cut>,
}

/// Sets up the picture: decode to NV12 at the stream's size, crop, encode H.264.
unsafe fn add_video(
    reader: &IMFSourceReader,
    writer: &IMFSinkWriter,
    index: u32,
    native: &IMFMediaType,
    rate: Option<f64>,
    crop: Option<Region>,
) -> Result<AddedVideo, Error> {
    unsafe {
        let (w, h) = native.GetUINT64(&MF_MT_FRAME_SIZE).map(unpack).unwrap_or((0, 0));
        // NV12 and H.264 need even sizes.
        let (w, h) = (w & !1, h & !1);
        let (num, den) =
            native.GetUINT64(&MF_MT_FRAME_RATE).map(unpack).ok().filter(|&(n, d)| n > 0 && d > 0).unwrap_or((30, 1));
        let aspect = native
            .GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO)
            .ok()
            .filter(|&v| unpack(v).0 > 0 && unpack(v).1 > 0)
            .unwrap_or(pack(1, 1));
        let progressive = MFVideoInterlace_Progressive.0 as u32;

        // Phone videos are often stored sideways with a rotation flag. The reader's
        // video processor turns their frames upright itself, like a player would, so
        // a sideways file must be asked for at its upright size (or it is squeezed
        // into the stored size, letterboxed); the clip then needs no flag of its own.
        let own = native.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0) % 360;
        let (w, h) = if own % 180 == 90 { (h, w) } else { (w, h) };

        // Ask for the coded size, so a 1080p stream stored as 1088 rows is cropped
        // rather than encoded with its padding. If the reader can't, take what it gives.
        let wanted = MFCreateMediaType()?;
        wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        wanted.SetUINT32(&MF_MT_INTERLACE_MODE, progressive)?;
        if w > 0 && h > 0 {
            wanted.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
        }
        if reader.SetCurrentMediaType(index, None, &wanted).is_err() {
            wanted.DeleteItem(&MF_MT_FRAME_SIZE)?;
            reader.SetCurrentMediaType(index, None, &wanted)?;
        }
        let decoded = reader.GetCurrentMediaType(index)?;
        let (w, h) = unpack(decoded.GetUINT64(&MF_MT_FRAME_SIZE)?);

        // The crop is drawn on the picture as it plays, which is how these frames
        // come out (upright, see above).
        let cut = crop.filter(|c| !c.is_full()).map(|c| {
            let (x, y, cw, ch) = c.pixels((w, h));
            let stride = decoded.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| (s as i32).unsigned_abs()).unwrap_or(w);
            Cut { x, y, w: cw, h: ch, from: (w, h), stride: stride.max(w) }
        });
        let (w, h) = cut.as_ref().map_or((w, h), |c| (c.w, c.h));

        let input = MFCreateMediaType()?;
        decoded.CopyAllItems(&input)?;
        input.SetUINT64(&MF_MT_FRAME_RATE, pack(num, den))?;
        input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, aspect)?;
        input.SetUINT32(&MF_MT_INTERLACE_MODE, progressive)?;
        if cut.is_some() {
            // Cropped frames are tightly packed, at their own size.
            input.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, w)?;
            input.SetUINT32(&MF_MT_SAMPLE_SIZE, w * h * 3 / 2)?;
            for aperture in [&MF_MT_MINIMUM_DISPLAY_APERTURE, &MF_MT_GEOMETRIC_APERTURE, &MF_MT_PAN_SCAN_APERTURE] {
                let _ = input.DeleteItem(aperture);
            }
        }

        let bitrate = video_rate(rate, (w, h), num as f64 / den as f64);

        let output = MFCreateMediaType()?;
        output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        output.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
        output.SetUINT32(&MF_MT_INTERLACE_MODE, progressive)?;
        output.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
        output.SetUINT64(&MF_MT_FRAME_RATE, pack(num, den))?;
        output.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, aspect)?;
        output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
        // The frames are upright (see above): only the turn picked in Reel is left
        // to ask of players, which `media::mp4::finish` does.

        // No B-frames: they push the first frame back by one (the MP4 gets no edit
        // list to undo it), and at this bitrate they save next to nothing.
        let encoding = attributes()?;
        encoding.SetUINT32(&CODECAPI_AVEncMPVDefaultBPictureCount, 0)?;

        let stream = writer.AddStream(&output)?;
        writer.SetInputMediaType(stream, &input, &encoding)?;
        Ok(AddedVideo { stream, frame_duration: (HNS * den as f64 / num as f64).round() as i64, cut })
    }
}

/// A copy of the `cut` part of a decoded NV12 frame: the luma rows, then the
/// half-height rows of interleaved chroma, each `cut.w` bytes wide.
unsafe fn crop_nv12(sample: &IMFSample, cut: &Cut) -> windows::core::Result<IMFSample> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let mut data = std::ptr::null_mut();
        let mut len = 0u32;
        buffer.Lock(&mut data, None, Some(&mut len))?;
        let (stride, height) = (cut.stride as usize, cut.from.1 as usize);
        let result = if stride * (height + height / 2) > len as usize {
            Err(MF_E_INVALIDMEDIATYPE.into())
        } else {
            let src = std::slice::from_raw_parts(data, len as usize);
            let (x, y, w, h) = (cut.x as usize, cut.y as usize, cut.w as usize, cut.h as usize);
            let chroma = stride * height;
            let mut out = Vec::with_capacity(w * h * 3 / 2);
            for row in y..y + h {
                out.extend_from_slice(&src[row * stride + x..row * stride + x + w]);
            }
            for row in y / 2..(y + h) / 2 {
                out.extend_from_slice(&src[chroma + row * stride + x..chroma + row * stride + x + w]);
            }
            copy_into_sample(&out)
        };
        buffer.Unlock()?;
        result
    }
}

/// Layout of the decoded sound.
struct Pcm {
    bytes_per_second: u32,
    block: u32,
}

/// Sets up the sound: decode to 16-bit PCM, encode AAC. The AAC encoder takes
/// 44.1 or 48 kHz in mono, stereo or 5.1, so ask the reader for the nearest of those.
unsafe fn add_audio(
    reader: &IMFSourceReader,
    writer: &IMFSinkWriter,
    index: u32,
    native: &IMFMediaType,
) -> Result<(u32, Pcm), Error> {
    unsafe {
        let channels = native.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(2).max(1);
        let rate = native.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(48_000);
        let encodable = |rate: u32, channels: u32| matches!(rate, 44_100 | 48_000) && matches!(channels, 1 | 2 | 6);

        let preferred = (if rate == 44_100 { 44_100 } else { 48_000 }, if channels == 1 { 1 } else { 2 });
        let chosen = [preferred, (rate, channels)].into_iter().filter(|&(r, c)| encodable(r, c)).find(|&(r, c)| {
            pcm_type(r, c).and_then(|t| reader.SetCurrentMediaType(index, None, &t)).is_ok()
        });
        let Some((rate, channels)) = chosen else {
            return Err(Error::Failed(format!(
                "The sound in this file ({channels} channels at {rate} Hz) can't be converted for the clip."
            )));
        };
        let input = reader.GetCurrentMediaType(index)?;
        let block = input.GetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT).unwrap_or(channels * 2).max(1);
        let bytes_per_second = input.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND).unwrap_or(rate * block);

        let output = MFCreateMediaType()?;
        output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        output.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
        output.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        output.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
        output.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
        // 192 kbps, the highest rate the system's AAC encoder offers.
        output.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)?;

        let stream = writer.AddStream(&output)?;
        writer.SetInputMediaType(stream, &input, None)?;
        Ok((stream, Pcm { bytes_per_second, block }))
    }
}

unsafe fn pcm_type(rate: u32, channels: u32) -> windows::core::Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
        t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, channels * 2)?;
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate * channels * 2)?;
        Ok(t)
    }
}

/// Writes a decoded frame shifted to clip time. The frame on screen at the start
/// of the clip becomes its first frame; frames entirely before it are dropped.
unsafe fn write_video(
    writer: &IMFSinkWriter,
    stream: u32,
    sample: &IMFSample,
    time: i64,
    frame_duration: i64,
    start: i64,
    end: i64,
) -> windows::core::Result<i64> {
    unsafe {
        let duration = sample.GetSampleDuration().ok().filter(|&d| d > 0).unwrap_or(frame_duration);
        // Times drift by a few units over a file (an MKV counts frames of 33.3333 ms), and
        // a sliver of a frame isn't one.
        let sliver = duration / 8;
        if time + duration <= start + sliver || time >= end - sliver {
            return Ok(0);
        }
        let from = time.max(start);
        let until = (time + duration).min(end);
        sample.SetSampleTime(from - start)?;
        sample.SetSampleDuration((until - from).max(1))?;
        writer.WriteSample(stream, sample)?;
        Ok(until - start)
    }
}

/// Writes the part of a block of PCM that falls inside the clip, cut to the sample.
unsafe fn write_audio(
    writer: &IMFSinkWriter,
    stream: u32,
    sample: &IMFSample,
    time: i64,
    pcm: &Pcm,
    start: i64,
    end: i64,
) -> windows::core::Result<i64> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let mut data = std::ptr::null_mut();
        let mut len = 0u32;
        buffer.Lock(&mut data, None, Some(&mut len))?;
        let total = len as usize;
        let bps = pcm.bytes_per_second.max(1) as f64;
        let block = pcm.block as usize;
        let to_bytes = |t: i64| (((t.max(0) as f64 / HNS) * bps) as usize / block * block).min(total);
        let to_time = |bytes: usize| (bytes as f64 / bps * HNS).round() as i64;

        let skip = if time < start { to_bytes(start - time) } else { 0 };
        let keep = if time + to_time(total) > end { to_bytes(end - time) } else { total };
        let result = if keep > skip {
            let part = std::slice::from_raw_parts(data.add(skip), keep - skip);
            copy_into_sample(part).and_then(|out| {
                out.SetSampleTime(time + to_time(skip) - start)?;
                out.SetSampleDuration(to_time(keep - skip))?;
                writer.WriteSample(stream, &out)?;
                Ok(time + to_time(keep) - start)
            })
        } else {
            Ok(0)
        };
        buffer.Unlock()?;
        result
    }
}

unsafe fn copy_into_sample(bytes: &[u8]) -> windows::core::Result<IMFSample> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
        let mut data = std::ptr::null_mut();
        buffer.Lock(&mut data, None, None)?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(bytes.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        Ok(sample)
    }
}

/// Decodes a whole file for the tests to look at.
#[cfg(test)]
pub(super) fn decode(path: &Path) -> super::tests::Seen {
    use super::tests::{Picture, Seen};
    let decoded = with_media_foundation(|| unsafe {
        let info = media::sample::read(path).info().clone();
        // Without video processing, frames come the way they are stored.
        let mut seen = Seen { turn: info.of(Kind::Video).next().map_or(0, |t| t.turn), ..Seen::default() };
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)?;
        let ids = media::order::track_ids(&reader);
        println!("DIAG ids {ids:?}");
        let mut streams = Vec::new();
        for index in 0.. {
            let Ok(native) = reader.GetNativeMediaType(index, 0) else { break };
            streams.push((index, native));
        }
        media::order::sort_streams(&mut streams, &ids, |s| s.0);
        for (index, native) in streams {
            let major = native.GetMajorType()?;
            if major != MFMediaType_Video && major != MFMediaType_Audio {
                continue;
            }
            // One track at a time, each with a reader that has read nothing yet.
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(index, true)?;
            let picture = major == MFMediaType_Video;
            let (mut size, mut stride, mut rows, mut block) = ((0, 0), 0, 0, 2);
            if picture {
                let wanted = MFCreateMediaType()?;
                wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
                reader.SetCurrentMediaType(index, None, &wanted)?;
            } else {
                let channels = native.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?;
                block = 2 * channels as usize;
                reader.SetCurrentMediaType(index, None, &pcm_type(48_000, channels)?)?;
                seen.sounds.push((48_000, Vec::new()));
            }
            loop {
                let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
                reader.ReadSample(index, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
                if picture {
                    // The decoder may correct the size once it has seen the stream.
                    let now = reader.GetCurrentMediaType(index)?;
                    let full = unpack(now.GetUINT64(&MF_MT_FRAME_SIZE)?);
                    size = info_size(&now).unwrap_or(full);
                    stride = now.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(full.0, |s| (s as i32).unsigned_abs()) as usize;
                    rows = full.1 as usize;
                }
                if let Some(sample) = sample {
                    let buffer = sample.ConvertToContiguousBuffer()?;
                    let (mut data, mut len) = (std::ptr::null_mut(), 0u32);
                    buffer.Lock(&mut data, None, Some(&mut len))?;
                    let data = std::slice::from_raw_parts(data, len as usize);
                    if picture {
                        let (w, h) = (size.0 as usize, size.1 as usize);
                        let plane = |from: usize, h: usize| -> Vec<u8> {
                            (0..h).flat_map(|y| data[from + y * stride..][..w].to_vec()).collect()
                        };
                        let (cb, cr) = plane(stride * rows, h / 2).chunks_exact(2).map(|c| (c[0], c[1])).unzip();
                        seen.pictures.push(Picture { time: time as f64 / HNS, width: w, height: h, luma: plane(0, h), cb, cr });
                    } else {
                        let out = &mut seen.sounds.last_mut().unwrap().1;
                        // Sound that says it starts later is preceded by silence, and what
                        // is due before the start isn't played.
                        let at = (time as f64 / HNS * 48_000.0).round() as i64;
                        if out.is_empty() {
                            println!("DIAG first at {at}, {} long", data.len() / block);
                            out.resize(at.max(0) as usize, 0);
                        }
                        let early = if out.is_empty() { at.min(0).unsigned_abs() as usize } else { 0 };
                        out.extend(data.chunks_exact(block).skip(early).map(|s| i16::from_le_bytes([s[0], s[1]])));
                    }
                    buffer.Unlock()?;
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
            }
        }
        Ok(seen)
    });
    decoded.unwrap_or_else(|err| panic!("{} doesn't decode: {err:?}", path.display()))
}

/// The visible part of a decoded frame, where that is smaller than what is stored.
#[cfg(test)]
unsafe fn info_size(format: &IMFMediaType) -> Option<(u32, u32)> {
    let mut area = MFVideoArea::default();
    let bytes = unsafe { std::slice::from_raw_parts_mut((&raw mut area).cast::<u8>(), size_of::<MFVideoArea>()) };
    unsafe { format.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None).ok()? };
    Some((area.Area.cx as u32, area.Area.cy as u32))
}

#[cfg(test)]
pub(super) fn diag(path: &Path) {
    let done = with_media_foundation(|| unsafe {
        for alone in [true, false] {
            for index in 0..5 {
                let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)?;
                let Ok(native) = reader.GetNativeMediaType(index, 0) else { break };
                let selected = reader.GetStreamSelection(index).map(|b| b.as_bool());
                let language = reader.GetPresentationAttribute(index, &MF_SD_LANGUAGE).map(|v| v.to_string());
                if alone {
                    reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
                } else {
                    reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, true)?;
                }
                reader.SetStreamSelection(index, true)?;
                let mut sizes = Vec::new();
                for _ in 0..12 {
                    let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
                    reader.ReadSample(index, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
                    sizes.push((time / 10_000, sample.and_then(|s: IMFSample| s.GetTotalLength().ok())));
                }
                println!(
                    "DIAG {:?} alone {alone} stream {index} {selected:?} {language:?} video {} {sizes:?}",
                    path.file_name(),
                    native.GetMajorType()? == MFMediaType_Video
                );
            }
        }
        Ok(())
    });
    if let Err(err) = done {
        println!("DIAG failed {err:?}");
    }
}
