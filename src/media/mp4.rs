//! MP4, MOV and M4A files: what is in them, and cutting them without encoding.
//!
//! These files are a tree of boxes. The `moov` box holds every track's tables
//! (when each frame is shown and where its bytes are); the bytes themselves sit
//! in `mdat`. A cut copies the bytes of the frames that are kept and writes new
//! tables for them. Everything else a track says about itself is carried over
//! untouched: codec settings, colours, rotation, language, name.
//!
//! A clip starts on a keyframe of the picture. The other tracks are cut at the
//! packet around that moment, and an edit list says where in the first packet the
//! clip begins, so sound stays in step to the sample.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::bytes::{Bytes, damaged};
use super::text::{self, Cue};
use super::{Error, Info, Kind, Track, Watch};

type Name = [u8; 4];

/// Tables larger than this are a damaged file, not a long one.
const MAX_MOOV: u64 = 1 << 30;

// ----- boxes ---------------------------------------------------------------

/// Goes over the boxes in `data`.
fn boxes(data: &[u8]) -> impl Iterator<Item = (Name, &[u8])> {
    let mut rest = data;
    std::iter::from_fn(move || {
        let head = rest.get(..8)?;
        let size = u32::from_be_bytes(head[..4].try_into().unwrap()) as u64;
        let name: Name = head[4..8].try_into().unwrap();
        let (skip, size) = match size {
            0 => (8, rest.len() as u64),
            1 => (16, u64::from_be_bytes(rest.get(8..16)?.try_into().unwrap())),
            size => (8, size),
        };
        let body = rest.get(skip..usize::try_from(size).ok()?)?;
        rest = &rest[size as usize..];
        Some((name, body))
    })
}

fn child<'a>(data: &'a [u8], name: &Name) -> Option<&'a [u8]> {
    boxes(data).find(|(n, _)| n == name).map(|(_, body)| body)
}

/// Follows a path of boxes down from `data`.
fn descend<'a>(data: &'a [u8], path: &[&Name]) -> Option<&'a [u8]> {
    path.iter().try_fold(data, |data, name| child(data, name))
}

/// Writes a box around `body`.
fn put(out: &mut Vec<u8>, name: &Name, body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32 + 8).to_be_bytes());
    out.extend_from_slice(name);
    out.extend_from_slice(body);
}

fn boxed(name: &Name, parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    put(&mut out, name, &parts.concat());
    out
}

/// Version and flags come first in most boxes.
fn full(data: &[u8]) -> io::Result<(u8, u32, Bytes<'_>)> {
    let mut data = Bytes(data);
    let version = data.u8()?;
    let flags = data.uint(3)? as u32;
    Ok((version, flags, data))
}

// ----- reading -------------------------------------------------------------

/// One packet, or a run of same-sized ones that lie together (raw PCM has one
/// "sample" per moment of sound, so those are kept as runs).
#[derive(Clone, Copy, Debug)]
struct Sample {
    /// Where its bytes are in the file.
    offset: u64,
    /// Bytes in all.
    size: u32,
    count: u32,
    /// When it is decoded, in the track's units.
    dts: i64,
    /// How much later it is shown.
    cts: i32,
    /// Length of each of the `count`.
    duration: u32,
    key: bool,
    /// Which sample description it uses, from 1.
    description: u32,
}

impl Sample {
    fn shown(&self) -> i64 {
        self.dts + i64::from(self.cts)
    }

    fn length(&self) -> i64 {
        i64::from(self.duration) * i64::from(self.count)
    }
}

/// How track time maps to movie time: shown time = media time - `media` + `empty`.
#[derive(Clone, Copy, Debug, Default)]
struct Edit {
    /// Media time the track starts at, in the track's units.
    media: i64,
    /// Seconds of nothing before it.
    empty: f64,
    /// Seconds shown, when the edit says.
    length: Option<f64>,
}

struct Trak {
    /// The body of the `trak` box as it is in the file.
    raw: Vec<u8>,
    id: u32,
    timescale: u32,
    handler: Name,
    /// Name of the first sample description: the codec.
    codec: Name,
    /// `None` when its edits are more than a start and an end.
    edit: Option<Edit>,
}

impl Trak {
    fn seconds(&self, media: i64) -> f64 {
        let edit = self.edit.unwrap_or_default();
        (media - edit.media) as f64 / f64::from(self.timescale) + edit.empty
    }

    /// Media time of a moment of the movie.
    fn media_time(&self, seconds: f64) -> i64 {
        let edit = self.edit.unwrap_or_default();
        ((seconds - edit.empty) * f64::from(self.timescale)).round() as i64 + edit.media
    }

    fn is_video(&self) -> bool {
        kind_of(&self.handler, &self.codec) == Kind::Video
    }

    fn stbl(&self) -> io::Result<&[u8]> {
        descend(&self.raw, &[b"mdia", b"minf", b"stbl"]).ok_or_else(damaged)
    }
}

pub struct Movie {
    path: PathBuf,
    size: u64,
    /// The file's first box, copied to clips.
    ftyp: Option<Vec<u8>>,
    moov: Vec<u8>,
    moov_at: (u64, u64),
    /// Where fragments (`moof`) start, for files written in pieces.
    fragments: Vec<u64>,
    timescale: u32,
    traks: Vec<Trak>,
    pub info: Info,
}

impl Movie {
    pub fn open(path: &Path) -> io::Result<Option<Self>> {
        let mut file = File::open(path)?;
        let size = file.metadata()?.len();
        let (mut at, mut ftyp, mut moov, mut fragments) = (0, None, None, Vec::new());
        while at + 8 <= size {
            file.seek(SeekFrom::Start(at))?;
            let mut head = [0u8; 16];
            file.read_exact(&mut head[..8])?;
            let mut skip = 8;
            let name: Name = head[4..8].try_into().unwrap();
            if at == 0 && ![b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"pnot", b"styp"].contains(&&name) {
                return Ok(None);
            }
            let length = match u32::from_be_bytes(head[..4].try_into().unwrap()) {
                0 => size - at,
                1 => {
                    file.read_exact(&mut head[8..])?;
                    skip = 16;
                    u64::from_be_bytes(head[8..].try_into().unwrap())
                }
                length => u64::from(length),
            };
            if length < skip {
                break;
            }
            match &name {
                b"ftyp" | b"moov" => {
                    if length > MAX_MOOV || at + length > size {
                        return Err(damaged());
                    }
                    let mut body = vec![0; (length - skip) as usize];
                    file.read_exact(&mut body)?;
                    if &name == b"ftyp" { ftyp = Some(body) } else { moov = Some((body, (at, length))) }
                }
                b"moof" => fragments.push(at),
                _ => {}
            }
            at += length;
        }
        let Some((moov, moov_at)) = moov else {
            // Without tables nobody can play it; the system says so better.
            return Ok(None);
        };

        let mvhd = child(&moov, b"mvhd").ok_or_else(damaged)?;
        let (timescale, duration) = scale_and_duration(mvhd)?;
        let mut traks = Vec::new();
        for (name, body) in boxes(&moov) {
            if &name == b"trak" {
                // A track without the usual tables can't be anything to play.
                traks.extend(read_trak(body, timescale).ok());
            }
        }
        let mut movie = Self {
            path: path.to_path_buf(),
            size,
            ftyp,
            moov,
            moov_at,
            fragments,
            timescale,
            traks,
            info: Info::default(),
        };
        movie.info = movie.describe(duration)?;
        Ok(Some(movie))
    }

    fn describe(&self, duration: u64) -> io::Result<Info> {
        let mut seconds = duration as f64 / f64::from(self.timescale);
        if !self.fragments.is_empty() {
            for trak in self.traks.iter().filter(|t| matches!(t.kind(), Kind::Video | Kind::Audio)) {
                let samples = self.samples(trak)?;
                let end = samples.iter().map(|s| s.shown() + s.length()).max().unwrap_or(0);
                seconds = seconds.max(trak.seconds(end));
            }
        }
        let chapters = self.chapter_tracks();
        Ok(Info {
            duration: seconds,
            tracks: self.traks.iter().filter(|t| !chapters.contains(&t.id)).map(Trak::describe).collect(),
            chapters: !chapters.is_empty() || descend(&self.moov, &[b"udta", b"chpl"]).is_some(),
            attachments: false,
        })
    }

    /// Text tracks that hold chapter names: the ones others point to as theirs.
    fn chapter_tracks(&self) -> Vec<u32> {
        let links = self.traks.iter().filter_map(|t| descend(&t.raw, &[b"tref", b"chap"]));
        links.flat_map(|ids| ids.chunks_exact(4).map(|id| u32::from_be_bytes(id.try_into().unwrap()))).collect()
    }

