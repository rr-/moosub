//! Port of bubblesub2/timeparse.py: the one time syntax ex commands share.
//!
//! Absolute: `1:02.5`, `0:01:02.345`, `62.5` (seconds), `300ms`, `1.5s`.
//! Relative (a leading sign): `+300ms`, `-1.2s`, `+1:00`, `-62.5`.
//! Frames, by the video's own frame times (so VFR counts real frames):
//! `+4f`, `-1f` move by whole frames, `120f` is when frame 120 shows.
//!
//! Differences from Python: the regexes are hand-written parsers (ASCII
//! digits only, where Python's `\d` also takes other scripts' digits), and
//! rounding is half-to-even like Python's `round`. `argparse` types become
//! `FromStr`: [`TimeArg`] is `time_arg_type`, [`AbsoluteTime`] is
//! `absolute_time_type`.

use crate::pytext::repr;
use std::fmt;
use std::str::FromStr;

/// A time in frames, with no video to count frames by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoFrameTimesError;

impl fmt::Display for NoFrameTimesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("times in frames need a video")
    }
}

impl std::error::Error for NoFrameTimesError {}

/// What was wrong with a time argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeParseError(String);

impl fmt::Display for TimeParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TimeParseError {}

/// `ms` is a position when absolute, an offset (signed) when relative;
/// when `frames` is set it counts frames instead and `ms` is 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeArg {
    pub ms: i64,
    pub relative: bool,
    pub frames: Option<i64>,
}

impl TimeArg {
    pub const fn new(ms: i64, relative: bool) -> Self {
        Self {
            ms,
            relative,
            frames: None,
        }
    }

    pub const fn in_frames(frames: i64, relative: bool) -> Self {
        Self {
            ms: 0,
            relative,
            frames: Some(frames),
        }
    }

    /// The time this means, relative to `current_ms`; times in frames
    /// need `frame_times` (when each frame shows, sorted) and fail with
    /// [`NoFrameTimesError`] without them.
    pub fn resolve(&self, current_ms: i64, frame_times: &[i64]) -> Result<i64, NoFrameTimesError> {
        let Some(frames) = self.frames else {
            return Ok(if self.relative {
                (current_ms + self.ms).max(0)
            } else {
                self.ms
            });
        };
        let Some(last) = frame_times.len().checked_sub(1) else {
            return Err(NoFrameTimesError);
        };
        if !self.relative {
            let at = usize::try_from(frames).unwrap_or(0);
            return Ok(frame_times[at.min(last)]);
        }
        // keep where in its frame `current_ms` is: move by whole frames
        let here = frame_times
            .partition_point(|&t| t <= current_ms)
            .saturating_sub(1);
        #[expect(
            clippy::cast_possible_wrap,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "frame indices fit in i64 and the clamp keeps the result in 0..=last"
        )]
        let target = (here as i64 + frames).clamp(0, last as i64) as usize;
        Ok((current_ms + frame_times[target] - frame_times[here]).max(0))
    }
}

/// Splits off the leading ASCII digits.
fn split_digits(text: &str) -> (&str, &str) {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    text.split_at(end)
}

/// `\d+(\.\d+)?` or, when `lone_fraction`, also `\.\d+`: the whole text.
fn is_decimal(text: &str, lone_fraction: bool) -> bool {
    let (int, rest) = split_digits(text);
    if int.is_empty() && !lone_fraction {
        return false;
    }
    match rest.strip_prefix('.') {
        None => !int.is_empty() && rest.is_empty(),
        Some(fraction) => {
            let (digits, tail) = split_digits(fraction);
            !digits.is_empty() && tail.is_empty()
        }
    }
}

fn is_integer(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// Round half to even, like Python's `round`.
#[expect(
    clippy::cast_possible_truncation,
    reason = "parsed times are far inside i64 and `as` saturates"
)]
fn to_ms(seconds_times_1000: f64) -> i64 {
    seconds_times_1000.round_ties_even() as i64
}

fn magnitude_ms(text: &str) -> Option<i64> {
    // clock: `[H:]M:S[.fff]`
    if text.contains(':') {
        let parts: Vec<&str> = text.split(':').collect();
        let (seconds, whole) = parts.split_last()?;
        if !(1..=2).contains(&whole.len())
            || !whole.iter().all(|part| is_integer(part))
            || !is_decimal(seconds, false)
        {
            return None;
        }
        let number = |part: &str| part.parse::<f64>().ok();
        let (hours, minutes) = match whole {
            [minutes] => (0.0, number(minutes)?),
            [hours, minutes] => (number(hours)?, number(minutes)?),
            _ => return None,
        };
        let total = hours * 3600.0 + minutes * 60.0;
        return Some(to_ms((total + number(seconds)?) * 1000.0));
    }
    // `1.5`, `.5`, `300ms`, `1.5s`
    let (number, scale) = if let Some(value) = text.strip_suffix("ms") {
        (value, 1.0)
    } else {
        (text.strip_suffix('s').unwrap_or(text), 1000.0)
    };
    if !is_decimal(number, true) {
        return None;
    }
    Some(to_ms(number.parse::<f64>().ok()? * scale))
}

/// Parse a time, absolute or (with a leading `+`/`-`) relative.
pub fn parse_time_arg(text: &str) -> Result<TimeArg, TimeParseError> {
    let invalid = || TimeParseError(format!("invalid time {}", repr(text)));
    let stripped = text.trim();
    let (sign, body) = match stripped.chars().next() {
        Some(sign @ ('+' | '-')) => (Some(sign), &stripped[1..]),
        _ => (None, stripped),
    };
    let relative = sign.is_some();
    if let Some(count) = body.strip_suffix('f').filter(|count| is_integer(count)) {
        let count: i64 = count.parse().map_err(|_| invalid())?;
        let frames = if sign == Some('-') { -count } else { count };
        return Ok(TimeArg::in_frames(frames, relative));
    }
    let magnitude = magnitude_ms(body).ok_or_else(invalid)?;
    let ms = if sign == Some('-') {
        -magnitude
    } else {
        magnitude
    };
    Ok(TimeArg::new(ms, relative))
}

