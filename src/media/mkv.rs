//! MKV and WebM files: what is in them, and cutting them without encoding.
//!
//! These files are a tree of elements: an id, a size, and the content. The packets
//! of all tracks sit one after another in clusters, each with a time. A cut copies
//! the packets of a range into new clusters with their times moved, next to the
//! source's own description of its tracks, so nothing about them changes.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::bytes::{Bytes, damaged};
use super::text::{self, Cue};
use super::{Error, Info, Kind, Track, Watch};

const EBML: u32 = 0x1A45_DFA3;
const DOC_TYPE: u32 = 0x4282;
const SEGMENT: u32 = 0x1853_8067;
const SEEK_HEAD: u32 = 0x114D_9B74;
const SEEK: u32 = 0x4DBB;
const SEEK_ID: u32 = 0x53AB;
const SEEK_POSITION: u32 = 0x53AC;
const INFO: u32 = 0x1549_A966;
const TIMESTAMP_SCALE: u32 = 0x2A_D7B1;
const DURATION: u32 = 0x4489;
const TRACKS: u32 = 0x1654_AE6B;
const TRACK_ENTRY: u32 = 0xAE;
const TRACK_NUMBER: u32 = 0xD7;
const TRACK_TYPE: u32 = 0x83;
const CODEC_ID: u32 = 0x86;
const LANGUAGE: u32 = 0x22_B59C;
const LANGUAGE_BCP47: u32 = 0x22_B59D;
const NAME: u32 = 0x536E;
const DEFAULT_DURATION: u32 = 0x23_E383;
const VIDEO: u32 = 0xE0;
const COLOUR: u32 = 0x55B0;
const TRANSFER: u32 = 0x55BA;
const AUDIO: u32 = 0xE1;
const CHANNELS: u32 = 0x9F;
const CONTENT_ENCODINGS: u32 = 0x6D80;
const CONTENT_ENCODING: u32 = 0x6240;
const CONTENT_ENCRYPTION: u32 = 0x5035;
const CONTENT_COMPRESSION: u32 = 0x5034;
const CONTENT_COMP_ALGO: u32 = 0x4254;
const CONTENT_COMP_SETTINGS: u32 = 0x4255;
const CLUSTER: u32 = 0x1F43_B675;
const TIMESTAMP: u32 = 0xE7;
const SIMPLE_BLOCK: u32 = 0xA3;
const BLOCK_GROUP: u32 = 0xA0;
const BLOCK: u32 = 0xA1;
const BLOCK_DURATION: u32 = 0x9B;
const REFERENCE_BLOCK: u32 = 0xFB;
const CUES: u32 = 0x1C53_BB6B;
const CUE_POINT: u32 = 0xBB;
const CUE_TIME: u32 = 0xB3;
const CUE_TRACK_POSITIONS: u32 = 0xB7;
const CUE_TRACK: u32 = 0xF7;
const CUE_CLUSTER_POSITION: u32 = 0xF1;
const CHAPTERS: u32 = 0x1043_A770;
const TAGS: u32 = 0x1254_C367;
const TAG: u32 = 0x7373;
const SIMPLE_TAG: u32 = 0x67C8;
const TAG_NAME: u32 = 0x45A3;
const ATTACHMENTS: u32 = 0x1941_A469;
const VOID: u32 = 0xEC;

/// Elements read into memory whole; anything larger is a damaged file.
const MAX_ELEMENT: u64 = 1 << 30;

// ----- elements ------------------------------------------------------------

/// Goes over the elements in `data`: id, content.
fn elements(data: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    let mut rest = Bytes(data);
    std::iter::from_fn(move || {
        let (id, size) = (read_id(&mut rest).ok()?, read_size(&mut rest).ok()??);
        rest.take(usize::try_from(size).ok()?).ok().map(|body| (id, body))
    })
}

fn child(data: &[u8], id: u32) -> Option<&[u8]> {
    elements(data).find(|e| e.0 == id).map(|e| e.1)
}

fn read_id(b: &mut Bytes) -> io::Result<u32> {
    let first = *b.0.first().ok_or_else(damaged)?;
    let len = first.leading_zeros() as usize + 1;
    if len > 4 { Err(damaged()) } else { Ok(b.uint(len)? as u32) }
}

/// A size; `None` when it says it is unknown.
fn read_size(b: &mut Bytes) -> io::Result<Option<u64>> {
    let first = *b.0.first().ok_or_else(damaged)?;
    let len = first.leading_zeros() as usize + 1;
    if len > 8 {
        return Err(damaged());
    }
    let value = b.uint(len)? & ((1 << (7 * len)) - 1);
    Ok((value != (1 << (7 * len)) - 1).then_some(value))
}

fn number(data: &[u8]) -> u64 {
    data.iter().fold(0, |v, &b| v << 8 | u64::from(b))
}

fn string(data: &[u8]) -> String {
    String::from_utf8_lossy(data).trim_end_matches('\0').to_string()
}

fn put_id(out: &mut Vec<u8>, id: u32) {
    let bytes = id.to_be_bytes();
    out.extend_from_slice(&bytes[(id.leading_zeros() / 8) as usize..]);
}