    /// The samples of a track in the order they are decoded.
    fn samples(&self, trak: &Trak) -> io::Result<Vec<Sample>> {
        let mut samples = read_samples(trak)?;
        if !self.fragments.is_empty() {
            self.read_fragments(trak, &mut samples)?;
        }
        if samples.iter().any(|s| s.offset + u64::from(s.size) > self.size) {
            return Err(damaged());
        }
        Ok(samples)
    }

    /// Adds what the `moof` boxes say about a track.
    fn read_fragments(&self, trak: &Trak, samples: &mut Vec<Sample>) -> io::Result<()> {
        let mut file = File::open(&self.path)?;
        let mut trex = (1, 0, 0, 0u32);
        for (name, body) in child(&self.moov, b"mvex").into_iter().flat_map(boxes) {
            if &name == b"trex" {
                let (_, _, mut b) = full(body)?;
                if b.u32()? == trak.id {
                    trex = (b.u32()?, b.u32()?, b.u32()?, b.u32()?);
                }
            }
        }
        let mut dts = samples.last().map_or(0, |s| s.dts + s.length());
        for &at in &self.fragments {
            file.seek(SeekFrom::Start(at))?;
            let mut head = [0; 8];
            file.read_exact(&mut head)?;
            let size = u64::from(u32::from_be_bytes(head[..4].try_into().unwrap()));
            if !(8..MAX_MOOV).contains(&size) {
                return Err(damaged());
            }
            let mut moof = vec![0; size as usize - 8];
            file.read_exact(&mut moof)?;
            for (_, traf) in boxes(&moof).filter(|(name, _)| name == b"traf") {
                let (_, flags, mut b) = full(child(traf, b"tfhd").ok_or_else(damaged)?)?;
                if b.u32()? != trak.id {
                    continue;
                }
                let mut base = at;
                let (mut description, mut length, mut bytes, mut defaults) = trex;
                if flags & 0x01 != 0 {
                    base = b.u64()?;
                }
                for (bit, field) in [(0x02, &mut description), (0x08, &mut length), (0x10, &mut bytes), (0x20, &mut defaults)] {
                    if flags & bit != 0 {
                        *field = b.u32()?;
                    }
                }
                if let Some(tfdt) = child(traf, b"tfdt") {
                    let (version, _, mut b) = full(tfdt)?;
                    dts = b.uint(if version == 1 { 8 } else { 4 })? as i64;
                }
                let mut offset = base;
                for (_, trun) in boxes(traf).filter(|(name, _)| name == b"trun") {
                    let (_, flags, mut b) = full(trun)?;
                    let count = b.u32()?;
                    if flags & 0x01 != 0 {
                        offset = base.checked_add_signed(i64::from(b.u32()? as i32)).ok_or_else(damaged)?;
                    }
                    let first = if flags & 0x04 != 0 { Some(b.u32()?) } else { None };
                    for n in 0..count {
                        let mut field = |bit, default| if flags & bit != 0 { b.u32() } else { Ok(default) };
                        let duration = field(0x100, length)?;
                        let size = field(0x200, bytes)?;
                        let own = field(0x400, defaults)?;
                        let cts = field(0x800, 0)? as i32;
                        let own = if n == 0 { first.unwrap_or(own) } else { own };
                        let key = own & 0x1_0000 == 0;
                        samples.push(Sample { offset, size, count: 1, dts, cts, duration, key, description });
                        offset += u64::from(size);
                        dts += i64::from(duration);
                    }
                }
            }
        }
        Ok(())
    }
}

fn scale_and_duration(header: &[u8]) -> io::Result<(u32, u64)> {
    let (version, _, mut b) = full(header)?;
    let wide = if version == 1 { 8 } else { 4 };
    b.skip(2 * wide)?;
    let timescale = b.u32()?;
    let duration = b.uint(wide)?;
    if timescale == 0 {
        return Err(damaged());
    }
    // All ones means unknown.
    let unknown = duration == if version == 1 { u64::MAX } else { u64::from(u32::MAX) };
    Ok((timescale, if unknown { 0 } else { duration }))
}

fn read_trak(raw: &[u8], movie_scale: u32) -> io::Result<Trak> {
    let (version, _, mut tkhd) = full(child(raw, b"tkhd").ok_or_else(damaged)?)?;
    tkhd.skip(if version == 1 { 16 } else { 8 })?;
    let id = tkhd.u32()?;
    let (timescale, _) = scale_and_duration(descend(raw, &[b"mdia", b"mdhd"]).ok_or_else(damaged)?)?;
    let hdlr = descend(raw, &[b"mdia", b"hdlr"]).ok_or_else(damaged)?;
    let handler: Name = hdlr.get(8..12).ok_or_else(damaged)?.try_into().unwrap();
    let stsd = descend(raw, &[b"mdia", b"minf", b"stbl", b"stsd"]).ok_or_else(damaged)?;
    let codec: Name = stsd.get(12..16).ok_or_else(damaged)?.try_into().unwrap();

    let mut edit = Some(Edit::default());
    if let Some(elst) = descend(raw, &[b"edts", b"elst"]) {
        let (version, _, mut b) = full(elst)?;
        let count = b.u32()?;
        let (mut found, mut seen) = (Edit::default(), false);
        for _ in 0..count {
            let wide = if version == 1 { 8 } else { 4 };
            let length = b.uint(wide)? as f64 / f64::from(movie_scale);
            let media = if version == 1 { b.u64()? as i64 } else { i64::from(b.u32()? as i32) };
            let rate = b.u32()?;
            if seen || (media >= 0 && rate != 0x1_0000) {
                edit = None;
                break;
            }
            if media < 0 {
                found.empty += length;
            } else {
                (found.media, seen) = (media, true);
                found.length = (length > 0.0).then_some(length);
            }
        }
        if seen && edit.is_some() {
            edit = Some(found);
        }
    }
    Ok(Trak { raw: raw.to_vec(), id, timescale, handler, codec, edit })
}

fn kind_of(handler: &Name, codec: &Name) -> Kind {
    match handler {
        // A still picture as a video track is a cover, not a video.
        b"vide" if !matches!(codec, b"jpeg" | b"png " | b"mjpa") => Kind::Video,
        b"soun" => Kind::Audio,
        b"sbtl" | b"subt" | b"text" | b"subp" | b"clcp" => Kind::Subtitle,
        _ => Kind::Other,
    }
}

impl Trak {
    fn kind(&self) -> Kind {
        kind_of(&self.handler, &self.codec)
    }

