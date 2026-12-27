//! `FfmpegSpans` against the ffmpeg CLI run as Python runs it
//! (`bubblesub2/media/video_frames.py`'s `_decode`): the same frames,
//! byte for byte.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use moosub_core::media::span_frames::{SpanDecoder, SpanRequest};
use moosub_ffmpeg::FfmpegSpans;

/// A second and a half of 10-bit 4:2:0 HEVC at 24000/1001 fps with
/// B-frames and an open GOP, as the Mako videos are.
#[rustfmt::skip]
fn hevc() -> Option<PathBuf> {
    common::media(
        "span-hevc.mkv",
        &[
            "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=24000/1001:duration=1.5",
            "-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le",
            "-x265-params", "log-level=error:keyint=12:open-gop=1:bframes=3",
        ],
    )
}

/// What Python's `read_frames` gives for `request`: the pixels of the
/// frames its ffmpeg command line writes, less those `showinfo` puts
/// outside the span (the command line writes one past its end).
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "a test clip's times are small"
)]
fn cli(request: &SpanRequest) -> Vec<u8> {
    let mut filters = Vec::new();
    if let Some([x, y, width, height]) = request.crop {
        filters.push(format!("crop={width}:{height}:{x}:{y}"));
    }
    let scale = request.size.map_or_else(
        || "scale=".to_owned(),
        |[width, height]| format!("scale={width}:{height}:flags=fast_bilinear:"),
    );
    filters.push(format!(
        "{scale}in_color_matrix={}:in_range=tv",
        request.matrix
    ));
    filters.push("format=rgb24".to_owned());
    filters.push("showinfo".to_owned());
    let output = Command::new("ffmpeg")
        .args(["-hide_banner", "-nostats", "-copyts", "-ss"])
        .arg(format!("{:.3}", request.start as f64 / 1000.0))
        .arg("-to")
        .arg(format!("{:.3}", request.end as f64 / 1000.0))
        .arg("-i")
        .arg(&request.video)
        .args([
            "-an",
            "-sn",
            "-vf",
            &filters.join(","),
            "-f",
            "rawvideo",
            "-",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = String::from_utf8_lossy(&output.stderr);
    let times = log.split("pts_time:").skip(1).map(|rest| {
        let number: String = rest
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        (number.parse::<f64>().unwrap() * 1000.0).round() as i64
    });
    let frame = output.stdout.len() / log.matches("pts_time:").count();
    output
        .stdout
        .chunks_exact(frame)
        .zip(times)
        .filter(|&(_, t)| request.start <= t && t < request.end)
        .flat_map(|(pixels, _)| pixels.to_vec())
        .collect()
}

fn request(video: &Path, start: i64, end: i64) -> SpanRequest {
    SpanRequest {
        video: video.to_owned(),
        start,
        end,
        crop: None,
        size: Some([120, 90]),
        matrix: "bt709",
    }
}

fn same_as_cli(request: &SpanRequest) {
    let span = FfmpegSpans.decode(request, &|| false).unwrap();
    let expected = cli(request);
    assert!(span.count() > 0);
    assert_eq!(span.pixels().len(), expected.len(), "{request:?}");
    assert!(
        span.pixels() == expected.as_slice(),
        "{request:?}: pixels differ"
    );
}

#[test]
fn a_scaled_span_is_the_clis() {
    let Some(video) = hevc() else { return };
    same_as_cli(&request(&video, 210, 900));
}

#[test]
fn a_cropped_span_is_the_clis() {
    let Some(video) = hevc() else { return };
    let mut request = request(&video, 500, 800);
    request.crop = Some([40, 30, 200, 150]);
    same_as_cli(&request);
    request.size = None;
    same_as_cli(&request);
}

#[test]
fn the_times_are_the_frames_shown_in_the_span() {
    let Some(video) = hevc() else { return };
    let span = FfmpegSpans
        .decode(&request(&video, 210, 420), &|| false)
        .unwrap();
    // frames at k * 1001 / 24 ms, rounded by the mkv's 1 ms timestamps
    assert_eq!(span.times(), &[250, 292, 334, 375, 417]);
    assert_eq!((span.width(), span.height()), (120, 90));
}

#[test]
fn a_stop_ends_the_decode() {
    let Some(video) = hevc() else { return };
    let error = FfmpegSpans
        .decode(&request(&video, 0, 1000), &|| true)
        .unwrap_err();
    assert!(error.contains("out of time"), "{error}");
}

#[test]
fn a_file_without_video_is_an_error() {
    let Some(audio) = common::media(
        "span-audio.mka",
        &["-f", "lavfi", "-i", "sine=duration=1", "-c:a", "flac"],
    ) else {
        return;
    };
    let error = FfmpegSpans
        .decode(&request(&audio, 0, 500), &|| false)
        .unwrap_err();
    assert!(error.contains("no video stream"), "{error}");
}
