//! Memory budgets for the video frames scripts read (round "lua
//! frames").
//!
//! The store keeps decoded spans up to its byte budget and drops the
//! least recently used past it, so a run over many lines holds no more
//! than the budget; finding a kept span copies none of its pixels.

use crate::common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use moosub_core::media::span_frames::{Span, SpanDecoder, SpanFrames, SpanRequest};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 180;
const FRAMES: i64 = 24;
/// One span's pixels: 24 frames of 320x180 rgb24, about 4 MiB.
const SPAN_BYTES: usize = 320 * 180 * 3 * 24;

/// Grey frames, one a frame's length apart.
struct Grey;

impl SpanDecoder for Grey {
    fn decode(&self, request: &SpanRequest, _stop: &dyn Fn() -> bool) -> Result<Span, String> {
        let times = (0..FRAMES).map(|i| request.start + i * 42).collect();
        Span::new(
            times,
            WIDTH as usize,
            HEIGHT as usize,
            vec![128; SPAN_BYTES],
        )
        .ok_or_else(|| "bad span".into())
    }
}

/// A file of the test's own: the tests run in parallel, and a shared one
/// rewritten by another test changes the metadata the store keys on.
fn video(test: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("memory-{test}.mkv"));
    fs::write(&path, b"not a real video").unwrap();
    path
}

fn request(video: &Path, start: i64) -> SpanRequest {
    SpanRequest {
        video: video.to_owned(),
        start,
        end: start + 1000,
        crop: None,
        size: Some([WIDTH, HEIGHT]),
        matrix: "bt709",
    }
}

#[test]
fn many_spans_keep_no_more_than_the_budget() {
    let video = video("many-spans");
    let budget = 3 * SPAN_BYTES;
    let frames = SpanFrames::new(Box::new(Grey), None, budget);
    let ((), usage) = common::measure(|| {
        for i in 0..12 {
            drop(frames.get(&request(&video, i * 1000), &|| false).unwrap());
        }
    });
    assert!(frames.kept_bytes() <= budget, "{}", frames.kept_bytes());
    // three spans kept; a fourth lives while it is decoded and the
    // oldest is dropped
    assert!(usage.retained <= budget + 64 * 1024, "{usage:?}");
    assert!(usage.peak <= budget + SPAN_BYTES + 64 * 1024, "{usage:?}");
}

#[test]
fn a_kept_span_is_found_without_copying_it() {
    let video = video("kept-span");
    let frames = SpanFrames::new(Box::new(Grey), None, 2 * SPAN_BYTES);
    let first = frames.get(&request(&video, 0), &|| false).unwrap();
    let (again, usage) = common::measure(|| frames.get(&request(&video, 0), &|| false).unwrap());
    assert!(Arc::ptr_eq(&first, &again));
    // the key: the path, its metadata and the digest
    assert!(usage.peak <= 16 * 1024, "{usage:?}");
}
