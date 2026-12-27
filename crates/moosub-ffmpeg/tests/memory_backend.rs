//! Memory budgets for the ffmpeg backend (round "backend").
//!
//! These live here rather than in moosub-core's `tests/memory/` modules
//! because core has no ffmpeg dependency. A steady decode of a 1080p
//! stream into pooled playback frames reuses the pool's planes: what it
//! allocates per frame is the frame's small `Arc`. Each budget sits at or
//! a little above the number measured when it was written (noted beside
//! it). Only Rust's allocator is counted; ffmpeg's own buffers are its
//! business and are reused by its frame pools.

mod common;

use std::collections::VecDeque;

use moosub_core::media::video_frame::FramePool;
use moosub_ffmpeg::FfmpegSource;

install!();

#[test]
fn a_steady_1080p_decode_reuses_its_planes() {
    let Some(path) = common::hd() else { return };
    let mut source = FfmpegSource::open(&path).unwrap();
    // a decode queue of 8 frames ahead, as the player keeps
    let pool = FramePool::new(8);
    let mut queue = VecDeque::with_capacity(8);
    let mut turn = |source: &mut FfmpegSource, index| {
        if queue.len() == 8 {
            queue.pop_front();
        }
        queue.push_back(source.video_frame(index, &pool).unwrap());
    };
    for index in 0..10 {
        turn(&mut source, index);
    }
    let ((), usage) = common::alloc::measure(|| {
        for index in 10..24 {
            turn(&mut source, index);
        }
    });
    let frame = &queue[queue.len() - 1];
    assert_eq!((frame.layout.width, frame.layout.height), (1920, 1080));
    // one small Arc per frame; the 3 MB of planes are reused
    assert_eq!(usage.allocations, 14, "{usage:?}"); // measured 14
    assert!(usage.peak < 4096, "{usage:?}"); // measured 0
    assert_eq!(usage.retained, 0, "{usage:?}"); // measured 0
}