/// Like [`parse_time_arg`] but a sign is an error.
pub fn parse_absolute_time(text: &str) -> Result<i64, TimeParseError> {
    let arg = parse_time_arg(text)?;
    if arg.relative {
        return Err(TimeParseError(format!(
            "expected an absolute time, got {text:?}"
        )));
    }
    Ok(arg.ms)
}

impl FromStr for TimeArg {
    type Err = TimeParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        parse_time_arg(text)
    }
}

/// An absolute time in milliseconds, for argument parsers that must
/// refuse a sign.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbsoluteTime(pub i64);

impl FromStr for AbsoluteTime {
    type Err = TimeParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        parse_absolute_time(text).map(Self)
    }
}

/// `H:MM:SS.mmm`.
pub fn format_time(ms: i64) -> String {
    let sign = if ms < 0 { "-" } else { "" };
    let ms = ms.unsigned_abs();
    let (seconds, millis) = (ms / 1000, ms % 1000);
    let (minutes, seconds) = (seconds / 60, seconds % 60);
    let (hours, minutes) = (minutes / 60, minutes % 60);
    format!("{sign}{hours}:{minutes:02}:{seconds:02}.{millis:03}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_time_arg_table() {
        let cases = [
            ("1:02.5", TimeArg::new(62500, false)),
            ("0:01:02.345", TimeArg::new(62345, false)),
            ("1:00:00", TimeArg::new(3_600_000, false)),
            ("62.5", TimeArg::new(62500, false)),
            ("62", TimeArg::new(62000, false)),
            ("300ms", TimeArg::new(300, false)),
            ("1.5s", TimeArg::new(1500, false)),
            ("+300ms", TimeArg::new(300, true)),
            ("-1.2s", TimeArg::new(-1200, true)),
            ("+1:00", TimeArg::new(60000, true)),
            ("-0:00:01.5", TimeArg::new(-1500, true)),
            ("+4f", TimeArg::in_frames(4, true)),
            ("-1f", TimeArg::in_frames(-1, true)),
            ("120f", TimeArg::in_frames(120, false)),
            (".5", TimeArg::new(500, false)),
            ("  2s ", TimeArg::new(2000, false)),
            ("0.5ms", TimeArg::new(0, false)), // half to even, like Python
            ("1.5ms", TimeArg::new(2, false)),
        ];
        for (text, expected) in cases {
            assert_eq!(parse_time_arg(text), Ok(expected), "{text:?}");
        }
    }

    #[test]
    fn parse_time_arg_rejects() {
        for text in [
            "", "abc", "1:2:3:4", "1::2", "+", "1.2.3", "5m", "5.", "f", "1:.5",
        ] {
            assert!(parse_time_arg(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn absolute_rejects_sign() {
        assert_eq!(parse_absolute_time("1:02.5"), Ok(62500));
        assert!(parse_absolute_time("+1").is_err());
    }

    #[test]
    fn from_str_types() {
        assert_eq!("-1s".parse(), Ok(TimeArg::new(-1000, true)));
        assert_eq!("2".parse(), Ok(AbsoluteTime(2000)));
        assert!("x".parse::<TimeArg>().is_err());
        assert!("-1".parse::<AbsoluteTime>().is_err());
        assert_eq!(
            "x".parse::<TimeArg>().unwrap_err().to_string(),
            "invalid time 'x'"
        );
    }

    #[test]
    fn resolve_without_frames() {
        assert_eq!(TimeArg::new(-500, true).resolve(300, &[]), Ok(0));
        assert_eq!(TimeArg::new(100, true).resolve(300, &[]), Ok(400));
        assert_eq!(TimeArg::new(100, false).resolve(300, &[]), Ok(100));
    }

    #[test]
    fn format_time_table() {
        for (ms, expected) in [
            (3_723_456, "1:02:03.456"),
            (0, "0:00:00.000"),
            (-1500, "-0:00:01.500"),
        ] {
            assert_eq!(format_time(ms), expected);
        }
    }

    // 25 fps, then a slower stretch: frames show at 0, 40, 80, 120, 200, 280
    const FRAMES: [i64; 6] = [0, 40, 80, 120, 200, 280];

    #[test]
    fn frames_resolve_by_the_frame_times() {
        let cases = [
            // 10 ms into frame 1 stays 10 ms in
            (TimeArg::in_frames(1, true), 50, 90),
            // whole frames, however long
            (TimeArg::in_frames(2, true), 100, 220),
            (TimeArg::in_frames(-1, true), 40, 0),
            // clamped at the first frame
            (TimeArg::in_frames(-5, true), 90, 10),
            // and at the last
            (TimeArg::in_frames(9, true), 0, 280),
            (TimeArg::in_frames(3, false), 999, 120),
            (TimeArg::in_frames(99, false), 0, 280),
        ];
        for (arg, current, expected) in cases {
            assert_eq!(arg.resolve(current, &FRAMES), Ok(expected), "{arg:?}");
        }
    }

    #[test]
    fn frames_without_a_video_are_an_error() {
        assert_eq!(
            TimeArg::in_frames(1, true).resolve(100, &[]),
            Err(NoFrameTimesError)
        );
    }
}