fn put_size(out: &mut Vec<u8>, size: u64) {
    let len = (1..8).find(|len| size < (1 << (7 * len)) - 1).unwrap_or(8);
    let bytes = (size | 1 << (7 * len)).to_be_bytes();
    out.extend_from_slice(&bytes[8 - len..]);
}

fn put(out: &mut Vec<u8>, id: u32, body: &[u8]) {
    put_id(out, id);
    put_size(out, body.len() as u64);
    out.extend_from_slice(body);
}

fn put_number(out: &mut Vec<u8>, id: u32, value: u64) {
    let skip = (value.leading_zeros() as usize / 8).min(7);
    put(out, id, &value.to_be_bytes()[skip..]);
}

/// Reads elements off the file without loading what is skipped.
struct Reader {
    file: BufReader<File>,
    at: u64,
    end: u64,
}

struct Element {
    id: u32,
    at: u64,
    body: u64,
    /// Where it ends, unless that is unknown.
    end: Option<u64>,
}

impl Reader {
    fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let end = file.metadata()?.len();
        Ok(Self { file: BufReader::with_capacity(8 << 10, file), at: 0, end })
    }

    fn go(&mut self, to: u64) -> io::Result<()> {
        // Keeps the buffer when the place is still inside it.
        self.file.seek_relative(to as i64 - self.at as i64)?;
        self.at = to;
        Ok(())
    }

    fn read(&mut self, len: u64) -> io::Result<Vec<u8>> {
        if len > MAX_ELEMENT || self.at + len > self.end {
            return Err(damaged());
        }
        let mut data = vec![0; len as usize];
        self.file.read_exact(&mut data)?;
        self.at += len;
        Ok(data)
    }

    /// The element that starts here, or `None` at the end (or where a file that was
    /// cut off stops making sense).
    fn next(&mut self) -> io::Result<Option<Element>> {
        let left = self.end.saturating_sub(self.at).min(12);
        if left < 2 {
            return Ok(None);
        }
        let start = self.at;
        let head = self.read(left)?;
        let mut b = Bytes(&head);
        let (Ok(id), Ok(size)) = (read_id(&mut b), read_size(&mut b)) else { return Ok(None) };
        let body = start + (head.len() - b.0.len()) as u64;
        self.go(body)?;
        Ok(Some(Element { id, at: start, body, end: size.map(|s| body + s) }))
    }

    fn body(&mut self, element: &Element) -> io::Result<Vec<u8>> {
        let end = element.end.ok_or_else(damaged)?;
        self.go(element.body)?;
        self.read(end - element.body)
    }
}

// ----- reading -------------------------------------------------------------

struct Entry {
    number: u64,
    kind: Kind,
    /// Length of one packet in nanoseconds, when all are the same.
    default_duration: u64,
    text: Option<text::Format>,
    /// Bytes left off the front of every packet, or `None` when they are deflated.
    stripped: Option<Vec<u8>>,
}

pub struct Movie {
    path: PathBuf,
    /// The first element of the file, copied to clips.
    header: Vec<u8>,
    /// Where the segment's content starts: what positions in the file count from.
    base: u64,
    end: u64,
    /// Nanoseconds in a tick.
    scale: u64,
    entries: Vec<Entry>,
    encrypted: bool,
    /// (time in ticks, place) of clusters to start looking from, in order.
    index: Vec<(i64, u64)>,
    /// Whole elements copied to clips as they are, or nearly.
    segment_info: Vec<u8>,
    tracks: Vec<u8>,
    tags: Vec<u8>,
    attachments: Vec<u8>,
    pub info: Info,
}

/// A packet, still in the file.
#[derive(Clone)]
struct Packet {
    track: u64,
    /// Ticks.
    time: i64,
    duration: Option<u64>,
    key: bool,
    /// The element it is, whole: from where to where, and whether it is a simple one.
    body: (u64, u64),
    simple: bool,
    /// Its data, after the block's own header.
    data: (u64, u64),
    cluster_time: i64,
}

enum Next {
    Go,
    Stop,
}