    fn describe(&self) -> Track {
        let mdhd = descend(&self.raw, &[b"mdia", b"mdhd"]);
        let packed = mdhd.and_then(|m| m.get(if m.first() == Some(&1) { 32..34 } else { 20..22 }));
        let code = packed.map(|p| u16::from_be_bytes([p[0], p[1]])).filter(|&p| p >= 0x400 && p != 0x7fff);
        let letters = code.map(|p| [p >> 10, p >> 5, p].map(|c| (c as u8 & 31) + 0x60));
        let language = descend(&self.raw, &[b"mdia", b"elng"])
            .and_then(|b| b.get(4..))
            .and_then(|b| std::str::from_utf8(b).ok())
            .map(|l| l.trim_end_matches('\0').to_string())
            .or_else(|| letters.and_then(|l| String::from_utf8(l.to_vec()).ok()))
            .filter(|l| !l.is_empty() && l != "und" && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
        let entry = self.entry().unwrap_or_default();
        Track {
            kind: self.kind(),
            name: self.name(),
            language,
            text: match &self.codec {
                b"tx3g" | b"text" => Some(text::Format::Tx3g),
                b"wvtt" => Some(text::Format::Wvtt),
                _ => None,
            },
            channels: if self.kind() == Kind::Audio { channels(entry) } else { 0 },
            hdr: self.kind() == Kind::Video && is_hdr(entry),
            turn: self.turn(),
        }
    }

    /// How far players turn the picture, clockwise.
    fn turn(&self) -> u16 {
        let Some(tkhd) = child(&self.raw, b"tkhd") else { return 0 };
        let at = if tkhd.first() == Some(&1) { 52 } else { 40 };
        let across = tkhd.get(at..at + 8).map(|m| [m[0..4].to_vec(), m[4..8].to_vec()]);
        let sign = |b: &[u8]| i32::from_be_bytes(b.try_into().unwrap()).signum();
        // Where a step to the right ends up: right, down, left or up.
        match across.map(|[a, b]| (sign(&a), sign(&b))) {
            Some((0, 1)) => 90,
            Some((-1, 0)) => 180,
            Some((0, -1)) => 270,
            _ => 0,
        }
    }

    /// The body of the first sample description.
    fn entry(&self) -> Option<&[u8]> {
        let stsd = child(self.stbl().ok()?, b"stsd")?;
        boxes(stsd.get(8..)?).next().map(|(_, body)| body)
    }

    /// The name given to the track. QuickTime keeps one in `udta`; MP4 tools use the
    /// handler's name, which otherwise says what kind of handler it is.
    fn name(&self) -> Option<String> {
        let clean = |bytes: &[u8]| {
            let name = String::from_utf8_lossy(bytes).trim_matches(['\0', ' ']).to_string();
            (!name.is_empty()).then_some(name)
        };
        let own = descend(&self.raw, &[b"udta", b"name"]).and_then(clean);
        own.or_else(|| {
            let name = clean(descend(&self.raw, &[b"mdia", b"hdlr"])?.get(24..)?)?;
            let boilerplate = ["handler", "media", "gpac", "l-smash", "bento", "mainconcept", "vide", "soun", "isom"];
            let lower = name.to_lowercase();
            // An old Mac string starts with its length.
            let plain = !name.starts_with(|c: char| c.is_control());
            (plain && !boilerplate.iter().any(|b| lower.contains(b))).then_some(name)
        })
    }
}

/// Channels of a sound track. The field for it says 2 for nearly everything, so
/// AAC's own settings are asked first.
fn channels(entry: &[u8]) -> u32 {
    let field = entry.get(16..18).map_or(0, |c| u32::from(u16::from_be_bytes([c[0], c[1]])));
    let version = entry.get(8..10).map_or(0, |v| u16::from_be_bytes([v[0], v[1]]));
    let boxes_at = [28, 44, 64][usize::from(version.min(2))];
    let Some(esds) = entry.get(boxes_at..).and_then(|inner| child(inner, b"esds")) else {
        return if version == 2 { entry.get(40..44).map_or(0, |c| u32::from_be_bytes(c.try_into().unwrap())) } else { field };
    };
    // Descriptors: a tag, then a size in 7-bit steps. The settings are tag 5.
    let mut b = Bytes(esds.get(4..).unwrap_or_default());
    let mut settings = || -> io::Result<u32> {
        loop {
            let tag = b.u8()?;
            let mut size = 0;
            for _ in 0..4 {
                let byte = b.u8()?;
                size = size << 7 | usize::from(byte & 0x7f);
                if byte & 0x80 == 0 {
                    break;
                }
            }
            match tag {
                3 => b.skip(3)?,
                4 => b.skip(13)?,
                5 => {
                    let bits = b.take(size.min(3))?;
                    if bits.len() < 2 || bits[0] >> 3 == 31 || (bits[0] & 7) << 1 | bits[1] >> 7 == 15 {
                        return Err(damaged());
                    }
                    return Ok(u32::from(bits[1] >> 3 & 15));
                }
                _ => b.skip(size)?,
            }
        }
    };
    match settings() {
        Ok(7) => 8,
        Ok(n @ 1..=6) => n,
        _ => field,
    }
}

/// Whether the picture uses HDR brightness curves (PQ, HLG), or Dolby Vision.
fn is_hdr(entry: &[u8]) -> bool {
    let Some(inner) = entry.get(78..) else { return false };
    boxes(inner).any(|(name, body)| match &name {
        b"colr" => {
            matches!(body.get(..4), Some(b"nclx" | b"nclc")) && matches!(body.get(6..8), Some([0, 16] | [0, 18]))
        }
        b"dvcC" | b"dvvC" => true,
        _ => false,
    })
}

fn read_samples(trak: &Trak) -> io::Result<Vec<Sample>> {
    let stbl = trak.stbl()?;
    let table = |name: &Name| child(stbl, name).map(full).transpose();

    // Sizes: one for all, or a list.
    let (uniform, count, mut sizes, bits) = if let Some((_, _, mut b)) = table(b"stsz")? {
        (b.u32()?, b.u32()?, b, 32)
    } else if let Some((_, _, mut b)) = table(b"stz2")? {
        let bits = b.u32()? & 0xff;
        (0, b.u32()?, b, bits)
    } else {
        return Ok(Vec::new());
    };
    if count == 0 {
        return Ok(Vec::new());
    }
    let mut half = None;
    let mut next_size = || -> io::Result<u32> {
        Ok(match bits {
            4 => match half.take() {
                Some(low) => low,
                None => {
                    let byte = sizes.u8()?;
                    half = Some(u32::from(byte & 15));
                    u32::from(byte >> 4)
                }
            },
            8 => u32::from(sizes.u8()?),
            16 => u32::from(sizes.u16()?),
            _ => sizes.u32()?,
        })
    };

    let mut chunks: Vec<u64> = Vec::new();
    let (name, wide) = if child(stbl, b"co64").is_some() { (b"co64", 8) } else { (b"stco", 4) };
    if let Some((_, _, mut b)) = table(name)? {
        b.skip(4)?;
        while !b.is_empty() {
            chunks.push(b.uint(wide)?);
        }
    }
    // Which chunks hold how many samples: (first chunk, samples, description).
    let mut layout = Vec::new();
    if let Some((_, _, mut b)) = table(b"stsc")? {
        for _ in 0..b.u32()? {
            layout.push((b.u32()?, b.u32()?, b.u32()?));
        }
    }
    let mut times = Runs::new(table(b"stts")?)?;
    let mut shifts = Runs::new(table(b"ctts")?)?;
    let keys = match table(b"stss")? {
        Some((_, _, mut b)) => {
            let mut keys = Vec::new();
            for _ in 0..b.u32()? {
                keys.push(b.u32()?);
            }
            Some(keys)
        }
        None => None,
    };
    let mut keys_at = 0;

    // Raw sound: whole chunks are kept as one run.
    let raw = if uniform > 0 && trak.kind() == Kind::Audio { raw_frame_bytes(trak)? } else { None };

    let mut samples = Vec::with_capacity(if raw.is_some() { chunks.len() } else { count.min(1 << 24) as usize });
    let (mut number, mut dts, mut run) = (0u32, 0i64, 0);
    'chunks: for (index, &start) in chunks.iter().enumerate() {
        while layout.get(run + 1).is_some_and(|&(first, _, _)| first as usize <= index + 1) {
            run += 1;
        }
        let &(_, per_chunk, description) = layout.get(run).ok_or_else(damaged)?;
        let mut offset = start;
        let mut left = per_chunk;
        while left > 0 {
            if number >= count {
                break 'chunks;
            }
            let key = keys.as_ref().is_none_or(|keys| {
                while keys.get(keys_at).is_some_and(|&k| k <= number) {
                    keys_at += 1;
                }
                keys.get(keys_at) == Some(&(number + 1))
            });
            let (n, size) = match raw {
                Some(bytes) => {
                    let n = left.min(count - number).min(times.same().max(1)).min(1 << 24);
                    (n, n.checked_mul(bytes).ok_or_else(damaged)?)
                }
                None => (1, if uniform > 0 { uniform } else { next_size()? }),
            };
            let duration = times.next(n);
            let cts = shifts.next(n) as i32;
            samples.push(Sample { offset, size, count: n, dts, cts, duration, key, description });
            offset += u64::from(size);
            dts += i64::from(duration) * i64::from(n);
            number += n;
            left -= n;
        }
    }
    Ok(samples)
}

/// Bytes of one moment of raw sound, or `None` when the track isn't raw sound.
fn raw_frame_bytes(trak: &Trak) -> io::Result<Option<u32>> {
    let entry = trak.entry().ok_or_else(damaged)?;
    let field = |at: usize| entry.get(at..at + 2).map_or(0, |v| u32::from(u16::from_be_bytes([v[0], v[1]])));
    let (version, channels, bits) = (field(8), field(16), field(18));
    if version == 2 {
        // Channels and bits moved, in case there are more than a few.
        let wide = |at: usize| entry.get(at..at + 4).map_or(0, |v| u32::from_be_bytes(v.try_into().unwrap()));
        return Ok(Some(wide(60)).filter(|_| &trak.codec == b"lpcm" && wide(60) > 0));
    }
    let bytes = match &trak.codec {
        b"raw " | b"sowt" | b"twos" | b"lpcm" | b"NONE" | b"ipcm" | b"fpcm" if bits > 0 => bits.div_ceil(8),
        b"in24" => 3,
        b"in32" | b"fl32" => 4,
        b"fl64" => 8,
        b"ulaw" | b"alaw" => 1,
        _ => return Ok(None),
    };
    Ok(Some(bytes * channels.max(1)))
}

/// A table of (how many samples, value) pairs, read one sample at a time.
struct Runs<'a> {
    rest: Bytes<'a>,
    left: u32,
    value: u32,
}

