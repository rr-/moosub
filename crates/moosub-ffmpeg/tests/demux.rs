//! Reading packets keeps no more than the packet at hand. ffmpeg's
//! buffers are its own allocations, which the counting allocator of the
//! memory tests does not see, so this watches the process's resident
//! size instead; it is the only test in its binary, so nothing else
//! moves that number while it runs.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use moosub_core::media::video_frame::FramePool;
use moosub_ffmpeg::FfmpegSource;

/// A second of uncompressed 640x480 picture at 12 fps: every packet is a
/// whole 450 KiB frame, 5.4 MiB a pass.
#[rustfmt::skip]
fn raw() -> Option<PathBuf> {
    common::media(
        "raw.nut",
        &[
            "-f", "lavfi", "-i", "testsrc2=size=640x480:rate=12:duration=1",
            "-c:v", "rawvideo", "-pix_fmt", "yuv420p",
        ],
    )
}

/// The process's resident size in KiB, from `/proc/self/status`.
fn resident_kib() -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// How much the resident size grows over `times` runs of `each`, after
/// 3 runs that fill ffmpeg's and the pools' buffers.
fn growth_kib(times: usize, mut each: impl FnMut()) -> u64 {
    for _ in 0..3 {
        each();
    }
    let before = resident_kib().unwrap();
    for _ in 0..times {
        each();
    }
    resident_kib().unwrap().saturating_sub(before)
}

/// Copies of `path` under other names: the index cache tells files apart
/// by path, and keeps 2, so opening 3 in turn indexes each every time.
fn copies(path: &Path) -> Vec<PathBuf> {
    (0..3)
        .map(|n| {
            let copy = path.with_file_name(format!("raw-{n}.nut"));
            if !copy.exists() {
                fs::copy(path, &copy).unwrap();
            }
            copy
        })
        .collect()
}

#[test]
fn reading_a_file_over_and_over_keeps_no_packets() {
    let Some(path) = raw() else { return };
    if resident_kib().is_none() {
        eprintln!("skipped: no /proc/self/status");
        return;
    }
    // the index pass, which reads every packet of the file on open
    let files = copies(&path);
    let mut next = files.iter().cycle();
    let grown = growth_kib(15, || {
        FfmpegSource::open(next.next().unwrap()).unwrap();
    });
    // a reused packet that kept its buffers grew 81 MiB here
    assert!(grown < 16 * 1024, "opening grew {grown} KiB");
    // a decoder's reads
    let mut source = FfmpegSource::open(&path).unwrap();
    let pool = FramePool::new(2);
    let grown = growth_kib(20, || {
        for index in 0..12 {
            source.video_frame(index, &pool).unwrap();
        }
    });
    // a reused packet that kept its buffers grew 108 MiB here
    assert!(grown < 16 * 1024, "decoding grew {grown} KiB");
}