impl Movie {
    pub fn open(path: &Path) -> io::Result<Option<Self>> {
        let mut r = Reader::open(path)?;
        let Some(first) = r.next()?.filter(|e| e.id == EBML && e.end.is_some_and(|end| end < 1 << 16)) else {
            return Ok(None);
        };
        let header = r.body(&first)?;
        if !child(&header, DOC_TYPE).is_some_and(|t| t.starts_with(b"matroska") || t.starts_with(b"webm")) {
            return Ok(None);
        }
        let segment = loop {
            match r.next()? {
                Some(e) if e.id == SEGMENT => break e,
                Some(Element { end: Some(end), .. }) => r.go(end)?,
                _ => return Err(damaged()),
            }
        };
        let base = segment.body;
        let end = segment.end.map_or(r.end, |end| end.min(r.end));
        r.end = end;
        r.go(base)?;

        let mut movie = Self {
            path: path.to_path_buf(),
            header,
            base,
            end,
            scale: 1_000_000,
            entries: Vec::new(),
            encrypted: false,
            index: Vec::new(),
            segment_info: Vec::new(),
            tracks: Vec::new(),
            tags: Vec::new(),
            attachments: Vec::new(),
            info: Info::default(),
        };
        // What comes before the packets, then what the seek head says comes after.
        let (mut cues, mut elsewhere, mut first_cluster) = (None, Vec::new(), None);
        while let Some(e) = r.next()? {
            if e.id == CLUSTER {
                first_cluster = Some(e.at);
                break;
            }
            let body = r.body(&e)?;
            if e.id == SEEK_HEAD {
                for (_, seek) in elements(&body).filter(|e| e.0 == SEEK) {
                    if let (Some(id), Some(at)) = (child(seek, SEEK_ID), child(seek, SEEK_POSITION)) {
                        elsewhere.push((number(id) as u32, base + number(at)));
                    }
                }
            }
            movie.keep(e.id, body, &mut cues);
        }
        if let Some(cluster) = first_cluster {
            for (id, at) in elsewhere {
                if at > cluster && at < end && matches!(id, CUES | TAGS | CHAPTERS | ATTACHMENTS) {
                    r.go(at)?;
                    // A seek head can be wrong; the file still plays.
                    if let Some(e) = r.next()?.filter(|e| e.id == id) {
                        if let Ok(body) = r.body(&e) {
                            movie.keep(id, body, &mut cues);
                        }
                    }
                }
            }
        }
        if movie.tracks.is_empty() {
            return Err(damaged());
        }
        movie.scale = child(&movie.segment_info, TIMESTAMP_SCALE).map_or(1_000_000, number).max(1);
        movie.read_tracks()?;
        if let Some(cues) = &cues {
            movie.read_cues(cues);
        }
        if movie.index.is_empty() {
            if let Some(cluster) = first_cluster {
                movie.find_clusters(&mut r, cluster)?;
            }
        }
        let duration = match child(&movie.segment_info, DURATION) {
            Some(d) if d.len() == 4 => f64::from(f32::from_be_bytes(d.try_into().unwrap())),
            Some(d) if d.len() == 8 => f64::from_be_bytes(d.try_into().unwrap()),
            _ => movie.measure()? as f64,
        };
        movie.info.duration = duration * movie.scale as f64 / 1e9;
        Ok(Some(movie))
    }

    fn keep(&mut self, id: u32, body: Vec<u8>, cues: &mut Option<Vec<u8>>) {
        match id {
            INFO => self.segment_info = body,
            TRACKS => self.tracks = body,
            TAGS => self.tags = body,
            ATTACHMENTS => {
                self.info.attachments = true;
                self.attachments = body;
            }
            CHAPTERS => self.info.chapters = true,
            CUES => *cues = Some(body),
            _ => {}
        }
    }

    fn read_tracks(&mut self) -> io::Result<()> {
        for (_, entry) in elements(&self.tracks).filter(|e| e.0 == TRACK_ENTRY) {
            let kind = match child(entry, TRACK_TYPE).map(number) {
                Some(1) => Kind::Video,
                Some(2) => Kind::Audio,
                Some(0x11) => Kind::Subtitle,
                _ => Kind::Other,
            };
            let codec = child(entry, CODEC_ID).map(string).unwrap_or_default();
            let mut text = match codec.as_str() {
                "S_TEXT/UTF8" | "S_TEXT/ASCII" | "S_TEXT/WEBVTT" => Some(text::Format::Tagged),
                "S_TEXT/ASS" | "S_TEXT/SSA" | "S_ASS" | "S_SSA" => Some(text::Format::Ass),
                _ => None,
            };
            let mut stripped = Some(Vec::new());
            for (id, encoding) in child(entry, CONTENT_ENCODINGS).into_iter().flat_map(elements) {
                if id != CONTENT_ENCODING {
                    continue;
                }
                self.encrypted |= child(encoding, CONTENT_ENCRYPTION).is_some();
                if let Some(compression) = child(encoding, CONTENT_COMPRESSION) {
                    match child(compression, CONTENT_COMP_ALGO).map_or(0, number) {
                        0 => stripped = None,
                        3 => stripped = child(compression, CONTENT_COMP_SETTINGS).map(<[u8]>::to_vec),
                        _ => text = None,
                    }
                }
            }
            let transfer = child(entry, VIDEO).and_then(|v| child(v, COLOUR)).and_then(|c| child(c, TRANSFER));
            self.info.tracks.push(Track {
                kind,
                name: child(entry, NAME).map(string).filter(|n| !n.is_empty()),
                language: child(entry, LANGUAGE_BCP47)
                    .or_else(|| child(entry, LANGUAGE))
                    .map(string)
                    .filter(|l| !l.is_empty() && l != "und"),
                text,
                channels: child(entry, AUDIO).and_then(|a| child(a, CHANNELS)).map_or(1, number) as u32,
                hdr: transfer.is_some_and(|t| matches!(number(t), 16 | 18)),
                turn: 0,
            });
            self.entries.push(Entry {
                number: child(entry, TRACK_NUMBER).map(number).ok_or_else(damaged)?,
                kind,
                default_duration: child(entry, DEFAULT_DURATION).map_or(0, number),
                text,
                stripped,
            });
        }
        Ok(())
    }