impl<'a> Runs<'a> {
    fn new(table: Option<(u8, u32, Bytes<'a>)>) -> io::Result<Self> {
        let mut rest = Bytes(&[]);
        if let Some((_, _, mut b)) = table {
            b.skip(4)?;
            rest = b;
        }
        Ok(Self { rest, left: 0, value: 0 })
    }

    fn fill(&mut self) {
        while self.left == 0 {
            match (self.rest.u32(), self.rest.u32()) {
                (Ok(count), Ok(value)) => (self.left, self.value) = (count, value),
                _ => return,
            }
        }
    }

    /// How many samples from here have the same value.
    fn same(&mut self) -> u32 {
        self.fill();
        self.left
    }

    /// The value of the next `n` samples. Past the end of the table the last one holds.
    fn next(&mut self, n: u32) -> u32 {
        self.fill();
        self.left = self.left.saturating_sub(n);
        self.value
    }
}

impl Movie {
    pub fn keyframes(&self) -> Vec<f64> {
        let Some(video) = self.traks.iter().find(|t| t.is_video()) else { return Vec::new() };
        let samples = self.samples(video).unwrap_or_default();
        let mut times: Vec<f64> = samples.iter().filter(|s| s.key).map(|s| video.seconds(s.shown())).collect();
        times.retain(|&t| t >= 0.0);
        times.sort_by(f64::total_cmp);
        times
    }

    pub fn video_rate(&self, start: f64, end: f64) -> Option<f64> {
        let trak = self.traks.iter().find(|t| t.is_video())?;
        let samples = self.samples(trak).ok()?;
        let (from, until) = (trak.media_time(start), trak.media_time(end));
        let inside = samples.iter().filter(|s| s.shown() + s.length() > from && s.shown() < until);
        let bytes: u64 = inside.map(|s| u64::from(s.size)).sum();
        (bytes > 0).then(|| bytes as f64 * 8.0 / (end - start))
    }

    /// Reads all tables, and the last bytes they point to.
    pub fn verify(&self) -> io::Result<()> {
        let mut file = File::open(&self.path)?;
        for trak in &self.traks {
            let samples = self.samples(trak)?;
            if let Some(last) = samples.iter().filter(|s| s.size > 0).max_by_key(|s| s.offset) {
                file.seek(SeekFrom::Start(last.offset))?;
                file.read_exact(&mut vec![0; last.size as usize])?;
            }
        }
        Ok(())
    }
}

// ----- cutting -------------------------------------------------------------

/// How a track goes into a clip.
struct Part<'a> {
    trak: &'a Trak,
    samples: Vec<Sample>,
    edits: Vec<OutEdit>,
}

/// `media` is `None` for a stretch of nothing. `length` is in seconds.
struct OutEdit {
    length: f64,
    media: Option<i64>,
}

impl Movie {
    /// Boxes about the whole file that make its tables unusable for a copy.
    fn refusal(&self) -> Option<String> {
        if self.traks.is_empty() {
            return Some("This file has nothing in it that can be copied.".into());
        }
        if self.traks.iter().any(|t| t.edit.is_none()) {
            return Some("This file is itself a cut list, which can't be cut without encoding.".into());
        }
        if self.traks.iter().any(|t| matches!(&t.codec, b"encv" | b"enca" | b"drmi" | b"drms")) {
            return Some("This file is copy-protected.".into());
        }
        let elsewhere = |t: &Trak| {
            let dref = descend(&t.raw, &[b"mdia", b"minf", b"dinf", b"dref"]);
            dref.and_then(|d| d.get(8..)).is_some_and(|d| boxes(d).any(|(_, b)| b.get(3).is_some_and(|f| f & 1 == 0)))
        };
        if self.traks.iter().any(elsewhere) {
            return Some("This file keeps its picture or sound in another file.".into());
        }
        // One size for all, in a codec whose packets aren't really that size.
        let odd = |t: &Trak| {
            t.kind() == Kind::Audio
                && !matches!(raw_frame_bytes(t), Ok(Some(_)))
                && t.stbl().ok().and_then(|s| child(s, b"stsz")).is_some_and(|s| matches!(s.get(4..8), Some([0, 0, 0, 1])))
        };
        if self.traks.iter().any(odd) {
            return Some("The sound in this file can't be cut without encoding.".into());
        }
        None
    }

    pub fn fast_start(&self, start: f64) -> Result<f64, String> {
        if let Some(why) = self.refusal() {
            return Err(why);
        }
        let Some(video) = self.traks.iter().find(|t| t.is_video()) else { return Ok(start.max(0.0)) };
        let samples = self.samples(video).map_err(|_| "This file is damaged or incomplete.".to_string())?;
        let first = keyframe_at(video, &samples, start).ok_or("This video has no keyframes to start from.")?;
        Ok(video.seconds(samples[first].shown()).max(0.0))
    }

    pub fn cut(&self, dest: &Path, (start, end): (f64, f64), rotation: u16, watch: &Watch) -> Result<(f64, f64), Error> {
        if let Some(why) = self.refusal() {
            return Err(Error::Failed(why));
        }
        // Time codes name the first frame of the file, so they would be wrong here.
        let kept: Vec<&Trak> = self.traks.iter().filter(|t| !matches!(&t.handler, b"tmcd" | b"hint")).collect();
        let main = kept.iter().position(|t| t.is_video());
        let mut start = start.max(0.0);
        let mut parts = Vec::new();
        if let Some(main) = main {
            let trak = kept[main];
            let samples = self.samples(trak)?;
            let first = keyframe_at(trak, &samples, start).ok_or_else(|| Error::new("This video has no keyframes."))?;
            start = trak.seconds(samples[first].shown()).max(0.0);
        }
        for trak in kept {
            watch.step(0.0)?;
            let samples = self.samples(trak)?;
            parts.extend(cut_track(trak, &samples, start, end));
        }
        let finish = parts
            .iter()
            .filter(|p| matches!(p.trak.kind(), Kind::Video | Kind::Audio))
            .flat_map(|p| p.edits.iter().map(|e| e.length).reduce(|a, b| a + b))
            .fold(0.0, f64::max);
        if finish <= 0.0 {
            return Err(Error::new("There is nothing in that part of the file."));
        }
        self.write(dest, &parts, rotation, watch)?;
        Ok((start, start + finish))
    }

    fn write(&self, dest: &Path, parts: &[Part], rotation: u16, watch: &Watch) -> Result<(), Error> {
        // Half a second of each track after another, so a player finds the sound
        // that goes with a picture close to it.
        const STRIDE: f64 = 0.5;
        let mut chunks: Vec<(usize, std::ops::Range<usize>)> = Vec::new();
        let mut next = vec![0; parts.len()];
        let mut until = STRIDE;
        while parts.iter().zip(&next).any(|(p, &n)| n < p.samples.len()) {
            for (index, part) in parts.iter().enumerate() {
                let from = next[index];
                let limit = (until * f64::from(part.trak.timescale)) as i64;
                let same = |s: &Sample| s.dts < limit && s.description == part.samples[from].description;
                let n = part.samples[from..].iter().take_while(|s| same(s)).count();
                if n > 0 {
                    chunks.push((index, from..from + n));
                    next[index] += n;
                }
            }
            until += STRIDE;
        }

        let total: u64 = parts.iter().flat_map(|p| &p.samples).map(|s| u64::from(s.size)).sum();
        // Tables go first, so the file starts playing before it is all there. Their
        // size decides where the data starts, and with it what the tables say.
        let ftyp = match &self.ftyp {
            Some(ftyp) => boxed(b"ftyp", &[ftyp]),
            None => Vec::new(),
        };
        let build = |data_at: u64, wide: bool| {
            let mut offsets = vec![Vec::new(); parts.len()];
            let mut at = data_at;
            for (index, range) in &chunks {
                let samples = &parts[*index].samples[range.clone()];
                offsets[*index].push((at, samples.iter().map(|s| s.count).sum::<u32>(), samples[0].description));
                at += samples.iter().map(|s| u64::from(s.size)).sum::<u64>();
            }
            self.build_moov(parts, &offsets, wide, rotation)
        };
        let wide = total + (1 << 28) > u64::from(u32::MAX);
        let head = ftyp.len() as u64 + build(0, wide)?.len() as u64 + 16;
        let moov = build(head, wide)?;

        let mut source = File::open(&self.path)?;
        let mut out = BufWriter::with_capacity(1 << 20, File::create(dest)?);
        out.write_all(&ftyp)?;
        out.write_all(&moov)?;
        out.write_all(&[0, 0, 0, 1])?;
        out.write_all(b"mdat")?;
        out.write_all(&(total + 16).to_be_bytes())?;

        let mut done = 0u64;
        let mut buffer = vec![0; 1 << 20];
        for (index, range) in &chunks {
            let samples = &parts[*index].samples[range.clone()];
            let mut n = 0;
            while n < samples.len() {
                // Bytes that lie together are read together.
                let (from, mut len) = (samples[n].offset, u64::from(samples[n].size));
                n += 1;
                while n < samples.len() && samples[n].offset == from + len {
                    len += u64::from(samples[n].size);
                    n += 1;
                }
                source.seek(SeekFrom::Start(from))?;
                while len > 0 {
                    watch.step(done as f64 / total.max(1) as f64)?;
                    let piece = &mut buffer[..len.min(1 << 20) as usize];
                    source.read_exact(piece)?;
                    out.write_all(piece)?;
                    len -= piece.len() as u64;
                    done += piece.len() as u64;
                }
            }
        }
        out.flush()?;
        Ok(())
    }

