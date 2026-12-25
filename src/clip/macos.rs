//! macOS clip export: AVFoundation's asset readers hand out decoded frames (NV12)
//! and sound (16-bit PCM), and an asset writer encodes them as H.264 and AAC into
//! an MP4.
//!
//! As on the other systems, cutting decoded media is what makes the range exact:
//! reading starts a little early, the frame on screen at the start becomes time
//! zero, and the sound is cut to the sample.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::{self, NonNull};
use std::sync::atomic::Ordering;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_av_foundation::*;
use objc2_core_audio_types::{
    AudioStreamBasicDescription, kAudioFormatFlagIsPacked, kAudioFormatFlagIsSignedInteger, kAudioFormatLinearPCM,
    kAudioFormatMPEG4AAC,
};
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_media::{
    CMAudioFormatDescription, CMAudioFormatDescriptionCreate, CMAudioFormatDescriptionGetStreamBasicDescription,
    CMAudioSampleBufferCreateReadyWithPacketDescriptions, CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime,
    CMTimeRange, CMVideoFormatDescriptionGetDimensions, kCMBlockBufferAssureMemoryNowFlag, kCMTimePositiveInfinity,
    kCMTimeZero,
};
use objc2_core_video::*;
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSString, NSURL};

use super::{Error, Request, Watch, Written, video_rate};
use crate::crop::Region;
use crate::media::{Info, Kind, Track};

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVFormatIDKey: &'static NSString;
    static AVSampleRateKey: &'static NSString;
    static AVNumberOfChannelsKey: &'static NSString;
    static AVLinearPCMBitDepthKey: &'static NSString;
    static AVLinearPCMIsBigEndianKey: &'static NSString;
    static AVLinearPCMIsFloatKey: &'static NSString;
    static AVLinearPCMIsNonInterleaved: &'static NSString;
    static AVEncoderBitRateKey: &'static NSString;
}

/// Ticks per second of the clip's picture. All common frame rates come out even.
const SCALE: i32 = 90_000;
/// Times closer than this are the same: less than any frame lasts.
const HAIR: f64 = 0.0005;

type Settings = Retained<NSDictionary<NSString, AnyObject>>;

fn settings(entries: &[(&NSString, &AnyObject)]) -> Settings {
    let (keys, values): (Vec<_>, Vec<_>) = entries.iter().copied().unzip();
    NSDictionary::from_slices(&keys, &values)
}

fn number(value: f64) -> Retained<NSNumber> {
    if value.fract() == 0.0 { NSNumber::new_i64(value as i64) } else { NSNumber::new_f64(value) }
}