    fn read_cues(&mut self, cues: &[u8]) {
        let video = self.entries.iter().find(|e| e.kind == Kind::Video).map(|e| e.number);
        for (_, point) in elements(cues).filter(|e| e.0 == CUE_POINT) {
            let Some(time) = child(point, CUE_TIME).map(number) else { continue };
            for (_, place) in elements(point).filter(|e| e.0 == CUE_TRACK_POSITIONS) {
                let wanted = video.is_none() || child(place, CUE_TRACK).map(number) == video;
                if let Some(at) = child(place, CUE_CLUSTER_POSITION).map(number).filter(|_| wanted) {
                    self.index.push((time as i64, self.base + at));
                }
            }
        }
        self.index.sort_unstable();
        self.index.dedup_by_key(|i| i.1);
    }

    /// Indexes a file without cues by going from cluster to cluster.
    fn find_clusters(&mut self, r: &mut Reader, first: u64) -> io::Result<()> {
        r.go(first)?;
        let mut cluster = None;
        while let Some(e) = r.next()? {
            match e.id {
                CLUSTER => {
                    cluster = Some((e.at, e.end));
                    // On to its time, one of the first things in it.
                    continue;
                }
                TIMESTAMP => {
                    let time = number(&r.body(&e)?) as i64;
                    if let Some((at, end)) = cluster.take() {
                        self.index.push((time, at));
                        if let Some(end) = end.filter(|&end| end <= r.end) {
                            r.go(end)?;
                            continue;
                        }
                    }
                }
                _ => {}
            }
            match e.end.filter(|&end| end <= r.end) {
                Some(end) => r.go(end)?,
                None => break,
            }
        }
        Ok(())
    }

    /// When the last packet ends, in ticks, for files that don't say.
    fn measure(&self) -> io::Result<i64> {
        let mut last = 0;
        if let Some(&(_, at)) = self.index.last() {
            self.walk(at, &mut |_, p| {
                last = last.max(p.time + self.length(p).max(1));
                Ok(Next::Go)
            })?;
        }
        Ok(last)
    }

    /// Length of a packet in ticks, 0 when nothing says.
    fn length(&self, packet: &Packet) -> i64 {
        let entry = self.entries.iter().find(|e| e.number == packet.track);
        packet.duration.map_or_else(|| entry.map_or(0, |e| (e.default_duration / self.scale) as i64), |d| d as i64)
    }

    /// Goes over the packets from the cluster at `from` on.
    fn walk(&self, from: u64, each: &mut dyn FnMut(&mut Reader, &Packet) -> io::Result<Next>) -> io::Result<()> {
        let mut r = Reader::open(&self.path)?;
        r.end = self.end;
        r.go(from)?;
        let mut cluster_time = 0;
        while let Some(e) = r.next()? {
            // Clusters are walked into; what else lies between them is skipped.
            let after = match (e.id, e.end) {
                (CLUSTER, _) => continue,
                (_, Some(end)) if end <= r.end => end,
                // Cut off in the middle of a packet: what came before still counts.
                _ => return Ok(()),
            };
            match e.id {
                TIMESTAMP => cluster_time = number(&r.body(&e)?) as i64,
                SIMPLE_BLOCK | BLOCK_GROUP => {
                    if let Some(packet) = read_packet(&mut r, &e, after, cluster_time)? {
                        if let Next::Stop = each(&mut r, &packet)? {
                            return Ok(());
                        }
                    }
                }
                _ => {}
            }
            r.go(after)?;
        }
        Ok(())
    }

    fn ticks(&self, seconds: f64) -> i64 {
        (seconds * 1e9 / self.scale as f64).round() as i64
    }

    fn seconds(&self, ticks: i64) -> f64 {
        ticks as f64 * self.scale as f64 / 1e9
    }

    fn main_video(&self) -> Option<u64> {
        self.entries.iter().find(|e| e.kind == Kind::Video).map(|e| e.number)
    }

    /// The last indexed cluster at or before a time.
    fn cluster_before(&self, time: i64) -> usize {
        self.index.partition_point(|i| i.0 <= time).saturating_sub(1)
    }

    /// Ticks of the keyframe at or before `start`, or of the first one.
    fn keyframe(&self, start: f64) -> io::Result<Option<i64>> {
        // A mark set on a frame may be a hair off after going through seconds.
        let Some(video) = self.main_video() else { return Ok(Some(self.ticks(start))) };
        let wanted = self.ticks(start + 0.001);
        let mut entry = self.cluster_before(wanted);
        loop {
            let Some(&(_, at)) = self.index.get(entry) else { return Ok(None) };
            let mut found = None;
            self.walk(at, &mut |_, p| {
                if p.track == video && p.key && (p.time <= wanted || found.is_none() && entry == 0) {
                    found = Some(p.time);
                }
                let past = p.cluster_time > wanted || p.track == video && p.key && p.time > wanted;
                Ok(if past && (found.is_some() || entry > 0) { Next::Stop } else { Next::Go })
            })?;
            if found.is_some() || entry == 0 {
                return Ok(found);
            }
            entry -= 1;
        }
    }