    fn build_moov(&self, parts: &[Part], offsets: &[Vec<Chunk>], wide: bool, rotation: u16) -> io::Result<Vec<u8>> {
        let mut traks = Vec::new();
        let mut longest = 0;
        for (part, chunks) in parts.iter().zip(offsets) {
            let scale = f64::from(self.timescale);
            let edits: Vec<(u64, i64)> =
                part.edits.iter().map(|e| ((e.length * scale).round() as u64, e.media.unwrap_or(-1))).collect();
            let length = edits.iter().map(|e| e.0).sum();
            longest = longest.max(length);
            let kept: Vec<u32> = parts.iter().map(|p| p.trak.id).collect();
            let turn = if part.trak.is_video() { rotation } else { 0 };
            put(&mut traks, b"trak", &rebuild_trak(part, chunks, &edits, length, &kept, wide, turn)?);
        }
        let mut body = Vec::new();
        let mut placed = false;
        for (name, data) in boxes(&self.moov) {
            match &name {
                b"mvhd" => put(&mut body, &name, &with_duration(data, 4, longest)?),
                b"trak" => {
                    if !std::mem::replace(&mut placed, true) {
                        body.extend_from_slice(&traks);
                    }
                }
                // Fragments are gone, and chapter times in `chpl` would be wrong.
                b"mvex" => {}
                b"udta" => put(&mut body, &name, &without(data, &[b"chpl"])),
                _ => put(&mut body, &name, data),
            }
        }
        Ok(boxed(b"moov", &[&body]))
    }
}

/// Where a chunk is, its samples and their description.
type Chunk = (u64, u32, u32);

/// The keyframe shown at `start`, or the last one before it, or failing that the first.
fn keyframe_at(trak: &Trak, samples: &[Sample], start: f64) -> Option<usize> {
    // A mark set on a frame may be a hair off after going through seconds.
    let at = trak.media_time(start + 0.001);
    let keys = || samples.iter().enumerate().filter(|(_, s)| s.key);
    keys()
        .filter(|(_, s)| s.shown() <= at)
        .max_by_key(|(_, s)| s.shown())
        .or_else(|| keys().min_by_key(|(_, s)| s.shown()))
        .map(|(index, _)| index)
}

/// Picks the samples of a track that play between `start` and `end`.
fn cut_track<'a>(trak: &'a Trak, samples: &[Sample], start: f64, end: f64) -> Option<Part<'a>> {
    let edit = trak.edit.unwrap_or_default();
    let end = edit.length.map_or(end, |length| end.min(edit.empty + length));
    if end <= start {
        return None;
    }
    // Nothing is shown from before the track's own start.
    let from = trak.media_time(start).max(edit.media);
    let until = trak.media_time(end);
    let shows = |s: &Sample| s.shown() + s.length() > from && s.shown() < until;

    let video = trak.kind() == Kind::Video;
    let mut kept: Vec<Sample> = if video {
        let first = keyframe_at(trak, samples, start)?;
        let key = samples[first].shown();
        let last = samples.iter().rposition(|s| s.shown() < until).filter(|&last| last >= first)?;
        // Frames after the keyframe but shown before it lean on ones that are left out.
        samples[first..=last].iter().filter(|s| s.shown() >= key).copied().collect()
    } else {
        let mut first = samples.iter().position(shows)?;
        let last = samples.iter().rposition(shows)?;
        // A sound decoder needs a packet to warm up on; the edit list hides it.
        if first > 0 && trak.kind() == Kind::Audio && samples[first].count == 1 {
            first -= 1;
        }
        samples[first..=last].to_vec()
    };
    // Raw sound is cut inside its first and last run.
    if let Some(run) = kept.first_mut().filter(|s| s.count > 1 && s.duration > 0) {
        let skip = ((from - run.dts).max(0) / i64::from(run.duration)).min(i64::from(run.count) - 1) as u32;
        let each = run.size / run.count;
        run.offset += u64::from(skip * each);
        run.dts += i64::from(skip) * i64::from(run.duration);
        run.count -= skip;
        run.size -= skip * each;
    }
    if let Some(run) = kept.last_mut().filter(|s| s.count > 1 && s.duration > 0) {
        let each = run.size / run.count;
        let n = ((until - run.dts) as u64).div_ceil(u64::from(run.duration)).clamp(1, u64::from(run.count)) as u32;
        run.size = n * each;
        run.count = n;
    }

    let zero = kept[0].dts;
    let shown = kept.iter().map(Sample::shown).min().unwrap().max(from);
    let finish = kept.iter().map(|s| s.shown() + s.length()).max().unwrap().min(until);
    // Dropping a frame leaves a gap: the one before it lasts until the next.
    for n in 0..kept.len() {
        if n + 1 < kept.len() && kept[n].count == 1 {
            kept[n].duration = u32::try_from(kept[n + 1].dts - kept[n].dts).unwrap_or(kept[n].duration);
        }
        kept[n].dts -= zero;
    }

    let scale = f64::from(trak.timescale);
    let mut edits = Vec::new();
    let late = trak.seconds(shown) - start;
    if late > 0.001 {
        edits.push(OutEdit { length: late, media: None });
    }
    edits.push(OutEdit { length: (finish - shown).max(1) as f64 / scale, media: Some(shown - zero) });
    Some(Part { trak, samples: kept, edits })
}

/// Copies a header box with another duration, `before` bytes (the timescale and
/// what else lies between) after its dates.
fn with_duration(data: &[u8], before: usize, duration: u64) -> io::Result<Vec<u8>> {
    let mut data = data.to_vec();
    let wide = if *data.first().ok_or_else(damaged)? == 1 { 8 } else { 4 };
    let at = 4 + 2 * wide + before;
    let field = data.get_mut(at..at + wide).ok_or_else(damaged)?;
    if wide == 8 {
        field.copy_from_slice(&duration.to_be_bytes());
    } else {
        field.copy_from_slice(&u32::try_from(duration).unwrap_or(u32::MAX).to_be_bytes());
    }
    Ok(data)
}

fn without(data: &[u8], names: &[&Name]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut end = 0;
    for (name, body) in boxes(data) {
        if !names.contains(&&name) {
            put(&mut out, &name, body);
        }
        end = body.as_ptr() as usize + body.len() - data.as_ptr() as usize;
    }
    // QuickTime ends `udta` with four zero bytes.
    out.extend_from_slice(&data[end..]);
    out
}

fn rebuild_trak(
    part: &Part,
    chunks: &[Chunk],
    edits: &[(u64, i64)],
    length: u64,
    kept: &[u32],
    wide: bool,
    turn: u16,
) -> io::Result<Vec<u8>> {
    let media: i64 = part.samples.iter().map(Sample::length).sum();
    let mut out = Vec::new();
    for (name, data) in boxes(&part.trak.raw) {
        match &name {
            b"tkhd" => {
                let header = with_duration(data, 8, length)?;
                put(&mut out, &name, &turned(&header, turn).ok_or_else(damaged)?);
                put(&mut out, b"edts", &boxed(b"elst", &[&elst(edits)]));
            }
            b"edts" => {}
            // Links to tracks that were left out would point nowhere.
            b"tref" => {
                let mut links = Vec::new();
                for (name, ids) in boxes(data) {
                    let ids: Vec<u8> = ids
                        .chunks_exact(4)
                        .filter(|id| kept.contains(&u32::from_be_bytes((*id).try_into().unwrap())))
                        .flatten()
                        .copied()
                        .collect();
                    if !ids.is_empty() {
                        put(&mut links, &name, &ids);
                    }
                }
                if !links.is_empty() {
                    put(&mut out, &name, &links);
                }
            }
            b"mdia" => {
                let mut mdia = Vec::new();
                for (name, data) in boxes(data) {
                    match &name {
                        b"mdhd" => put(&mut mdia, &name, &with_duration(data, 4, media.max(0) as u64)?),
                        b"minf" => {
                            let mut minf = Vec::new();
                            for (name, data) in boxes(data) {
                                if &name == b"stbl" {
                                    let stsd = child(data, b"stsd").ok_or_else(damaged)?;
                                    put(&mut minf, &name, &tables(stsd, &part.samples, chunks, wide));
                                } else {
                                    put(&mut minf, &name, data);
                                }
                            }
                            put(&mut mdia, &name, &minf);
                        }
                        _ => put(&mut mdia, &name, data),
                    }
                }
                put(&mut out, &name, &mdia);
            }
            _ => put(&mut out, &name, data),
        }
    }
    Ok(out)
}

