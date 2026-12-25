//! Subtitle text: `.srt` files, and the packets text tracks are stored in.
//!
//! Everything comes out as plain lines. Colours, fonts and positions are left
//! out on purpose: Reel draws all subtitles the same way, in the same place.

use std::sync::Arc;

/// A line (or a few) of subtitles and when it shows, in seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub text: Arc<str>,
}

/// How the packets of a text track are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// MP4 timed text: a length, the text, then styling.
    Tx3g,
    /// WebVTT in MP4: boxes.
    Wvtt,
    /// Plain text with a few HTML-like tags (SubRip and WebVTT in MKV).
    Tagged,
    /// Advanced SubStation Alpha: comma-separated fields, the last one the text.
    Ass,
}

/// The text of one packet of a track; empty when it says to show nothing.
pub fn packet(format: Format, data: &[u8]) -> String {
    match format {
        Format::Tx3g => {
            let Some((len, rest)) = data.split_first_chunk::<2>() else { return String::new() };
            let text = &rest[..rest.len().min(u16::from_be_bytes(*len) as usize)];
            tidy(&decode(text))
        }
        Format::Wvtt => tidy(&strip_tags(&vtt_boxes(data))),
        Format::Tagged => tidy(&strip_tags(&decode(data))),
        // ReadOrder, Layer, Style, Name, three margins, Effect, Text.
        Format::Ass => tidy(&ass_text(decode(data).splitn(9, ',').nth(8).unwrap_or_default())),
    }
}

/// The payload of each cue in a `wvtt` sample, one under the other.
fn vtt_boxes(mut data: &[u8]) -> String {
    let mut out = String::new();
    while let Some((head, rest)) = data.split_first_chunk::<8>() {
        let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let Some(body) = size.checked_sub(8).and_then(|len| rest.get(..len)) else { break };
        match &head[4..] {
            b"vttc" => {
                let inner = vtt_boxes(body);
                if !out.is_empty() && !inner.is_empty() {
                    out.push('\n');
                }
                out.push_str(&inner);
            }
            b"payl" => out.push_str(&decode(body)),
            _ => {}
        }
        data = &rest[size - 8..];
    }
    out
}

/// Text in whichever encoding it seems to be: UTF-8, UTF-16 with its mark, or
/// the Western European one old subtitle files are in.
pub fn decode(data: &[u8]) -> String {
    let utf16 = |data: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = data.chunks_exact(2).map(|b| unit([b[0], b[1]])).collect();
        String::from_utf16_lossy(&units)
    };
    match data {
        [0xff, 0xfe, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => match std::str::from_utf8(data) {
            Ok(text) => text.to_string(),
            Err(_) => data.iter().map(|&b| windows_1252(b)).collect(),
        },
    }
}

fn windows_1252(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘',
        '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    match byte {
        0x80..=0x9f => HIGH[(byte - 0x80) as usize],
        _ => byte as char,
    }
}