    pub fn fast_start(&self, start: f64) -> Result<f64, String> {
        if self.encrypted {
            return Err("This file is copy-protected.".into());
        }
        match self.keyframe(start) {
            Ok(Some(time)) => Ok(self.seconds(time).max(0.0)),
            Ok(None) => Err("This video has no keyframes to start from.".into()),
            Err(_) => Err("This file is damaged or incomplete.".into()),
        }
    }

    pub fn video_rate(&self, start: f64, end: f64) -> Option<f64> {
        let video = self.main_video()?;
        let (from, until) = (self.ticks(start), self.ticks(end));
        let &(_, at) = self.index.get(self.cluster_before(from))?;
        let mut bytes = 0;
        self.walk(at, &mut |_, p| {
            if p.track == video && p.time >= from && p.time < until {
                bytes += p.data.1 - p.data.0;
            }
            Ok(if p.cluster_time > until { Next::Stop } else { Next::Go })
        })
        .ok()?;
        (bytes > 0).then(|| bytes as f64 * 8.0 / (end - start))
    }

    /// Goes over the last cluster to its end, which has to be where the file says.
    pub fn verify(&self) -> io::Result<()> {
        let &(_, at) = self.index.last().ok_or_else(damaged)?;
        let mut packets = 0;
        self.walk(at, &mut |r, p| {
            packets += 1;
            r.fetch(p)?;
            Ok(Next::Go)
        })?;
        if packets == 0 { Err(damaged()) } else { Ok(()) }
    }

    // ----- subtitles -------------------------------------------------------

    /// Reads a text track. Its lines are spread over the whole file, so what is
    /// shown from `from` on comes first, and what came before after that. Packets of
    /// other tracks come as empty lines, so a long silence can be interrupted too.
    pub fn subtitles(&self, index: usize, from: f64, each: &mut dyn FnMut(Cue) -> bool) -> io::Result<()> {
        let Some(entry) = self.entries.iter().filter(|e| e.kind == Kind::Subtitle).nth(index) else { return Ok(()) };
        let Some(format) = entry.text else { return Ok(()) };
        // A line that is still up at `from` may have started a while before.
        let middle = self.cluster_before(self.ticks(from - 10.0));
        let Some(&(_, middle)) = self.index.get(middle) else { return Ok(()) };
        let first = self.index[0].1;
        let mut stopped = false;
        for (start, end) in [(middle, u64::MAX), (first, middle)] {
            if stopped || start >= end {
                break;
            }
            self.walk(start, &mut |r, p| {
                if p.body.0 >= end {
                    return Ok(Next::Stop);
                }
                let now = self.seconds(p.time);
                let mut cue = Cue { start: now, end: now, text: "".into() };
                if p.track == entry.number {
                    r.go(p.data.0)?;
                    let data = unpack(r.read(p.data.1 - p.data.0)?, entry.stripped.as_deref());
                    // A line that doesn't say how long it lasts stays for a few seconds.
                    let length = Some(self.length(p)).filter(|&l| l > 0).unwrap_or(self.ticks(4.0));
                    cue.text = text::packet(format, &data).into();
                    cue.end = self.seconds(p.time + length);
                }
                stopped = !each(cue);
                Ok(if stopped { Next::Stop } else { Next::Go })
            })?;
        }
        Ok(())
    }

    // ----- cutting ---------------------------------------------------------

    pub fn cut(&self, dest: &Path, (start, end): (f64, f64), watch: &Watch) -> Result<(f64, f64), Error> {
        let real = self.fast_start(start).map_err(Error::Failed)?;
        let (zero, until) = (self.ticks(real), self.ticks(end));
        let video = self.main_video();
        let mut out = Output::create(dest, self)?;

        // Lines of subtitles may have started a while before the clip does.
        let from = self.cluster_before(zero - self.ticks(30.0));
        let from = self.index.get(from).ok_or_else(|| Error::new("There is nothing in that part of the file."))?.1;
        let mut stopped = None;
        // Tracks that have had the keyframe they start on.
        let mut running: Vec<u64> = Vec::new();
        // Frames past the end that an earlier-shown one coming later may lean on.
        let mut held: Vec<(Packet, Vec<u8>)> = Vec::new();
        let mut video_done = video.is_none();
        let mut last = zero;
        self.walk(from, &mut |r, p| {
            let done = (p.time - zero) as f64 / (until - zero).max(1) as f64;
            if let Err(err) = watch.step(done) {
                stopped = Some(err);
                return Ok(Next::Stop);
            }
            // Tracks are not perfectly in step in the file, so go on a little.
            if video_done && p.cluster_time > until + self.ticks(2.0) {
                return Ok(Next::Stop);
            }
            let Some(entry) = self.entries.iter().find(|e| e.number == p.track) else { return Ok(Next::Go) };
            let main = Some(p.track) == video;
            let length = self.length(p);
            if p.time < zero {
                // Only a line still showing at the start goes in, from the start.
                if entry.kind == Kind::Subtitle && p.time + length > zero && !p.simple {
                    let body = r.fetch(p)?;
                    let left = (p.time + length).min(until) - zero;
                    out.add(p, &body, 0, Some(left as u64), false)?;
                }
                return Ok(Next::Go);
            }
            if entry.kind == Kind::Video && !running.contains(&p.track) {
                if !p.key {
                    return Ok(Next::Go);
                }
                running.push(p.track);
            }
            if main && !video_done {
                if p.time >= until {
                    video_done = p.key || held.len() >= 32;
                    if !video_done {
                        held.push((p.clone(), r.fetch(p)?));
                    }
                    return Ok(Next::Go);
                }
                for (packet, body) in held.drain(..) {
                    out.add(&packet, &body, packet.time - zero, packet.duration, false)?;
                }
            }
            if p.time >= until {
                return Ok(Next::Go);
            }
            let body = r.fetch(p)?;
            let length = if entry.kind == Kind::Subtitle { Some((until - p.time).min(length.max(1)) as u64) } else { None };
            out.add(p, &body, p.time - zero, length.filter(|_| p.duration.is_some()).or(p.duration), main && p.key)?;
            if entry.kind != Kind::Subtitle {
                last = last.max((p.time + self.length(p).max(1)).min(until));
            }
            Ok(Next::Go)
        })?;
        if let Some(err) = stopped {
            return Err(err);
        }
        if last <= zero {
            return Err(Error::new("There is nothing in that part of the file."));
        }
        out.finish((last - zero) as f64)?;
        Ok((real, self.seconds(last)))
    }
}