fn elst(edits: &[(u64, i64)]) -> Vec<u8> {
    let wide = edits.iter().any(|e| e.0 > u64::from(u32::MAX) || e.1 > i64::from(i32::MAX));
    let mut out = vec![u8::from(wide), 0, 0, 0];
    out.extend_from_slice(&(edits.len() as u32).to_be_bytes());
    for &(length, media) in edits {
        if wide {
            out.extend_from_slice(&length.to_be_bytes());
            out.extend_from_slice(&media.to_be_bytes());
        } else {
            out.extend_from_slice(&(length as u32).to_be_bytes());
            out.extend_from_slice(&(media as i32).to_be_bytes());
        }
        out.extend_from_slice(&0x1_0000u32.to_be_bytes());
    }
    out
}

/// A `tkhd` whose picture is turned a further `degrees` clockwise.
fn turned(tkhd: &[u8], degrees: u16) -> Option<Vec<u8>> {
    let mut out = tkhd.to_vec();
    if degrees % 360 == 0 {
        return Some(out);
    }
    let at = if *tkhd.first()? == 1 { 52 } else { 40 };
    let int = |i: usize| Some(i64::from(i32::from_be_bytes(tkhd.get(at + i * 4..at + i * 4 + 4)?.try_into().ok()?)));
    // Points go through [a b; c d], then move by (x, y).
    let (mut a, mut b, mut c, mut d, mut x, mut y) = (int(0)?, int(1)?, int(3)?, int(4)?, int(6)?, int(7)?);
    for _ in 0..degrees % 360 / 90 {
        (a, b) = (-b, a);
        (c, d) = (-d, c);
        (x, y) = (-y, x);
    }
    // Move the turned picture back so its corner is at zero.
    let (w, h) = (int(9)?, int(10)?);
    let corners = [(0, 0), (w, 0), (0, h), (w, h)];
    let across = |p: &(i64, i64)| ((p.0 * a + p.1 * c) >> 16) + x;
    let down = |p: &(i64, i64)| ((p.0 * b + p.1 * d) >> 16) + y;
    let (left, top) = (corners.iter().map(across).min()?, corners.iter().map(down).min()?);
    for (i, value) in [(0, a), (1, b), (3, c), (4, d), (6, x - left), (7, y - top)] {
        out[at + i * 4..at + i * 4 + 4].copy_from_slice(&(value as i32).to_be_bytes());
    }
    Some(out)
}

/// Says that each AAC packet needs the one before it to come out right. Without this,
/// AVFoundation doesn't take a track's edit list at its word: it leaves out another
/// 2112 samples, and the sound is 44 ms early (Apple's TN2258).
fn rolls(stsd: &[u8], count: u32) -> Option<Vec<u8>> {
    if stsd.get(12..16)? != b"mp4a" {
        return None;
    }
    let group = [&[1, 0, 0, 0][..], b"roll", &2u32.to_be_bytes(), &1u32.to_be_bytes(), &(-1i16).to_be_bytes()];
    let members = [&[0; 4][..], b"roll", &1u32.to_be_bytes(), &count.to_be_bytes(), &1u32.to_be_bytes()];
    Some([boxed(b"sgpd", &group), boxed(b"sbgp", &members)].concat())
}

/// A sound track's boxes with [`rolls`], if it has none yet.
fn with_rolls(trak: &[u8], count: u32) -> Vec<u8> {
    fn inside(data: &[u8], path: &[&Name], count: u32) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, body) in boxes(data) {
            match path.split_first() {
                Some((next, rest)) if name == **next => put(&mut out, &name, &inside(body, rest, count)),
                _ => put(&mut out, &name, body),
            }
        }
        if path.is_empty() && child(data, b"sgpd").is_none() {
            out.extend(child(data, b"stsd").and_then(|stsd| rolls(stsd, count)).unwrap_or_default());
        }
        out
    }
    inside(trak, &[b"mdia", b"minf", b"stbl"], count)
}

/// The sample tables (`stbl`) for samples laid out in `chunks`.
fn tables(stsd: &[u8], samples: &[Sample], chunks: &[Chunk], wide: bool) -> Vec<u8> {
    let mut out = Vec::new();
    put(&mut out, b"stsd", stsd);

    let runs = |value: &dyn Fn(&Sample) -> u32| {
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for sample in samples {
            match runs.last_mut() {
                Some(run) if run.1 == value(sample) => run.0 += sample.count,
                _ => runs.push((sample.count, value(sample))),
            }
        }
        runs
    };
    let table = |version: u8, rows: usize, values: &mut dyn Iterator<Item = u32>| {
        let mut table = vec![version, 0, 0, 0];
        table.extend_from_slice(&(rows as u32).to_be_bytes());
        values.for_each(|v| table.extend_from_slice(&v.to_be_bytes()));
        table
    };

    let times = runs(&|s| s.duration);
    put(&mut out, b"stts", &table(0, times.len(), &mut times.iter().flat_map(|r| [r.0, r.1])));
    if samples.iter().any(|s| s.cts != 0) {
        let shifts = runs(&|s| s.cts as u32);
        let version = u8::from(samples.iter().any(|s| s.cts < 0));
        put(&mut out, b"ctts", &table(version, shifts.len(), &mut shifts.iter().flat_map(|r| [r.0, r.1])));
    }
    if samples.iter().any(|s| !s.key) {
        let keys: Vec<u32> = samples.iter().zip(1..).filter(|(s, _)| s.key).map(|(_, n)| n).collect();
        put(&mut out, b"stss", &table(0, keys.len(), &mut keys.iter().copied()));
    }

    let mut layout: Vec<[u32; 3]> = Vec::new();
    for (number, &(_, count, description)) in (1..).zip(chunks) {
        if layout.last().is_none_or(|l| l[1..] != [count, description]) {
            layout.push([number, count, description]);
        }
    }
    put(&mut out, b"stsc", &table(0, layout.len(), &mut layout.iter().flatten().copied()));

    let each = |s: &Sample| s.size / s.count;
    let count: u32 = samples.iter().map(|s| s.count).sum();
    out.extend(rolls(stsd, count).unwrap_or_default());
    let mut sizes = vec![0; 4];
    match samples.first().map(each).filter(|&first| samples.iter().all(|s| each(s) == first)) {
        Some(size) => sizes.extend([size, count].iter().flat_map(|v| v.to_be_bytes())),
        None => {
            sizes.extend([0, count].iter().flat_map(|v| v.to_be_bytes()));
            for sample in samples {
                (0..sample.count).for_each(|_| sizes.extend_from_slice(&each(sample).to_be_bytes()));
            }
        }
    }
    put(&mut out, b"stsz", &sizes);

    if wide {
        let mut offsets = vec![0; 4];
        offsets.extend_from_slice(&(chunks.len() as u32).to_be_bytes());
        chunks.iter().for_each(|c| offsets.extend_from_slice(&c.0.to_be_bytes()));
        put(&mut out, b"co64", &offsets);
    } else {
        put(&mut out, b"stco", &table(0, chunks.len(), &mut chunks.iter().map(|c| c.0 as u32)));
    }
    out
}

// ----- subtitles -----------------------------------------------------------

impl Movie {
    /// Reads a text track. The whole of it is small and its place known, so there
    /// is no need to start in the middle.
    pub fn subtitles(&self, index: usize, each: &mut dyn FnMut(Cue) -> bool) -> io::Result<()> {
        let chapters = self.chapter_tracks();
        let trak = self.traks.iter().filter(|t| t.kind() == Kind::Subtitle && !chapters.contains(&t.id)).nth(index);
        let Some((trak, format)) = trak.and_then(|t| Some((t, t.describe().text?))) else { return Ok(()) };
        let mut file = BufReader::new(File::open(&self.path)?);
        for sample in self.samples(trak)? {
            let mut data = vec![0; sample.size as usize];
            file.seek(SeekFrom::Start(sample.offset))?;
            file.read_exact(&mut data)?;
            let text = text::packet(format, &data);
            let (start, end) = (trak.seconds(sample.shown()), trak.seconds(sample.shown() + sample.length()));
            if !text.is_empty() && end > start && !each(Cue { start, end, text: text.into() }) {
                break;
            }
        }
        Ok(())
    }
}

