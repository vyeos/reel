//! Media Foundation's source reader, which seeks to the keyframe before a moment
//! and hands out frames as small as they are wanted. It decodes on the processor:
//! the graphics card is left to the video that plays.

use std::path::Path;
use std::time::{Duration, Instant};

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Variant::VT_I8;
use windows::core::{GUID, HSTRING, Result};

use super::super::{Frame, copy_rotated};
use super::View;
use crate::media::order;

/// Media Foundation time unit: 100 ns.
const HNS: f64 = 10_000_000.0;
const ANY_ERROR: u32 = MF_SOURCE_READERF_ERROR.0 as u32;
const THE_END: u32 = MF_SOURCE_READERF_ENDOFSTREAM.0 as u32;

/// COM and Media Foundation on the thread of the reader.
pub struct Session {
    com: bool,
}

impl Session {
    pub fn start() -> Option<Self> {
        unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let session = Self { com };
            // What is started by halves is ended by `drop` alike.
            MFStartup(MF_VERSION, MFSTARTUP_FULL).ok()?;
            Some(session)
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            if self.com {
                CoUninitialize();
            }
        }
    }
}

pub struct Reader {
    reader: IMFSourceReader,
    stream: u32,
    /// The upright picture, the shape of its pixels applied.
    display: (u32, u32),
    /// The size frames come in now.
    size: (u32, u32),
}

impl Reader {
    pub fn open(path: &Path) -> Option<Self> {
        unsafe { Self::try_open(path) }.ok().flatten()
    }

    unsafe fn try_open(path: &Path) -> Result<Option<Self>> {
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1)?;
            // Lets the reader convert to RGB, scale, and turn a sideways picture upright.
            // Not with MF_LOW_LATENCY: frames then show what was decoded after them.
            if let Some(attributes) = &attributes {
                attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            }
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), attributes.as_ref())?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            let is_picture =
                |format: &IMFMediaType| format.GetMajorType().is_ok_and(|major| major == MFMediaType_Video);
            let picture = order::streams_of(&reader, path).into_iter().find(|(_, format)| is_picture(format));
            let Some((stream, native)) = picture else { return Ok(None) };
            reader.SetStreamSelection(stream, true)?;

            let (w, h) = unpack(native.GetUINT64(&MF_MT_FRAME_SIZE)?);
            let shape = native.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO).map(unpack).unwrap_or((1, 1));
            let shape = f64::from(shape.0.max(1)) / f64::from(shape.1.max(1));
            let w = (f64::from(w) * shape).round() as u32;
            let turn = native.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0);
            let display = if turn % 180 == 90 { (h, w) } else { (w, h) };
            if display.0 < 2 || display.1 < 2 {
                return Ok(None);
            }
            Ok(Some(Self { reader, stream, display, size: (0, 0) }))
        }
    }

    pub fn frame(&mut self, at: f64, view: View, enough: &dyn Fn(Duration) -> bool) -> Option<Frame> {
        unsafe { self.try_frame(at, view, enough) }.ok().flatten()
    }

    unsafe fn try_frame(&mut self, at: f64, view: View, enough: &dyn Fn(Duration) -> bool) -> Result<Option<Frame>> {
        unsafe {
            let size = view.size(self.display);
            if size != self.size {
                let wanted = MFCreateMediaType()?;
                wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
                wanted.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                wanted.SetUINT64(&MF_MT_FRAME_SIZE, pack(size))?;
                wanted.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack((1, 1)))?;
                self.reader.SetCurrentMediaType(self.stream, None, &wanted)?;
                self.size = size;
            }

            let at = (at * HNS) as i64;
            let mut position = PROPVARIANT::default();
            (*position.Anonymous.Anonymous).vt = VT_I8;
            (*position.Anonymous.Anonymous).Anonymous.hVal = at;
            // Fails for an MKV without an index: there is no picture of it then.
            self.reader.SetCurrentPosition(&GUID::zeroed(), &position)?;

            let began = Instant::now();
            let mut found: Option<IMFSample> = None;
            loop {
                let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
                self.reader.ReadSample(
                    self.stream,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut time),
                    Some(&mut sample),
                )?;
                // The frame at a moment is the last that starts before it.
                if time > at && sample.is_some() && found.is_some() {
                    break;
                }
                let until = sample.as_ref().and_then(|s| s.GetSampleDuration().ok()).map_or(time, |long| time + long);
                found = sample.or(found);
                if until > at || flags & (ANY_ERROR | THE_END) != 0 || found.is_some() && enough(began.elapsed()) {
                    break;
                }
            }
            found.map(|sample| self.pixels(&sample, view)).transpose().map(Option::flatten)
        }
    }

    /// Copies a frame out, cropped and turned as it is wanted.
    unsafe fn pixels(&self, sample: &IMFSample, view: View) -> Result<Option<Frame>> {
        unsafe {
            let format = self.reader.GetCurrentMediaType(self.stream)?;
            let (w, h) = unpack(format.GetUINT64(&MF_MT_FRAME_SIZE)?);
            // Negative for a picture that is stored from the bottom up.
            let stride = format.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(w as i32 * 4, |stride| stride as i32);
            let pitch = stride.unsigned_abs() as usize;

            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut data, mut len) = (std::ptr::null_mut(), 0u32);
            buffer.Lock(&mut data, None, Some(&mut len))?;
            let frame = (pitch >= w as usize * 4 && pitch * h as usize <= len as usize).then(|| {
                let stored = std::slice::from_raw_parts(data, len as usize);
                let upright: Vec<u8>;
                let src = if stride < 0 {
                    upright = stored[..pitch * h as usize].rchunks_exact(pitch).flatten().copied().collect();
                    &upright
                } else {
                    stored
                };
                let (x, y, w, h) = view.crop.map_or((0, 0, w, h), |c| c.pixels((w, h)));
                let mut frame = copy_rotated(&src[y as usize * pitch + x as usize * 4..], pitch, w, h, view.rotation);
                // RGB32 has nothing to say about the fourth byte.
                frame.data.iter_mut().skip(3).step_by(4).for_each(|alpha| *alpha = 255);
                frame
            });
            buffer.Unlock()?;
            Ok(frame)
        }
    }
}

fn pack((hi, lo): (u32, u32)) -> u64 {
    (u64::from(hi) << 32) | u64::from(lo)
}

fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}