impl Reader {
    /// The whole element a packet is.
    fn fetch(&mut self, packet: &Packet) -> io::Result<Vec<u8>> {
        self.go(packet.body.0)?;
        self.read(packet.body.1 - packet.body.0)
    }
}

fn unpack(data: Vec<u8>, stripped: Option<&[u8]>) -> Vec<u8> {
    match stripped {
        Some([]) => data,
        Some(front) => [front, &data].concat(),
        None => miniz_oxide::inflate::decompress_to_vec_zlib(&data).unwrap_or_default(),
    }
}

fn read_packet(r: &mut Reader, e: &Element, end: u64, cluster_time: i64) -> io::Result<Option<Packet>> {
    let (mut block, mut duration, mut leans) = (None, None, false);
    if e.id == SIMPLE_BLOCK {
        block = Some((e.body, end));
    } else {
        while r.at < end {
            let Some(inner) = r.next()? else { break };
            let Some(inner_end) = inner.end.filter(|&i| i <= end) else { return Ok(None) };
            match inner.id {
                BLOCK => block = Some((inner.body, inner_end)),
                BLOCK_DURATION => duration = Some(number(&r.body(&inner)?)),
                REFERENCE_BLOCK => leans = true,
                _ => {}
            }
            r.go(inner_end)?;
        }
    }
    let Some((at, block_end)) = block else { return Ok(None) };
    r.go(at)?;
    let head = r.read((block_end - at).min(12))?;
    let mut b = Bytes(&head);
    let (Ok(Some(track)), Ok(time), Ok(flags)) = (read_size(&mut b), b.u16(), b.u8()) else { return Ok(None) };
    Ok(Some(Packet {
        track,
        time: cluster_time + i64::from(time as i16),
        duration,
        key: if e.id == SIMPLE_BLOCK { flags & 0x80 != 0 } else { !leans },
        body: (e.body, end),
        simple: e.id == SIMPLE_BLOCK,
        data: (at + (head.len() - b.0.len()) as u64, block_end),
        cluster_time,
    }))
}

// ----- writing -------------------------------------------------------------

/// A clip being written.
struct Output {
    file: BufWriter<File>,
    at: u64,
    base: u64,
    /// Where the places to fill in at the end are.
    segment_size: u64,
    duration: u64,
    cues_position: u64,
    cluster: Vec<u8>,
    cluster_time: Option<i64>,
    cues: Vec<(i64, u64)>,
    cue_track: u64,
}