// ----- finishing an encoded clip -------------------------------------------

/// A subtitle track to add to a clip.
pub struct Subtitles {
    pub language: Option<String>,
    pub name: Option<String>,
    pub cues: Vec<Cue>,
}

/// Adds to a clip the system's encoder wrote what that can't write itself: a turn
/// of the picture, names and languages of the sound tracks, subtitles as text
/// tracks. The picture and sound stay where they are; new tables go to the end.
///
/// `sounds` may be empty, to leave those tracks as they are. `warmup` is how many
/// samples of nothing the sound encoder put first without the file saying so.
pub fn finish(path: &Path, turn: u16, sounds: &[Track], warmup: u32, subtitles: &[Subtitles]) -> Result<(), Error> {
    let movie = Movie::open(path)?.ok_or_else(|| Error::new("The clip that was written can't be read back."))?;
    let mut file = File::options().read(true).write(true).open(path)?;
    let (moov_at, moov_len) = movie.moov_at;
    let last = moov_at + moov_len == movie.size;
    let mut end = if last { moov_at } else { movie.size };

    let mut data = Vec::new();
    let mut texts = Vec::new();
    let next_id = movie.traks.iter().map(|t| t.id).max().unwrap_or(0) + 1;
    for (id, track) in (next_id..).zip(subtitles) {
        texts.push(text_trak(id, track, movie.timescale, end + 8, movie.info.duration, &mut data));
    }

    let mut body = Vec::new();
    let mut sounds = sounds.iter();
    for (name, content) in boxes(&movie.moov) {
        match &name {
            b"mvhd" => {
                let mut header = content.to_vec();
                // The next free track number closes the header.
                let at = header.len().checked_sub(4).ok_or_else(damaged)?;
                header[at..].copy_from_slice(&(next_id + texts.len() as u32).to_be_bytes());
                put(&mut body, &name, &header);
            }
            b"trak" => {
                let handler = descend(content, &[b"mdia", b"hdlr"]).and_then(|h| h.get(8..12));
                let sound = handler == Some(b"soun");
                let label = if sound { sounds.next() } else { None };
                let turn = if handler == Some(b"vide") { turn } else { 0 };
                let rolling;
                let content = if sound {
                    let samples = read_samples(&read_trak(content, movie.timescale)?)?;
                    rolling = with_rolls(content, samples.iter().map(|s| s.count).sum());
                    &rolling[..]
                } else {
                    content
                };
                let skipped = if sound { skip_edit(content, movie.timescale, warmup)? } else { None };
                put(&mut body, &name, &relabel(content, label, turn, skipped).ok_or_else(damaged)?);
            }
            _ => put(&mut body, &name, content),
        }
    }
    texts.iter().for_each(|t| put(&mut body, b"trak", t));

    if last {
        file.set_len(moov_at)?;
    } else {
        // The old tables become free space.
        file.seek(SeekFrom::Start(moov_at + 4))?;
        file.write_all(b"free")?;
    }
    file.seek(SeekFrom::Start(end))?;
    if !data.is_empty() {
        file.write_all(&boxed(b"mdat", &[&data]))?;
        end += 8 + data.len() as u64;
    }
    file.seek(SeekFrom::Start(end))?;
    file.write_all(&boxed(b"moov", &[&body]))?;
    Ok(())
}

/// Three letters packed into 15 bits; `und` when there is no such code.
fn pack_language(language: Option<&str>) -> [u8; 2] {
    let code = language.map(str::as_bytes).filter(|l| l.len() == 3 && l.iter().all(u8::is_ascii_lowercase));
    let code = code.unwrap_or(b"und");
    code.iter().fold(0u16, |v, &c| v << 5 | u16::from(c - 0x60)).to_be_bytes()
}

/// An edit list that leaves out the first `skip` samples of a sound track, and how
/// long the track then is. `None` when the one it has will do.
fn skip_edit(trak: &[u8], movie_scale: u32, skip: u32) -> io::Result<Option<(Vec<u8>, u64)>> {
    if skip == 0 && child(trak, b"edts").is_some() {
        return Ok(None);
    }
    let trak = read_trak(trak, movie_scale)?;
    let length: i64 = read_samples(&trak)?.iter().map(Sample::length).sum();
    let start = trak.edit.unwrap_or_default().media + i64::from(skip);
    let shown = (length - start).max(0) as f64 / f64::from(trak.timescale) * f64::from(movie_scale);
    let shown = shown.round() as u64;
    Ok(Some((elst(&[(shown, start)]), shown)))
}

/// A track's boxes with the language and name of `label`, turned by `turn`, and
/// with another edit list if there is one.
fn relabel(trak: &[u8], label: Option<&Track>, turn: u16, edit: Option<(Vec<u8>, u64)>) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for (name, body) in boxes(trak) {
        match (&name, label) {
            (b"tkhd", _) => {
                let mut header = turned(body, turn)?;
                if let Some((_, length)) = &edit {
                    header = with_duration(&header, 8, *length).ok()?;
                }
                put(&mut out, &name, &header);
                if let Some((edit, _)) = &edit {
                    put(&mut out, b"edts", &boxed(b"elst", &[edit]));
                }
            }
            (b"edts", _) if edit.is_some() => {}
            (b"mdia", Some(label)) => {
                let mut mdia = Vec::new();
                for (name, body) in boxes(body) {
                    if &name == b"mdhd" {
                        let mut header = body.to_vec();
                        let at = if *body.first()? == 1 { 32 } else { 20 };
                        header.get_mut(at..at + 2)?.copy_from_slice(&pack_language(label.language.as_deref()));
                        put(&mut mdia, &name, &header);
                        // Longer codes (`en-GB`) have a box of their own.
                        if let Some(language) = label.language.as_deref().filter(|l| l.len() != 3) {
                            put(&mut mdia, b"elng", &[&[0; 4], language.as_bytes(), &[0]].concat());
                        }
                    } else if &name == b"hdlr" && label.name.is_some() {
                        put(&mut mdia, &name, &hdlr(b"soun", label.name.as_deref()));
                    } else if &name != b"elng" {
                        put(&mut mdia, &name, body);
                    }
                }
                put(&mut out, &name, &mdia);
            }
            _ => put(&mut out, &name, body),
        }
    }
    Some(out)
}

fn hdlr(handler: &Name, name: Option<&str>) -> Vec<u8> {
    let mut out = vec![0; 8];
    out.extend_from_slice(handler);
    out.extend_from_slice(&[0; 12]);
    out.extend_from_slice(name.unwrap_or("SubtitleHandler").as_bytes());
    out.push(0);
    out
}

const IDENTITY: [u32; 9] = [0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000];