/// The constants of AVFoundation are only missing on systems older than they are.
fn known<T: ?Sized>(constant: Option<&'static T>) -> Result<&'static T, Error> {
    constant.ok_or_else(|| Error::new("This version of macOS is too old to make clips."))
}

fn failed(what: &str, error: Option<Retained<NSError>>) -> Error {
    match error {
        Some(error) => {
            let reason = error.localizedDescription().to_string();
            Error::Failed(format!("{what} ({}).", reason.trim_end_matches('.')))
        }
        None => Error::Failed(format!("{what}.")),
    }
}

/// Every Mac has the encoders a clip needs.
pub(super) fn missing(_: &Info) -> Option<String> {
    None
}

fn open(path: &Path) -> Result<Retained<AVURLAsset>, Error> {
    let url = file_url(path);
    let yes = NSNumber::new_bool(true);
    // Otherwise times in files without an index are estimates.
    let precise = unsafe { AVURLAssetPreferPreciseDurationAndTimingKey };
    Ok(unsafe { AVURLAsset::URLAssetWithURL_options(&url, Some(&settings(&[(precise, yes.as_ref())]))) })
}

fn file_url(path: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
}

#[allow(deprecated)] // The replacement only answers later, on another thread; this thread has time.
fn tracks(asset: &AVAsset, kind: Kind) -> Result<Vec<Retained<AVAssetTrack>>, Error> {
    let media = match kind {
        Kind::Video => unsafe { AVMediaTypeVideo },
        _ => unsafe { AVMediaTypeAudio },
    };
    let media = known(media)?;
    Ok(unsafe { asset.tracksWithMediaType(media) }.to_vec())
}

pub(super) fn inspect(path: &Path) -> Result<Info, Error> {
    autoreleasepool(|_| {
        let asset = open(path)?;
        let mut found = Vec::new();
        for kind in [Kind::Video, Kind::Audio] {
            let track = Track { kind, name: None, language: None, text: None, channels: 0, hdr: false, turn: 0 };
            found.extend(tracks(&asset, kind)?.iter().map(|_| track.clone()));
        }
        if found.is_empty() {
            return Err(Error::new("This file's format can't be read."));
        }
        let duration = unsafe { asset.duration().seconds() };
        let duration = if duration.is_finite() { duration } else { 0.0 };
        Ok(Info { duration, tracks: found, chapters: false, attachments: false })
    })
}

pub(super) fn export(request: &Request, dest: &Path, rate: Option<f64>, watch: &Watch) -> Result<Written, Error> {
    // The writer refuses to replace a file.
    let _ = std::fs::remove_file(dest);
    autoreleasepool(|_| unsafe { transcode(request, dest, rate, watch) })
}

unsafe fn transcode(request: &Request, dest: &Path, rate: Option<f64>, watch: &Watch) -> Result<Written, Error> {
    let asset = open(&request.source)?;
    let (start, end) = (request.start, request.end);
    let picture = tracks(&asset, Kind::Video)?.into_iter().next();
    let sounds = tracks(&asset, Kind::Audio)?;
    if picture.is_none() && sounds.is_empty() {
        return Err(Error::new("This file has no picture or sound to save."));
    }

    unsafe {
        // Also for sound alone: as an M4A, the writer notes the silence at the start in a
        // way only Apple's players know, instead of in an edit list.
        let writer = AVAssetWriter::assetWriterWithURL_fileType_error(&file_url(dest), known(AVFileTypeMPEG4)?)
            .map_err(|err| failed("The clip couldn't be created", Some(err)))?;
        let mut picture = picture.map(|track| Picture::new(&asset, &track, &writer, request, rate)).transpose()?;
        let mut sounds =
            sounds.iter().map(|t| Sound::new(&asset, t, &writer, start, end)).collect::<Result<Vec<_>, _>>()?;

        if !writer.startWriting() {
            return Err(failed("The clip couldn't be created", writer.error()));
        }
        writer.startSessionAtSourceTime(kCMTimeZero);

        // Each input takes some, then waits for the others to catch up, which is how
        // picture and sound end up side by side in the file.
        let result = loop {
            if watch.cancel.load(Ordering::Relaxed) {
                break Err(Error::Cancelled);
            }
            let step = autoreleasepool(|_| -> Result<(bool, bool), Error> {
                let (mut busy, mut left) = (false, false);
                if let Some(picture) = picture.as_mut().filter(|p| !p.done) {
                    busy |= picture.write(end)?;
                    left |= !picture.done;
                }
                for sound in sounds.iter_mut().filter(|s| !s.done) {
                    busy |= sound.write()?;
                    left |= !sound.done;
                }
                Ok((busy, left))
            });
            let (busy, left) = match step {
                Ok(step) => step,
                // The writer knows better why it stopped taking data.
                Err(err) if writer.status() != AVAssetWriterStatus::Failed => break Err(err),
                Err(_) => break Err(failed("Encoding the clip failed", writer.error())),
            };
            if writer.status() == AVAssetWriterStatus::Failed {
                break Err(failed("Encoding the clip failed", writer.error()));
            }
            if !left {
                break Ok(());
            }
            let at = match (&picture, sounds.first()) {
                (Some(picture), _) => picture.written,
                (None, Some(sound)) => sound.next as f64 / sound.rate,
                _ => 0.0,
            };
            watch.progress.store(((at / (end - start)).clamp(0.0, 0.999) * 1000.0) as u32, Ordering::Relaxed);
            if !busy {
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        if let Err(err) = result {
            writer.cancelWriting();
            return Err(err);
        }

        let length = match &picture {
            Some(picture) => picture.written,
            None => sounds.iter().map(|s| s.next as f64 / s.rate).fold(0.0, f64::max),
        };
        if picture.is_some() {
            writer.endSessionAtSourceTime(CMTime::with_seconds(length, SCALE));
        }
        let (tx, finished) = flume::bounded(1);
        writer.finishWritingWithCompletionHandler(&RcBlock::new(move || {
            let _ = tx.send(());
        }));
        let _ = finished.recv();
        if writer.status() != AVAssetWriterStatus::Completed {
            return Err(failed("Finishing the clip failed", writer.error()));
        }
        let turn = picture.as_ref().map_or(0, |p| p.turn);
        // The writer itself notes the silence its encoder puts first.
        Ok(Written { length, sounds: sounds.len(), turn: (turn + request.rotation) % 360, warmup: 0 })
    }
}

/// Reads one track, decoded, from a moment to another.
unsafe fn read(
    asset: &AVAsset,
    track: &AVAssetTrack,
    settings: &Settings,
    from: f64,
    to: f64,
) -> Result<(Retained<AVAssetReader>, Retained<AVAssetReaderTrackOutput>), Error> {
    unsafe {
        let unreadable = |err| failed("This file can't be read", err);
        let reader = AVAssetReader::assetReaderWithAsset_error(asset).map_err(|err| unreadable(Some(err)))?;
        let output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(track, Some(settings));
        output.setAlwaysCopiesSampleData(false);
        if !reader.canAddOutput(&output) {
            return Err(unreadable(None));
        }
        reader.addOutput(&output);
        let from = CMTime::with_seconds(from.max(0.0), SCALE);
        let to = if to.is_finite() { CMTime::with_seconds(to, SCALE) } else { kCMTimePositiveInfinity };
        reader.setTimeRange(CMTimeRange::from_time_to_time(from, to));
        if !reader.startReading() {
            return Err(unreadable(reader.error()));
        }
        Ok((reader, output))
    }
}

/// How far players turn a track's picture, clockwise.
#[allow(deprecated)]
fn turn_of(track: &AVAssetTrack) -> u16 {
    let t = unsafe { track.preferredTransform() };
    ((t.b.atan2(t.a).to_degrees() / 90.0).round() as i32).rem_euclid(4) as u16 * 90
}

struct Picture {
    reader: Retained<AVAssetReader>,
    output: Retained<AVAssetReaderTrackOutput>,
    input: Retained<AVAssetWriterInput>,
    adaptor: Retained<AVAssetWriterInputPixelBufferAdaptor>,
    /// Part of the stored picture that is kept, when not all of it.
    cut: Option<(u32, u32, u32, u32)>,
    turn: u16,
    start: f64,
    /// The newest frame read. It is only written once the next one shows that it
    /// isn't over before the clip starts.
    held: Option<(f64, CFRetained<CVPixelBuffer>)>,
    frame: f64,
    /// Seconds of the clip that have a picture.
    written: f64,
    any: bool,
    done: bool,
}

impl Picture {
    #[allow(deprecated)]
    unsafe fn new(
        asset: &AVAsset,
        track: &AVAssetTrack,
        writer: &AVAssetWriter,
        request: &Request,
        rate: Option<f64>,
    ) -> Result<Self, Error> {
        unsafe {
            let turn = turn_of(track);
            let natural = track.naturalSize();
            // The stored size; `natural` has the shape of the pixels applied.
            let stored = track.formatDescriptions().firstObject().map(|description| {
                let description = &*(Retained::as_ptr(&description) as *const CMFormatDescription);
                CMVideoFormatDescriptionGetDimensions(description)
            });
            let stored = stored.map_or((natural.width as u32, natural.height as u32), |d| (d.width as u32, d.height as u32));
            // The crop is drawn on the picture as it plays; frames come as stored.
            let region = request.crop.filter(|c| !c.is_full()).map(|c| c.turned(u32::from((360 - turn) % 360)));
            // Encoders only take even sizes.
            let odd = stored.0 % 2 == 1 || stored.1 % 2 == 1;
            let full = Region { left: 0.0, top: 0.0, right: 1.0, bottom: 1.0 };
            let cut = region.or(odd.then_some(full)).map(|r| r.pixels(stored));
            let (w, h) = cut.map_or(stored, |c| (c.2, c.3));
            if w < 2 || h < 2 {
                return Err(Error::new("This file's picture can't be read."));
            }

            let fps = f64::from(track.nominalFrameRate());
            let fps = if fps > 0.0 { fps } else { 30.0 };
            let bits = number(f64::from(video_rate(rate, (w, h), fps)));
            let (frames, seconds) = (number(fps.round()), number(2.0));
            let compression = settings(&[
                (known(AVVideoAverageBitRateKey)?, bits.as_ref()),
                (known(AVVideoExpectedSourceFrameRateKey)?, frames.as_ref()),
                (known(AVVideoMaxKeyFrameIntervalDurationKey)?, seconds.as_ref()),
                (known(AVVideoProfileLevelKey)?, known(AVVideoProfileLevelH264HighAutoLevel)?.as_ref()),
            ]);
            let (width, height) = (number(f64::from(w)), number(f64::from(h)));
            let mut encoding: Vec<(&NSString, &AnyObject)> = vec![
                (known(AVVideoCodecKey)?, known(AVVideoCodecTypeH264)?.as_ref()),
                (known(AVVideoWidthKey)?, width.as_ref()),
                (known(AVVideoHeightKey)?, height.as_ref()),
                (known(AVVideoCompressionPropertiesKey)?, compression.as_ref()),
            ];
            let shape = natural.width * f64::from(stored.1) / (natural.height.max(1.0) * f64::from(stored.0));
            let (across, down) = (number((shape * 1000.0).round()), number(1000.0));
            let shape_settings = settings(&[
                (known(AVVideoPixelAspectRatioHorizontalSpacingKey)?, across.as_ref()),
                (known(AVVideoPixelAspectRatioVerticalSpacingKey)?, down.as_ref()),
            ]);
            if (shape - 1.0).abs() > 0.01 {
                encoding.push((known(AVVideoPixelAspectRatioKey)?, shape_settings.as_ref()));
            }
            let encoding = settings(&encoding);
            let media = known(AVMediaTypeVideo)?;
            if !writer.canApplyOutputSettings_forMediaType(Some(&encoding), media) {
                return Err(Error::new("This Mac has no encoder for this video's size or format."));
            }
            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(media, Some(&encoding));
            input.setExpectsMediaDataInRealTime(false);
            input.setMediaTimeScale(SCALE);
            let adaptor = AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(&input, None);
            if !writer.canAddInput(&input) {
                return Err(Error::new("This Mac has no encoder for this video's size or format."));
            }
            writer.addInput(&input);

            let from = first_needed(track, request.start);
            let (reader, output) = read(asset, track, &frame_settings(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange), from, request.end)?;
            Ok(Self {
                reader,
                output,
                input,
                adaptor,
                cut,
                turn,
                start: request.start,
                held: None,
                frame: 1.0 / fps,
                written: 0.0,
                any: false,
                done: false,
            })
        }
    }

    /// Writes frames for as long as the writer takes them. Returns whether it took any.
    unsafe fn write(&mut self, end: f64) -> Result<bool, Error> {
        let mut busy = false;
        unsafe {
            while !self.done && self.input.isReadyForMoreMediaData() {
                busy = true;
                let next = loop {
                    let Some(sample) = self.output.copyNextSampleBuffer() else {
                        if self.reader.status() == AVAssetReaderStatus::Failed {
                            return Err(failed("The file couldn't be read to the end of the clip", self.reader.error()));
                        }
                        break None;
                    };
                    let at = sample.presentation_time_stamp().seconds();
                    if let Some(image) = sample.image_buffer() {
                        break Some((at, image)).filter(|_| at < end - HAIR);
                    }
                };
                let until = next.as_ref().map(|n| n.0);
                let starts = until.is_some_and(|until| until <= self.start + HAIR);
                if let Some((at, image)) = std::mem::replace(&mut self.held, next).filter(|_| !starts) {
                    self.append(at, &image)?;
                    self.written = until.unwrap_or_else(|| end.min(at + self.frame)) - self.start;
                }
                if until.is_none() {
                    if !self.any {
                        return Err(Error::new("The video has no picture in this part."));
                    }
                    self.done = true;
                    self.input.markAsFinished();
                }
            }
        }
        Ok(busy)
    }

    unsafe fn append(&mut self, at: f64, image: &CVPixelBuffer) -> Result<(), Error> {
        let at = if self.any { (at - self.start).max(0.0) } else { 0.0 };
        self.any = true;
        let cropped = self.cut.map(|cut| unsafe { crop(image, cut) }).transpose()?;
        let image = cropped.as_deref().unwrap_or(image);
        if unsafe { self.adaptor.appendPixelBuffer_withPresentationTime(image, CMTime::with_seconds(at, SCALE)) } {
            Ok(())
        } else {
            Err(Error::new("Encoding the clip failed."))
        }
    }
}

/// Where to start reading so that the frame on screen at `time` is among what comes.
#[allow(deprecated)]
fn first_needed(track: &AVAssetTrack, time: f64) -> f64 {
    let frame = unsafe { track.samplePresentationTimeForTrackTime(CMTime::with_seconds(time, SCALE)).seconds() };
    let early = time - 1.0;
    if frame.is_finite() && frame < early { (frame - HAIR).max(time - 60.0) } else { early }
}

fn frame_settings(format: u32) -> Settings {
    // CFString and NSString are toll-free bridged.
    let key = unsafe { &*(kCVPixelBufferPixelFormatTypeKey as *const CFString as *const NSString) };
    settings(&[(key, NSNumber::new_u32(format).as_ref())])
}

/// Holds a pixel buffer's memory in place while it is read or written.
struct Locked<'a>(&'a CVPixelBuffer, CVPixelBufferLockFlags);

impl<'a> Locked<'a> {
    fn new(buffer: &'a CVPixelBuffer, flags: CVPixelBufferLockFlags) -> Result<Self, Error> {
        match unsafe { CVPixelBufferLockBaseAddress(buffer, flags) } {
            0 => Ok(Self(buffer, flags)),
            _ => Err(Error::new("A frame of the video couldn't be read.")),
        }
    }

    /// First byte of a plane, and bytes from one row to the next.
    fn plane(&self, plane: usize) -> (*mut u8, usize) {
        (CVPixelBufferGetBaseAddressOfPlane(self.0, plane).cast(), CVPixelBufferGetBytesPerRowOfPlane(self.0, plane))
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        unsafe { CVPixelBufferUnlockBaseAddress(self.0, self.1) };
    }
}

/// A copy of part of an NV12 frame: the luma rows, then the half-height rows of
/// interleaved chroma.
unsafe fn crop(image: &CVPixelBuffer, (x, y, w, h): (u32, u32, u32, u32)) -> Result<CFRetained<CVPixelBuffer>, Error> {
    let (x, y, w, h) = (x as usize, y as usize, w as usize, h as usize);
    let trouble = || Error::new("A frame of the video couldn't be cropped.");
    if x + w > CVPixelBufferGetWidth(image) || y + h > CVPixelBufferGetHeight(image) {
        return Err(trouble());
    }
    unsafe {
        let mut out = ptr::null_mut();
        CVPixelBufferCreate(None, w, h, CVPixelBufferGetPixelFormatType(image), None, NonNull::from(&mut out));
        let out = CFRetained::from_raw(NonNull::new(out).ok_or_else(trouble)?);
        {
            let from = Locked::new(image, CVPixelBufferLockFlags::ReadOnly)?;
            let to = Locked::new(&out, CVPixelBufferLockFlags(0))?;
            for (plane, y, h) in [(0, y, h), (1, y / 2, h / 2)] {
                let ((src, src_pitch), (dst, dst_pitch)) = (from.plane(plane), to.plane(plane));
                if src.is_null() || dst.is_null() {
                    return Err(trouble());
                }
                for row in 0..h {
                    ptr::copy_nonoverlapping(src.add((y + row) * src_pitch + x), dst.add(row * dst_pitch), w);
                }
            }
        }
        // The colours mean the same; the visible area doesn't.
        image.propagate_attachments(&out);
        out.remove_attachment(kCVImageBufferCleanApertureKey);
        out.remove_attachment(kCVImageBufferDisplayDimensionsKey);
        Ok(out)
    }
}

struct Sound {
    reader: Retained<AVAssetReader>,
    output: Retained<AVAssetReaderTrackOutput>,
    input: Retained<AVAssetWriterInput>,
    format: CFRetained<CMAudioFormatDescription>,
    rate: f64,
    /// Bytes of one sample of all channels.
    block: usize,
    start: f64,
    /// Samples written, and to write.
    next: i64,
    total: i64,
    done: bool,
}

impl Sound {
    #[allow(deprecated)]
    unsafe fn new(
        asset: &AVAsset,
        track: &AVAssetTrack,
        writer: &AVAssetWriter,
        start: f64,
        end: f64,
    ) -> Result<Self, Error> {
        unsafe {
            let own = track.formatDescriptions().firstObject().and_then(|description| {
                let description = &*(Retained::as_ptr(&description) as *const CMFormatDescription);
                CMAudioFormatDescriptionGetStreamBasicDescription(description).as_ref().copied()
            });
            // AAC takes 44.1 or 48 kHz everywhere, and clips are stereo at most.
            let rate = if own.is_some_and(|o| o.mSampleRate == 44_100.0) { 44_100.0 } else { 48_000.0 };
            let channels: u32 = if own.is_some_and(|o| o.mChannelsPerFrame == 1) { 1 } else { 2 };
            let (rate_number, channels_number) = (number(rate), number(f64::from(channels)));

            let (linear, bits) = (number(f64::from(kAudioFormatLinearPCM)), number(16.0));
            let no = NSNumber::new_bool(false);
            let decoding = settings(&[
                (AVFormatIDKey, linear.as_ref()),
                (AVSampleRateKey, rate_number.as_ref()),
                (AVNumberOfChannelsKey, channels_number.as_ref()),
                (AVLinearPCMBitDepthKey, bits.as_ref()),
                (AVLinearPCMIsFloatKey, no.as_ref()),
                (AVLinearPCMIsBigEndianKey, no.as_ref()),
                (AVLinearPCMIsNonInterleaved, no.as_ref()),
            ]);
            let (reader, output) = read(asset, track, &decoding, start - 0.1, end + 0.1)?;

            let aac = number(f64::from(kAudioFormatMPEG4AAC));
            let bits = number(if channels == 1 { 128_000.0 } else { 192_000.0 });
            let encoding = settings(&[
                (AVFormatIDKey, aac.as_ref()),
                (AVSampleRateKey, rate_number.as_ref()),
                (AVNumberOfChannelsKey, channels_number.as_ref()),
                (AVEncoderBitRateKey, bits.as_ref()),
            ]);
            let media = known(AVMediaTypeAudio)?;
            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(media, Some(&encoding));
            input.setExpectsMediaDataInRealTime(false);
            if !writer.canAddInput(&input) {
                return Err(Error::new("This Mac has no encoder for this file's sound."));
            }
            writer.addInput(&input);

            let block = 2 * channels;
            let mut description = AudioStreamBasicDescription {
                mSampleRate: rate,
                mFormatID: kAudioFormatLinearPCM,
                mFormatFlags: kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked,
                mBytesPerPacket: block,
                mFramesPerPacket: 1,
                mBytesPerFrame: block,
                mChannelsPerFrame: channels,
                mBitsPerChannel: 16,
                mReserved: 0,
            };
            let mut format = ptr::null();
            CMAudioFormatDescriptionCreate(
                None,
                NonNull::from(&mut description),
                0,
                ptr::null(),
                0,
                ptr::null(),
                None,
                NonNull::from(&mut format),
            );
            let format = NonNull::new(format.cast_mut()).ok_or_else(|| Error::new("The sound can't be converted."))?;
            Ok(Self {
                reader,
                output,
                input,
                format: CFRetained::from_raw(format),
                rate,
                block: block as usize,
                start,
                next: 0,
                total: ((end - start) * rate).round() as i64,
                done: false,
            })
        }
    }

    /// Writes sound for as long as the writer takes it. Returns whether it took any.
    unsafe fn write(&mut self) -> Result<bool, Error> {
        let mut busy = false;
        unsafe {
            while !self.done && self.input.isReadyForMoreMediaData() {
                busy = true;
                let Some(sample) = self.output.copyNextSampleBuffer().filter(|_| self.next < self.total) else {
                    if self.reader.status() == AVAssetReaderStatus::Failed {
                        return Err(failed("The file couldn't be read to the end of the clip", self.reader.error()));
                    }
                    if self.next == 0 {
                        // A track with nothing in it is still a track.
                        self.append(vec![0; self.block * self.total.min(self.rate as i64 / 10) as usize])?;
                    }
                    self.done = true;
                    self.input.markAsFinished();
                    break;
                };
                let at = ((sample.presentation_time_stamp().seconds() - self.start) * self.rate).round() as i64;
                let Some(mut data) = bytes(&sample) else { continue };
                data.truncate(data.len() / self.block * self.block);
                let count = (data.len() / self.block) as i64;
                // Rounding makes blocks seem a sample apart; only real gaps are filled.
                let gap = at - self.next;
                let gap = if self.next > 0 && gap.abs() <= 2 { 0 } else { gap };
                if gap < 0 {
                    data.drain(..self.block * (-gap).min(count) as usize);
                } else if gap > 0 {
                    let silence = self.block * gap.min(self.total - self.next) as usize;
                    data.splice(0..0, std::iter::repeat_n(0, silence));
                }
                data.truncate(self.block * (self.total - self.next) as usize);
                if !data.is_empty() {
                    self.append(data)?;
                }
            }
        }
        Ok(busy)
    }

    unsafe fn append(&mut self, data: Vec<u8>) -> Result<(), Error> {
        let trouble = || Error::new("Encoding the sound failed.");
        let count = data.len() / self.block;
        unsafe {
            let mut memory = ptr::null_mut();
            CMBlockBuffer::create_with_memory_block(
                None,
                ptr::null_mut(),
                data.len(),
                None,
                ptr::null(),
                0,
                data.len(),
                kCMBlockBufferAssureMemoryNowFlag,
                NonNull::from(&mut memory),
            );
            let memory = CFRetained::from_raw(NonNull::new(memory).ok_or_else(trouble)?);
            let source = NonNull::new(data.as_ptr() as *mut c_void).ok_or_else(trouble)?;
            CMBlockBuffer::replace_data_bytes(source, &memory, 0, data.len());
            let mut sample = ptr::null_mut();
            CMAudioSampleBufferCreateReadyWithPacketDescriptions(
                None,
                &memory,
                &self.format,
                count as _,
                CMTime::new(self.next, self.rate as i32),
                ptr::null(),
                NonNull::from(&mut sample),
            );
            let sample = CFRetained::from_raw(NonNull::new(sample).ok_or_else(trouble)?);
            if !self.input.appendSampleBuffer(&sample) {
                return Err(trouble());
            }
        }
        self.next += count as i64;
        Ok(())
    }
}

/// The sound in a sample buffer.
unsafe fn bytes(sample: &CMSampleBuffer) -> Option<Vec<u8>> {
    unsafe {
        let data = sample.data_buffer()?;
        let mut out = vec![0u8; data.data_length()];
        let to = NonNull::new(out.as_mut_ptr().cast::<c_void>())?;
        (!out.is_empty() && data.copy_data_bytes(0, out.len(), to) == 0).then_some(out)
    }
}

/// Decodes a whole file for the tests to look at.
#[cfg(test)]
pub(super) fn decode(path: &Path) -> super::tests::Seen {
    use super::tests::Seen;
    let asset = open(path).unwrap();
    let mut seen = Seen::default();
    unsafe {
        if let Some(track) = tracks(&asset, Kind::Video).unwrap().first() {
            seen.turn = turn_of(track);
            let format = frame_settings(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
            let (reader, output) = read(&asset, track, &format, 0.0, f64::INFINITY).unwrap();
            while let Some(sample) = output.copyNextSampleBuffer() {
                let time = sample.presentation_time_stamp().seconds();
                let Some(image) = sample.image_buffer() else { continue };
                seen.pictures.push(picture(time, &image));
            }
            assert_eq!(reader.status(), AVAssetReaderStatus::Completed, "{:?}", reader.error());
        }
        for track in tracks(&asset, Kind::Audio).unwrap() {
            let (linear, rate, one) = (number(f64::from(kAudioFormatLinearPCM)), number(48_000.0), number(1.0));
            let (bits, no) = (number(16.0), NSNumber::new_bool(false));
            let decoding = settings(&[
                (AVFormatIDKey, linear.as_ref()),
                (AVSampleRateKey, rate.as_ref()),
                (AVNumberOfChannelsKey, one.as_ref()),
                (AVLinearPCMBitDepthKey, bits.as_ref()),
                (AVLinearPCMIsFloatKey, no.as_ref()),
                (AVLinearPCMIsBigEndianKey, no.as_ref()),
                (AVLinearPCMIsNonInterleaved, no.as_ref()),
            ]);
            let (reader, output) = read(&asset, &track, &decoding, 0.0, f64::INFINITY).unwrap();
            let mut samples = Vec::new();
            while let Some(sample) = output.copyNextSampleBuffer() {
                let at = (sample.presentation_time_stamp().seconds() * 48_000.0).round().max(0.0) as usize;
                let Some(data) = bytes(&sample) else { continue };
                // Sound that says it starts later is preceded by silence.
                samples.resize(samples.len().max(at), 0);
                samples.extend(data.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]])));
            }
            assert_eq!(reader.status(), AVAssetReaderStatus::Completed, "{:?}", reader.error());
            seen.sounds.push((48_000, samples));
        }
    }
    seen
}

#[cfg(test)]
fn picture(time: f64, image: &CVPixelBuffer) -> super::tests::Picture {
    let (w, h) = (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image));
    let locked = Locked::new(image, CVPixelBufferLockFlags::ReadOnly).unwrap();
    let rows = |plane: usize, h: usize| -> Vec<u8> {
        let (data, pitch) = locked.plane(plane);
        (0..h).flat_map(|y| unsafe { std::slice::from_raw_parts(data.add(y * pitch), w) }.to_vec()).collect()
    };
    let chroma = rows(1, h / 2);
    let (cb, cr) = chroma.chunks_exact(2).map(|c| (c[0], c[1])).unzip();
    super::tests::Picture { time, width: w, height: h, luma: rows(0, h), cb, cr }
}
