//! The decoding half against real files: frame times, frame-accurate
//! seeks, audio windows and the downmix.

mod common;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;

use moosub_core::media::backend::{FrameFormat, MediaBackend, MediaError, MediaSource};
use moosub_core::media::video_frame::FramePool;
use moosub_ffmpeg::{FfmpegBackend, FfmpegSource};

fn open(path: &Path) -> FfmpegSource {
    FfmpegBackend.open(path).unwrap()
}

const THUMB: FrameFormat = FrameFormat {
    size: Some((32, 24)),
};

fn digest(source: &mut FfmpegSource, index: usize) -> u64 {
    let frame = source.frame(index, THUMB).unwrap();
    let mut hasher = DefaultHasher::new();
    for y in 0..frame.height {
        frame.row(y).hash(&mut hasher);
    }
    hasher.finish()
}

#[test]
fn a_clip_reports_its_frames_keyframes_and_tracks() {
    let Some(path) = common::clip() else { return };
    let source = open(&path);
    let info = source.info();
    let video = info.video.as_ref().unwrap();
    assert_eq!((video.width, video.height), (320, 240));
    assert!((video.sample_aspect - 1.0).abs() < 1e-9);
    let expected: Vec<i64> = (0..48).map(|n| (n * 1000 + 12) / 24).collect(); // n / 24 s, rounded
    assert_eq!(*video.timecodes_ms, *expected);
    assert_eq!(*video.keyframes_ms, [0, 500, 1000, 1500]);
    assert_eq!(info.audio.len(), 1);
    assert_eq!(info.audio[0].describe(), "1: aac");
    assert!(
        (1990..=2100).contains(&info.duration_ms),
        "{}",
        info.duration_ms
    );
    let format = source.audio_format(1).unwrap();
    assert_eq!((format.sample_rate, format.channel_count), (48_000, 2));
    assert!(
        (95_000..=100_000).contains(&format.sample_count),
        "{format:?}"
    );
    assert!(matches!(
        source.audio_format(2),
        Err(MediaError::Unavailable(_))
    ));
}

#[test]
fn frame_times_round_as_ffms2_and_python_do() {
    let Some(path) = common::ntsc() else { return };
    let source = open(&path);
    let video = source.info().video.as_ref().unwrap();
    // 1001/24 ms a frame: 41.708, 83.417, 125.125, ...; 500.5 rounds to even
    assert_eq!(video.timecodes_ms[..4], [0, 42, 83, 125]);
    assert_eq!(video.timecodes_ms.len(), 24);
    assert_eq!(*video.keyframes_ms, [0, 250, 500, 751]);
}

#[test]
fn seeks_land_on_the_exact_frame_in_any_order() {
    let Some(path) = common::clip() else { return };
    let mut source = open(&path);
    let in_order: Vec<u64> = (0..48).map(|index| digest(&mut source, index)).collect();
    for pair in in_order.windows(2) {
        assert_ne!(pair[0], pair[1], "every frame of the pattern differs");
    }
    let mut shuffled = open(&path);
    for index in [40, 3, 25, 24, 11, 12, 47, 0, 13, 13, 35, 1] {
        assert_eq!(
            digest(&mut shuffled, index),
            in_order[index],
            "frame {index}"
        );
    }
}

#[test]
fn a_frame_is_rgb_at_the_size_asked_or_its_own() {
    let Some(path) = common::clip() else { return };
    let mut source = open(&path);
    let frame = source.frame(5, FrameFormat { size: None }).unwrap();
    assert_eq!((frame.width, frame.height), (320, 240));
    assert!(frame.stride >= 320 * 3);
    assert_eq!(frame.row(239).len(), 960);
    let small = source.frame(5, THUMB).unwrap();
    assert_eq!((small.width, small.height), (32, 24));
    assert!(source.frame(48, THUMB).is_err());
}