/// Builds a timed-text track, adding its packets to `data`, which will lie at
/// `data_at` in the file.
fn text_trak(id: u32, track: &Subtitles, movie_scale: u32, data_at: u64, length: f64, data: &mut Vec<u8>) -> Vec<u8> {
    const SCALE: u32 = 1000;
    let ms = |seconds: f64| (seconds.max(0.0) * f64::from(SCALE)).round() as i64;
    let mut samples: Vec<Sample> = Vec::new();
    let at = data_at + data.len() as u64;
    let mut now = 0i64;
    let mut add = |text: &str, until: i64, now: &mut i64| {
        if until <= *now {
            return;
        }
        let mut text = text.as_bytes();
        if text.len() > 4096 {
            text = &text[..0];
        }
        let offset = data_at + data.len() as u64;
        data.extend_from_slice(&(text.len() as u16).to_be_bytes());
        data.extend_from_slice(text);
        samples.push(Sample {
            offset,
            size: text.len() as u32 + 2,
            count: 1,
            dts: *now,
            cts: 0,
            duration: (until - *now) as u32,
            key: true,
            description: 1,
        });
        *now = until;
    };
    // Timed text leaves no gaps: silence is an empty line. Lines that overlap can't
    // be told apart, so one ends where the next starts.
    for (n, cue) in track.cues.iter().enumerate() {
        add("", ms(cue.start), &mut now);
        let until = track.cues.get(n + 1).map_or(cue.end, |next| cue.end.min(next.start.max(cue.start)));
        add(&cue.text, ms(until), &mut now);
    }
    add("", ms(length), &mut now);
    let count = samples.len() as u32;
    let u32s = |values: &[u32]| values.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();

    // One description: white text at the bottom, the usual size.
    let entry = [
        &[0u8; 6][..],
        &[0, 1],
        &[0; 4],
        &[1, 0xff, 0, 0, 0, 0],
        &[0; 8],
        &[0, 0, 0, 0, 0, 1, 0, 18, 0xff, 0xff, 0xff, 0xff],
        &boxed(b"ftab", &[&[0, 1, 0, 1, 5], b"Serif"]),
    ]
    .concat();
    let stsd = [&u32s(&[0, 1])[..], &boxed(b"tx3g", &[&entry])].concat();
    let chunks: &[Chunk] = if count > 0 { &[(at, count, 1)] } else { &[] };
    let wide = at > u64::from(u32::MAX);
    let stbl = tables(&stsd, &samples, chunks, wide);

    let whole = (length * f64::from(movie_scale)).round() as u32;
    // Enabled, in a group of its own so players offer one at a time.
    let tkhd = [&u32s(&[3, 0, 0, id, 0, whole, 0, 0])[..], &[0, 0, 0, 2, 0, 0, 0, 0], &u32s(&IDENTITY), &u32s(&[0, 0])].concat();
    let mdhd = [&u32s(&[0, 0, 0, SCALE, now as u32])[..], &pack_language(track.language.as_deref()), &[0, 0]].concat();
    let dref = [&u32s(&[0, 1])[..], &boxed(b"url ", &[&[0, 0, 0, 1]])].concat();
    let minf = [boxed(b"nmhd", &[&[0; 4]]), boxed(b"dinf", &[&boxed(b"dref", &[&dref])]), boxed(b"stbl", &[&stbl])].concat();
    let mut mdia = boxed(b"mdhd", &[&mdhd]);
    if let Some(language) = track.language.as_deref().filter(|l| l.len() != 3) {
        put(&mut mdia, b"elng", &[&[0; 4], language.as_bytes(), &[0]].concat());
    }
    put(&mut mdia, b"hdlr", &hdlr(b"sbtl", track.name.as_deref()));
    put(&mut mdia, b"minf", &minf);
    [boxed(b"tkhd", &[&tkhd]), boxed(b"mdia", &[&mdia])].concat()
}

/// Writes the test files (see [`super::sample`]).
#[cfg(test)]
pub mod testing {
    use super::super::sample::{self, AAC_SETTINGS, FPS, FRAMES, GOP, HEIGHT, Spec, WIDTH};
    use super::*;

    fn u32s(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    /// A track's boxes. `packets` are (data, duration, key).
    #[allow(clippy::too_many_arguments)]
    fn trak(
        id: u32,
        handler: &Name,
        scale: u32,
        entry: Vec<u8>,
        packets: &[(Vec<u8>, u32, bool)],
        header: Vec<u8>,
        language: &str,
        name: &str,
        turn: u16,
        data: &mut Vec<u8>,
    ) -> Vec<u8> {
        let at = data.len() as u64;
        let mut samples = Vec::new();
        let mut dts = 0;
        for (bytes, duration, key) in packets {
            samples.push(Sample {
                offset: data.len() as u64,
                size: bytes.len() as u32,
                count: 1,
                dts,
                cts: 0,
                duration: *duration,
                key: *key,
                description: 1,
            });
            dts += i64::from(*duration);
            data.extend_from_slice(bytes);
        }
        let stsd = [u32s(&[0, 1]), entry].concat();
        let stbl = tables(&stsd, &samples, &[(at, samples.len() as u32, 1)], false);
        let whole = (dts * 1000 / i64::from(scale)) as u32;
        let size = if handler == b"vide" { [(WIDTH << 16) as u32, (HEIGHT << 16) as u32] } else { [0, 0] };
        let group = [0, 0, 0, u8::from(handler != b"vide")];
        let tkhd =
            [u32s(&[3, 0, 0, id, 0, whole, 0, 0]), group.to_vec(), vec![1, 0, 0, 0], u32s(&IDENTITY), u32s(&size)].concat();
        let mdhd = [u32s(&[0, 0, 0, scale, dts as u32]), pack_language(Some(language)).to_vec(), vec![0, 0]].concat();
        let dref = [u32s(&[0, 1]), boxed(b"url ", &[&[0, 0, 0, 1]])].concat();
        let minf = [header, boxed(b"dinf", &[&boxed(b"dref", &[&dref])]), boxed(b"stbl", &[&stbl])].concat();
        let named = Some(name).filter(|n| !n.is_empty());
        let mdia = [boxed(b"mdhd", &[&mdhd]), boxed(b"hdlr", &[&hdlr(handler, named)]), boxed(b"minf", &[&minf])].concat();
        // Without an edit list, macOS would take the start of the sound for silence.
        let edts = boxed(b"edts", &[&boxed(b"elst", &[&elst(&[(u64::from(whole), 0)])])]);
        let edts = if handler == b"soun" { edts } else { Vec::new() };
        [boxed(b"tkhd", &[&turned(&tkhd, turn).unwrap()]), edts, boxed(b"mdia", &[&mdia])].concat()
    }

    pub fn file(spec: &Spec) -> Vec<u8> {
        let ftyp = boxed(b"ftyp", &[b"isom\0\0\x02\0isomiso2avc1mp41"]);
        // Data first: its place doesn't depend on anything then.
        let mut data = vec![0; ftyp.len() + 8];
        let mut traks = Vec::new();
        if !spec.sound_only {
            let entry = [
                &[0u8, 0, 0, 0, 0, 0, 0, 1][..],
                &[0; 16],
                &(WIDTH as u16).to_be_bytes(),
                &(HEIGHT as u16).to_be_bytes(),
                &u32s(&[0x48_0000, 0x48_0000, 0]),
                &[0, 1],
                &[0; 32],
                &[0, 24, 0xff, 0xff],
                &boxed(b"avcC", &[&sample::avcc()]),
            ]
            .concat();
            let frames: Vec<_> = (0..FRAMES).map(|n| (sample::frame(n), 1000, n % GOP == 0)).collect();
            let header = boxed(b"vmhd", &[&[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]]);
            let entry = boxed(b"avc1", &[&entry]);
            let scale = FPS as u32 * 1000;
            traks.push(trak(1, b"vide", scale, entry, &frames, header, "und", "", spec.rotation, &mut data));
        }
        for sound in &spec.sounds {
            let config = [&[5, 2][..], &AAC_SETTINGS].concat();
            let decoder = [&[4, 13 + config.len() as u8, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0][..], &config].concat();
            let es = [&[3, 3 + decoder.len() as u8 + 3, 0, 1, 0][..], &decoder, &[6, 1, 2]].concat();
            let entry = [
                &[0u8, 0, 0, 0, 0, 0, 0, 1][..],
                &[0; 8],
                &[0, 1, 0, 16, 0, 0, 0, 0],
                &u32s(&[48_000 << 16]),
                &boxed(b"esds", &[&[0; 4], &es]),
            ]
            .concat();
            let count = FRAMES * 48_000 / FPS / 1024 + 1;
            let packets: Vec<_> =
                sample::packets(sound.adts).into_iter().take(count).map(|p| (p.to_vec(), 1024, true)).collect();
            let id = traks.len() as u32 + 1;
            let entry = boxed(b"mp4a", &[&entry]);
            let header = boxed(b"smhd", &[&[0; 8]]);
            traks.push(trak(id, b"soun", 48_000, entry, &packets, header, sound.language, sound.name, 0, &mut data));
        }
        for lines in &spec.subtitles {
            let seconds = |ms: u32| f64::from(ms) / 1000.0;
            let cues = lines.cues.iter().map(|c| Cue { start: seconds(c.0), end: seconds(c.1), text: c.2.into() });
            let track = Subtitles {
                language: Some(lines.language.into()),
                name: Some(lines.name.to_string()).filter(|n| !n.is_empty()),
                cues: cues.collect(),
            };
            traks.push(text_trak(traks.len() as u32 + 1, &track, 1000, 0, 5.0, &mut data));
        }
        let head = ftyp.len();
        data[..head].copy_from_slice(&ftyp);
        let size = (data.len() - head) as u32;
        data[head..head + 4].copy_from_slice(&size.to_be_bytes());
        data[head + 4..head + 8].copy_from_slice(b"mdat");
        let mvhd = [
            u32s(&[0, 0, 0, 1000, (FRAMES * 1000 / FPS) as u32, 0x1_0000, 0x100_0000, 0, 0]),
            u32s(&IDENTITY),
            u32s(&[0; 6]),
            u32s(&[traks.len() as u32 + 1]),
        ]
        .concat();
        let mut moov = boxed(b"mvhd", &[&mvhd]);
        traks.iter().for_each(|t| put(&mut moov, b"trak", t));
        put(&mut data, b"moov", &moov);
        data
    }
}