impl Output {
    fn create(dest: &Path, movie: &Movie) -> io::Result<Self> {
        let mut head = Vec::new();
        put(&mut head, EBML, &movie.header);
        put_id(&mut head, SEGMENT);
        let segment_size = head.len() as u64;
        head.extend_from_slice(&[0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
        let base = head.len() as u64;

        let mut info = Vec::new();
        for (id, body) in elements(&movie.segment_info) {
            // What names this file, or the files before and after it, isn't true of a clip.
            if !matches!(id, DURATION | 0x73A4 | 0x3C_B923 | 0x3E_B923 | 0x3C_83AB | 0x3E_83BB | 0x7384 | 0x4444 | 0xBF) {
                put(&mut info, id, body);
            }
        }
        put(&mut info, DURATION, &0f64.to_be_bytes());
        let mut parts = vec![(INFO, info), (TRACKS, movie.tracks.clone())];
        if !movie.attachments.is_empty() {
            parts.push((ATTACHMENTS, movie.attachments.clone()));
        }
        let tags = lasting_tags(&movie.tags);
        if !tags.is_empty() {
            parts.push((TAGS, tags));
        }

        // The seek head comes first, with room for where the cues will be.
        let seek = |id: u32, at: u64| {
            let mut entry = Vec::new();
            put(&mut entry, SEEK_ID, &id.to_be_bytes());
            put(&mut entry, SEEK_POSITION, &at.to_be_bytes());
            let mut out = Vec::new();
            put(&mut out, SEEK, &entry);
            out
        };
        let mut seeks = Vec::new();
        (0..=parts.len()).for_each(|_| seeks.extend(seek(CUES, 0)));
        let mut sized = Vec::new();
        put(&mut sized, SEEK_HEAD, &seeks);
        seeks.clear();
        let mut at = sized.len() as u64;
        let mut body = Vec::new();
        for (id, part) in &parts {
            seeks.extend(seek(*id, at));
            let before = body.len();
            put(&mut body, *id, part);
            at += (body.len() - before) as u64;
        }
        seeks.extend(seek(CUES, 0));
        put(&mut head, SEEK_HEAD, &seeks);
        let cues_position = head.len() as u64 - 8;
        // The duration is the last thing in the info, which is the first part.
        let mut first = Vec::new();
        put(&mut first, INFO, &parts[0].1);
        let duration = head.len() as u64 + first.len() as u64 - 8;
        head.extend_from_slice(&body);

        let mut file = BufWriter::with_capacity(1 << 20, File::create(dest)?);
        file.write_all(&head)?;
        Ok(Self {
            file,
            at: head.len() as u64,
            base,
            segment_size,
            duration,
            cues_position,
            cluster: Vec::new(),
            cluster_time: None,
            cues: Vec::new(),
            cue_track: movie.main_video().or(movie.entries.first().map(|e| e.number)).unwrap_or(1),
        })
    }

    /// Adds a packet at `time`. A new cluster starts at every keyframe of the
    /// picture (`landmark`), which is where players seek to.
    fn add(&mut self, p: &Packet, body: &[u8], time: i64, duration: Option<u64>, landmark: bool) -> io::Result<()> {
        let full = self.cluster_time.is_none_or(|start| {
            landmark || self.cluster.len() > 4 << 20 || !(-30_000..30_000).contains(&(time - start))
        });
        if full {
            self.flush()?;
            self.cluster_time = Some(time.max(0));
            self.cues.push((time.max(0), self.at - self.base));
            put_number(&mut self.cluster, TIMESTAMP, time.max(0) as u64);
        }
        let relative = ((time - self.cluster_time.unwrap_or(0)) as i16).to_be_bytes();
        let moved = |block: &[u8]| {
            let mut block = block.to_vec();
            let at = block.first().map_or(0, |b| b.leading_zeros() as usize + 1);
            if let Some(field) = block.get_mut(at..at + 2) {
                field.copy_from_slice(&relative);
            }
            block
        };
        if p.simple {
            put(&mut self.cluster, SIMPLE_BLOCK, &moved(body));
        } else {
            let mut group = Vec::new();
            for (id, content) in elements(body) {
                match id {
                    BLOCK => put(&mut group, id, &moved(content)),
                    BLOCK_DURATION => {}
                    _ => put(&mut group, id, content),
                }
            }
            if let Some(duration) = duration {
                put_number(&mut group, BLOCK_DURATION, duration);
            }
            put(&mut self.cluster, BLOCK_GROUP, &group);
        }
        Ok(())
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.at += data.len() as u64;
        self.file.write_all(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.cluster.is_empty() {
            return Ok(());
        }
        let body = std::mem::take(&mut self.cluster);
        let mut head = Vec::new();
        put_id(&mut head, CLUSTER);
        put_size(&mut head, body.len() as u64);
        self.write(&head)?;
        self.write(&body)
    }

    fn finish(mut self, duration: f64) -> io::Result<()> {
        self.flush()?;
        let mut cues = Vec::new();
        for &(time, at) in &self.cues {
            let mut place = Vec::new();
            put_number(&mut place, CUE_TRACK, self.cue_track);
            put_number(&mut place, CUE_CLUSTER_POSITION, at);
            let mut point = Vec::new();
            put_number(&mut point, CUE_TIME, time as u64);
            put(&mut point, CUE_TRACK_POSITIONS, &place);
            put(&mut cues, CUE_POINT, &point);
        }
        let cues_at = self.at - self.base;
        let mut out = Vec::new();
        put(&mut out, CUES, &cues);
        self.write(&out)?;
        let size = self.at - self.base;
        for (at, bytes) in [
            (self.segment_size, (size | 1 << 56).to_be_bytes()),
            (self.cues_position, cues_at.to_be_bytes()),
            (self.duration, duration.to_be_bytes()),
        ] {
            self.file.seek(SeekFrom::Start(at))?;
            self.file.write_all(&bytes)?;
        }
        self.file.flush()
    }
}

/// The tags without the statistics some programs add (length, bit rate, number of
/// frames), which would be wrong for a clip.
fn lasting_tags(tags: &[u8]) -> Vec<u8> {
    let stale = |name: &str| {
        ["BPS", "DURATION", "NUMBER_OF_FRAMES", "NUMBER_OF_BYTES", "_STATISTICS"].iter().any(|s| name.starts_with(s))
    };
    let mut out = Vec::new();
    for (id, tag) in elements(tags).filter(|e| e.0 != VOID && e.0 != 0xBF) {
        if id != TAG {
            put(&mut out, id, tag);
            continue;
        }
        let (mut kept, mut any) = (Vec::new(), false);
        for (id, part) in elements(tag) {
            if id == SIMPLE_TAG && child(part, TAG_NAME).map(string).is_some_and(|n| stale(&n)) {
                continue;
            }
            any |= id == SIMPLE_TAG;
            put(&mut kept, id, part);
        }
        if any {
            put(&mut out, TAG, &kept);
        }
    }
    out
}

/// Writes the test files (see [`super::sample`]).
#[cfg(test)]
pub mod testing {
    use super::super::sample::{self, AAC_SETTINGS, FPS, FRAMES, GOP, HEIGHT, Spec, WIDTH};
    use super::*;

    fn element(id: u32, parts: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        put(&mut out, id, &parts.concat());
        out
    }

    fn num(id: u32, value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        put_number(&mut out, id, value);
        out
    }

    fn txt(id: u32, value: &str) -> Vec<u8> {
        element(id, &[value.as_bytes().to_vec()])
    }

    pub fn file(spec: &Spec) -> Vec<u8> {
        let mut out = element(EBML, &[
            num(0x4286, 1), num(0x42F7, 1), num(0x42F2, 4), num(0x42F3, 8), txt(DOC_TYPE, "matroska"), num(0x4287, 4), num(0x4285, 2),
        ]);
        let mut tracks = Vec::new();
        // (time in ms, order in the cluster, element)
        let mut packets: Vec<(u32, usize, Vec<u8>)> = Vec::new();
        let block = |track: usize, time: u32, flags: u8, data: &[u8]| {
            // Blocks count from the start of their cluster, one a second.
            [&[0x80 | track as u8][..], &((time % 1000) as i16).to_be_bytes(), &[flags], data].concat()
        };
        let mut number = 0;
        if !spec.sound_only {
            number += 1;
            let video = element(VIDEO, &[num(0xB0, WIDTH as u64), num(0xBA, HEIGHT as u64)]);
            tracks.push(element(TRACK_ENTRY, &[
                num(TRACK_NUMBER, 1), num(0x73C5, 1), num(TRACK_TYPE, 1), txt(CODEC_ID, "V_MPEG4/ISO/AVC"),
                num(DEFAULT_DURATION, 1_000_000_000 / FPS as u64), video, element(0x63A2, &[sample::avcc()]),
            ]));
            for n in 0..FRAMES {
                let time = (n as f64 * 1000.0 / FPS as f64).round() as u32;
                let flags = if n % GOP == 0 { 0x80 } else { 0 };
                packets.push((time, 0, element(SIMPLE_BLOCK, &[block(1, time, flags, &sample::frame(n))])));
            }
        }
        for sound in &spec.sounds {
            number += 1;
            let audio = element(AUDIO, &[element(0xB5, &[48_000f32.to_be_bytes().to_vec()]), num(CHANNELS, 1)]);
            tracks.push(element(TRACK_ENTRY, &[
                num(TRACK_NUMBER, number as u64), num(0x73C5, number as u64), num(TRACK_TYPE, 2), txt(CODEC_ID, "A_AAC"),
                txt(LANGUAGE, sound.language), txt(NAME, sound.name), audio, element(0x63A2, &[AAC_SETTINGS.to_vec()]),
            ]));
            for (n, packet) in sample::packets(sound.adts).into_iter().enumerate() {
                let time = (n as f64 * 1024.0 / 48.0).round() as u32;
                if time < 5000 {
                    packets.push((time, number, element(SIMPLE_BLOCK, &[block(number, time, 0x80, packet)])));
                }
            }
        }
        for lines in &spec.subtitles {
            number += 1;
            let pictures = lines.cues.iter().all(|c| c.2.is_empty());
            tracks.push(element(TRACK_ENTRY, &[
                num(TRACK_NUMBER, number as u64), num(0x73C5, number as u64), num(TRACK_TYPE, 0x11),
                txt(CODEC_ID, if pictures { "S_HDMV/PGS" } else { "S_TEXT/UTF8" }),
                txt(LANGUAGE, lines.language), txt(NAME, lines.name),
            ]));
            for &(start, end, text) in &lines.cues {
                let group = [element(BLOCK, &[block(number, start, 0, text.as_bytes())]), num(BLOCK_DURATION, u64::from(end - start))];
                packets.push((start, number, element(BLOCK_GROUP, &group)));
            }
        }
        packets.sort_by_key(|p| (p.0, p.1));
        let info = [num(TIMESTAMP_SCALE, 1_000_000), txt(0x4D80, "Reel"), txt(0x5741, "Reel"),
            element(DURATION, &[(FRAMES as f64 * 1000.0 / FPS as f64).to_be_bytes().to_vec()])];
        let mut segment = [element(INFO, &info), element(TRACKS, &tracks)].concat();
        for second in 0..5 {
            let blocks: Vec<Vec<u8>> =
                packets.iter().filter(|p| p.0 / 1000 == second).map(|p| p.2.clone()).collect();
            segment.extend(element(CLUSTER, &[num(TIMESTAMP, u64::from(second) * 1000), blocks.concat()]));
        }
        put(&mut out, SEGMENT, &segment);
        out
    }
}