/// Removes `<i>`-style tags and `{\an8}`-style overrides, and reads the few
/// entities subtitles use. A `<` that starts no tag stays.
fn strip_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['<', '{']) {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let (tag, close) = if tail.starts_with('<') {
            (tail[1..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '/'), '>')
        } else {
            (tail[1..].starts_with('\\'), '}')
        };
        match tail.find(close).filter(|_| tag) {
            Some(end) => rest = &tail[end + 1..],
            None => {
                out.push_str(&tail[..1]);
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    for (entity, char) in [("&lt;", "<"), ("&gt;", ">"), ("&nbsp;", " "), ("&lrm;", ""), ("&rlm;", ""), ("&amp;", "&")] {
        if out.contains('&') {
            out = out.replace(entity, char);
        }
    }
    out
}

/// The words of an ASS event: `{...}` overrides removed, `\N` as a new line, and
/// nothing at all for a drawing (`\p1`), which is shapes, not words.
fn ass_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut drawing = false;
    let mut rest = text;
    while let Some((before, tail)) = rest.split_once('{') {
        if !drawing {
            out.push_str(before);
        }
        let (overrides, after) = tail.split_once('}').unwrap_or((tail, ""));
        for part in overrides.split('\\') {
            if let Some(scale) = part.strip_prefix('p').and_then(|n| n.trim().parse::<u32>().ok()) {
                drawing = scale > 0;
            }
        }
        rest = after;
    }
    if !drawing {
        out.push_str(rest);
    }
    out.replace("\\N", "\n").replace("\\n", "\n").replace("\\h", " ")
}

/// Trims every line and drops the empty ones.
fn tidy(text: &str) -> String {
    let lines: Vec<&str> =
        text.split(['\n', '\r']).map(|l| l.trim_matches(['\0', ' ', '\t'])).filter(|l| !l.is_empty()).collect();
    lines.join("\n")
}

/// Reads an `.srt` file. Cues come back in order of time; broken ones are skipped,
/// and a file without a single good one is an error.
pub fn parse_srt(data: &[u8]) -> Result<Vec<Cue>, String> {
    let text = decode(data).replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = text.lines().collect();
    let times: Vec<(usize, f64, f64)> =
        lines.iter().enumerate().filter_map(|(i, line)| srt_times(line).map(|(start, end)| (i, start, end))).collect();
    let mut cues = Vec::new();
    for (n, &(line, start, end)) in times.iter().enumerate() {
        // The text runs to the next cue's times, less that cue's number.
        let mut until = times.get(n + 1).map_or(lines.len(), |next| next.0);
        if n + 1 < times.len() && until > line + 1 && lines[until - 1].trim().parse::<u32>().is_ok() {
            until -= 1;
        }
        let body = tidy(&strip_tags(&lines[line + 1..until].join("\n")));
        if !body.is_empty() && end > start {
            cues.push(Cue { start, end, text: body.into() });
        }
    }
    if cues.is_empty() {
        return Err("no subtitles in it".into());
    }
    cues.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok(cues)
}

/// `00:01:02,345 --> 00:01:04,000`, and whatever some files put after it.
fn srt_times(line: &str) -> Option<(f64, f64)> {
    let (from, to) = line.split_once("-->")?;
    Some((srt_time(from.trim())?, srt_time(to.split_whitespace().next()?)?))
}

fn srt_time(text: &str) -> Option<f64> {
    let mut seconds = 0.0;
    let mut parts = 0;
    for part in text.split(':') {
        let part = part.trim().replace(',', ".");
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            return None;
        }
        seconds = seconds * 60.0 + part.parse::<f64>().ok()?;
        parts += 1;
    }
    (2..=3).contains(&parts).then_some(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(cues: &[Cue]) -> Vec<(f64, f64, &str)> {
        cues.iter().map(|c| (c.start, c.end, &*c.text)).collect()
    }

    #[test]
    fn reads_srt() {
        let file = "\u{feff}1\r\n00:00:01,500 --> 00:00:03,000\r\n<i>Hello</i> there\r\nsecond line\r\n\r\n\
                    2\r\n01:00:00.250 --> 01:00:01.000 X1:10 Y1:20\r\n{\\an8}Tom &amp; Jerry, 3 < 5\r\n";
        let cues = parse_srt(file.as_bytes()).unwrap();
        assert_eq!(
            shown(&cues),
            [(1.5, 3.0, "Hello there\nsecond line"), (3600.25, 3601.0, "Tom & Jerry, 3 < 5")]
        );
    }

    /// Hand-edited files miss blank lines and numbers, or have them out of order.
    #[test]
    fn reads_untidy_srt() {
        let file = "00:00:05,000 --> 00:00:06,000\nlater\n2\n00:00:01,000 --> 00:00:02,000\n1984\n\n\
                    3\nbroken --> 00:00:09,000\nlost\n4\n00:00:07,000 --> 00:00:08,000\n\n";
        assert_eq!(
            shown(&parse_srt(file.as_bytes()).unwrap()),
            [(1.0, 2.0, "1984\n3\nbroken --> 00:00:09,000\nlost"), (5.0, 6.0, "later")]
        );
        assert!(parse_srt(b"not subtitles").is_err());
        assert!(parse_srt(b"").is_err());
    }

    #[test]
    fn reads_other_encodings() {
        let utf16: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain("1\n00:00:01,0 --> 00:00:02,0\nÉté".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(&*parse_srt(&utf16).unwrap()[0].text, "Été");
        let latin = b"1\n00:00:01,0 --> 00:00:02,0\n\xc9t\xe9 \x93x\x94";
        assert_eq!(&*parse_srt(latin).unwrap()[0].text, "Été “x”");
    }

    #[test]
    fn reads_packets() {
        assert_eq!(packet(Format::Tx3g, b"\0\x05hello\0\0\0\x0cstyl"), "hello");
        assert_eq!(packet(Format::Tx3g, b"\0\0"), "");
        assert_eq!(packet(Format::Tagged, b"<font color=red>a</font>\nb"), "a\nb");
        assert_eq!(packet(Format::Ass, b"1,0,Default,,0,0,0,,{\\i1}Wait,{\\i0} what?\\NYes"), "Wait, what?\nYes");
        assert_eq!(packet(Format::Ass, b"1,0,Default,,0,0,0,,{\\p1}m 0 0 l 10 10{\\p0}"), "");
        assert_eq!(packet(Format::Wvtt, b"\0\0\0\x18vttc\0\0\0\x10payl<b>x</b>"), "x");
        assert_eq!(packet(Format::Wvtt, b"\0\0\0\x08vtte"), "");
    }
}