#[test]
fn a_playback_frame_keeps_the_decoded_planes() {
    let Some(path) = common::clip() else { return };
    let mut source = open(&path);
    let pool = FramePool::new(2);
    let frame = source.video_frame(24, &pool).unwrap();
    assert_eq!(frame.pts_ms, 1000);
    assert_eq!((frame.layout.width, frame.layout.bits), (320, 8));
    assert_eq!(frame.layout.chroma_shift, (1, 1));
    assert_eq!(frame.planes[0].data.len(), 320 * 240);
    assert_eq!(frame.planes[1].data.len(), 160 * 120);
}

#[test]
fn audio_windows_are_sample_exact_and_append() {
    let Some(path) = common::ramp() else { return };
    let mut source = open(&path);
    let format = source.audio_format(1).unwrap();
    assert_eq!((format.sample_rate, format.channel_count), (8000, 1));
    assert_eq!(format.sample_count, 24_000);
    // 16-bit PCM keeps its integer scale, as ffms2 gave it to Python
    let expected = |n: usize| f32::from(u8::try_from(n % 100).unwrap()) / 200.0 * 32_768.0;
    let mut out = vec![9.0];
    source.decode_audio(1, 1000..2000, &mut out).unwrap();
    assert_eq!(out.len(), 1 + 8000);
    assert!(
        (out[0] - 9.0).abs() < f32::EPSILON,
        "what was there is kept"
    );
    for (at, sample) in out[1..].iter().enumerate() {
        assert!(
            (sample - expected(8000 + at)).abs() <= 1.0,
            "sample {at}: {sample}"
        );
    }
    // backwards, then past the end
    out.clear();
    source.decode_audio(1, 125..250, &mut out).unwrap();
    assert_eq!(out.len(), 1000);
    assert!((out[0] - expected(1000)).abs() <= 1.0);
    out.clear();
    source.decode_audio(1, 2900..4000, &mut out).unwrap();
    assert_eq!(out.len(), 800);
    assert!((out[0] - expected(23_200)).abs() <= 1.0);
    out.clear();
    source.decode_audio(1, 5000..6000, &mut out).unwrap();
    assert!(out.is_empty());
}

#[test]
fn stereo_is_downmixed_to_the_mean_of_its_channels() {
    let Some(path) = common::stereo() else { return };
    let mut source = open(&path);
    let mut out = Vec::new();
    source.decode_audio(1, 0..500, &mut out).unwrap();
    assert_eq!(out.len(), 4000);
    // 0.375 of full scale, in 16-bit PCM's integer scale
    assert!(out.iter().all(|sample| (sample - 12_288.0).abs() <= 1.0));
}

#[test]
fn compressed_audio_decodes_in_order_without_gaps() {
    let Some(path) = common::clip() else { return };
    let mut source = open(&path);
    let mut whole = Vec::new();
    source.decode_audio(1, 0..1500, &mut whole).unwrap();
    assert_eq!(whole.len(), 72_000);
    let mut pieces = Vec::new();
    let mut fresh = open(&path);
    for start in (0..1500).step_by(100) {
        fresh
            .decode_audio(1, start..start + 100, &mut pieces)
            .unwrap();
    }
    assert_eq!(pieces.len(), whole.len());
    let peak = whole[48_000..]
        .iter()
        .fold(0.0_f32, |peak, s| peak.max(s.abs()));
    // ffmpeg's astats measures -20.8 dB on the encoded sine
    assert!((0.085..0.095).contains(&peak), "{peak}");
    assert!(pieces.iter().zip(&whole).all(|(a, b)| (a - b).abs() < 1e-4));
}

#[test]
fn a_missing_or_broken_file_does_not_open() {
    let missing = Path::new(env!("CARGO_TARGET_TMPDIR")).join("nothing here.mkv");
    let error = FfmpegBackend.open(&missing).unwrap_err();
    assert!(matches!(error, MediaError::NotFound(_)), "{error:?}");
    let junk = Path::new(env!("CARGO_TARGET_TMPDIR")).join("junk.mkv");
    std::fs::write(&junk, b"not a video").unwrap();
    assert!(matches!(
        FfmpegBackend.open(&junk),
        Err(MediaError::Decode(_))
    ));
}
