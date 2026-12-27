//! Port of the backend-free parts of `bubblesub2/media/audio.py`: which
//! sample frames a time window covers and the downmix to mono that
//! `Ffms2AudioMetadataLoader._load_mono_f32` does, for a backend to call
//! from [`MediaSource::decode_audio`](crate::media::backend::MediaSource::decode_audio),
//! and the messages `AudioSession` shows when audio can't be loaded.

use std::ops::Range;
use std::path::Path;

use crate::media::backend::{AudioFormat, MediaError};

/// The sample frames `start_ms..end_ms` covers in a stream of `format`,
/// as Python works them out: `int(ms * rate / 1000)` (truncated), the
/// start at least 0, the end at least the start and at most the stream's
/// last frame. Empty when nothing is left.
pub fn frame_range(format: &AudioFormat, start_ms: i64, end_ms: i64) -> Range<u64> {
    let rate = i128::from(format.sample_rate);
    // i128 holds ms * rate for any i64 ms; division truncates toward zero
    // as Python's int() of the float quotient does
    let frame = |ms: i64| i128::from(ms) * rate / 1000;
    let start = frame(start_ms).max(0);
    let end = frame(end_ms).max(start);
    let total = i128::from(format.sample_count);
    let end = end.min(total.max(start));
    let to_u64 = |value: i128| u64::try_from(value).unwrap_or(u64::MAX);
    to_u64(start)..to_u64(end)
}

/// Append `interleaved` (`channels` samples a frame) to `out` as mono,
/// each frame the mean of its channels; mono input is copied as is. A
/// trailing partial frame is dropped.
pub fn downmix(interleaved: &[f32], channels: u32, out: &mut Vec<f32>) {
    let channels = channels.max(1) as usize;
    if channels == 1 {
        out.extend_from_slice(interleaved);
        return;
    }
    #[expect(clippy::cast_precision_loss, reason = "a channel count is small")]
    let scale = 1.0 / channels as f32;
    out.extend(
        interleaved
            .chunks_exact(channels)
            .map(|frame| frame.iter().sum::<f32>() * scale),
    );
}

/// What `AudioSession` shows when `path`'s audio could not be loaded.
pub fn load_error(path: &Path, error: &MediaError) -> String {
    match error {
        MediaError::NotFound(_) => format!("Audio not found: {}", path.display()),
        MediaError::Unavailable(why) => why.clone(),
        MediaError::Decode(why) => format!("Failed to load audio metadata: {why}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMAT: AudioFormat = AudioFormat {
        sample_rate: 44_100,
        channel_count: 2,
        sample_count: 44_100 * 10,
        min_time_ms: 0,
        max_time_ms: 10_000,
    };

    #[test]
    fn a_window_truncates_its_frames_and_stops_at_the_end() {
        assert_eq!(frame_range(&FORMAT, 1000, 2000), 44_100..88_200);
        // 1 ms is 44.1 frames: truncated
        assert_eq!(frame_range(&FORMAT, 1, 3), 44..132);
        assert_eq!(frame_range(&FORMAT, -500, 10), 0..441);
        assert_eq!(frame_range(&FORMAT, 9500, 12_000), 418_950..441_000);
    }

    #[test]
    fn an_empty_or_reversed_window_has_no_frames() {
        assert!(frame_range(&FORMAT, 2000, 1000).is_empty());
        assert!(frame_range(&FORMAT, 12_000, 13_000).is_empty());
        assert!(frame_range(&FORMAT, 5, 5).is_empty());
    }

    #[test]
    fn channels_are_averaged_into_the_callers_buffer() {
        let mut out = vec![9.0];
        downmix(&[1.0, 0.0, 0.5, 0.5, -1.0, 1.0, 0.25], 2, &mut out);
        assert_eq!(out, [9.0, 0.5, 0.5, 0.0]);
        downmix(&[0.1, 0.2], 1, &mut out);
        assert_eq!(out[4..], [0.1, 0.2]);
    }

    #[test]
    fn load_errors_read_as_pythons() {
        let path = Path::new("/v/ep.mkv");
        let missing = MediaError::NotFound("/v/ep.mkv".to_owned());
        assert_eq!(load_error(path, &missing), "Audio not found: /v/ep.mkv");
        let track = MediaError::Unavailable("No audio track 3 (the file has 1)".to_owned());
        assert_eq!(
            load_error(path, &track),
            "No audio track 3 (the file has 1)"
        );
    }
}
