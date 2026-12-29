//! Times and speeds as text.

pub fn format_rate(rate: f64) -> String {
    let text = format!("{rate:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    format!("{text}×")
}

/// Like [`format_time`] with hundredths, for clip marks: `m:ss.cc`.
fn format_precise(seconds: f64, reference: f64) -> String {
    let hundredths = if seconds.is_finite() { (seconds.max(0.0) * 100.0).round() as u64 } else { 0 };
    format!("{}.{:02}", format_time((hundredths / 100) as f64, reference), hundredths % 100)
}

/// A time no later than the end of the file. The engine can report a position
/// a hair past the stated length (an audio track that runs longer), which
/// would read a frame past the end: `0:20:01 / 0:20:00`.
pub fn at_most(seconds: f64, duration: f64) -> f64 {
    if duration.is_finite() && duration > 0.0 { seconds.min(duration) } else { seconds }
}

/// A time to the frame: `m:ss:ff` (`h:mm:ss:ff` past an hour), where `ff`
/// counts frames into the second. Without a frame rate, hundredths (`m:ss.cc`).
pub fn format_exact(seconds: f64, reference: f64, fps: f64) -> String {
    if !(fps.is_finite() && fps > 0.0) {
        return format_precise(seconds, reference);
    }
    let seconds = if seconds.is_finite() { seconds.max(0.0) } else { 0.0 };
    // A position a hair before a frame's start (float error) counts as that frame.
    let frame = (seconds * fps + 1e-4).floor();
    let whole = (frame / fps + 1e-9).floor();
    // The first frame that starts in this second; with 29.97 fps the seconds don't all start on whole frames.
    let into = (frame - (whole * fps - 1e-6).ceil()).max(0.0) as u64;
    let width = if fps > 100.0 { 3 } else { 2 };
    format!("{}:{into:0width$}", format_time(whole, reference))
}

/// `m:ss`, or `h:mm:ss` when the reference duration is an hour or longer.
pub fn format_time(seconds: f64, reference: f64) -> String {
    let total = if seconds.is_finite() { seconds.max(0.0) as u64 } else { 0 };
    let (h, m, s) = (total / 3600, (total / 60) % 60, total % 60);
    if reference >= 3600.0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{}:{s:02}", total / 60)
    }
}

/// How much is left, in words: "1 h 12 min left", "42 min left".
pub fn format_left(seconds: f64) -> String {
    let minutes = (seconds.max(0.0) / 60.0).round() as u64;
    match (minutes / 60, minutes % 60) {
        (0, 0) => "Under a minute left".into(),
        (0, m) => format!("{m} min left"),
        (h, 0) => format!("{h} h left"),
        (h, m) => format!("{h} h {m} min left"),
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui exports its own `test` attribute, which would shadow the std one.
    use super::{at_most, format_exact, format_left, format_precise};

    #[test]
    fn what_is_left() {
        let said = [20.0, 45.0, 2520.0, 3599.0, 4320.0].map(format_left);
        assert_eq!(said, ["Under a minute left", "1 min left", "42 min left", "1 h left", "1 h 12 min left"]);
    }

    #[test]
    fn times_to_the_frame() {
        assert_eq!(format_exact(12.2, 60.0, 25.0), "0:12:05");
        assert_eq!(format_exact(0.04 * 3.0, 60.0, 25.0), "0:00:03", "float error doesn't drop a frame");
        assert_eq!(format_exact(3725.5, 4000.0, 30.0), "1:02:05:15");
        // 29.97: frame 29 is the last of second 0, frame 30 the first of second 1.
        let ntsc = 30000.0 / 1001.0;
        assert_eq!(format_exact(29.0 / ntsc, 60.0, ntsc), "0:00:29");
        assert_eq!(format_exact(30.0 / ntsc, 60.0, ntsc), "0:01:00");
        assert_eq!(format_exact(1.5, 60.0, 0.0), "0:01.50", "no frame rate: hundredths");
        // At the end the position can run past the stated length; it reads as the length.
        assert_eq!(format_exact(at_most(20.04, 20.02), 20.02, 30.0), format_exact(20.02, 20.02, 30.0));
        assert_eq!(at_most(5.0, 0.0), 5.0, "no length yet: left alone");
    }

    #[test]
    fn precise_times() {
        assert_eq!(format_precise(3.5, 20.0), "0:03.50");
        assert_eq!(format_precise(62.999, 120.0), "1:03.00");
        assert_eq!(format_precise(3725.25, 4000.0), "1:02:05.25");
        assert_eq!(format_precise(-1.0, 10.0), "0:00.00");
    }

}
