//! Memory budgets for subtitle rendering (round "render").
//!
//! Drawing a steady frame (libass's images packed into the GPU atlas and
//! painted onto an RGBA and a YUV frame) allocates nothing on the Rust
//! side once the buffers have grown, and reloading the same track over
//! and over leaves libass's own heap where it was. Each budget sits at
//! or a little above the number measured when it was written (noted
//! beside it).

#[path = "../../moosub-core/tests/memory/common.rs"]
mod common;
mod support;

use std::fmt::Write;
use std::sync::Mutex;

use moosub_core::media::subtitle_render::{RenderSize, SubtitleRenderer};
use moosub_core::media::video_frame::{ColorInfo, FrameLayout, FramePool};
use moosub_render::atlas::Atlas;
use moosub_render::blend::{RgbaTarget, blend_rgba, blend_yuv};
use moosub_render::renderer::AssRenderer;

use support::{pinned_fonts, script};

install!();

/// The C heap's statistics are the whole process's: the tests here take
/// turns, so one's allocations don't land in another's numbers.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const SIZE: RenderSize = RenderSize {
    frame: (1280, 720),
    storage: (1280, 720),
};

fn track() -> String {
    let mut events = String::new();
    for i in 0..20 {
        let _ = writeln!(
            events,
            "Dialogue: 0,0:00:00.00,0:00:10.00,Default,,0,0,0,,{{\\pos(640,{})}}Line {i}, \
             a little longer than one word",
            40 + i * 30
        );
    }
    script(&events)
}

#[test]
fn a_steady_frame_reuses_every_buffer() {
    let _turn = ONE_AT_A_TIME.lock();
    let Some(fonts) = pinned_fonts("memory-steady") else {
        return;
    };
    let mut renderer = AssRenderer::new(fonts, SIZE).unwrap();
    renderer.load_track(&track()).unwrap();
    let (width, height) = SIZE.frame;
    let mut rgba = vec![0_u8; width as usize * height as usize * 4];
    let pool = FramePool::new(1);
    let layout = FrameLayout {
        width,
        height,
        bits: 8,
        chroma_shift: (1, 1),
    };
    let mut yuv = pool.frame(layout, ColorInfo::default(), 0, 0);
    let mut atlas = Atlas::default();
    let mut draw = |time_ms| {
        atlas.begin(width);
        let mut target = RgbaTarget {
            data: &mut rgba,
            width,
            height,
            stride: width as usize * 4,
        };
        renderer.render(time_ms, &mut |image| {
            atlas.add(image);
            blend_rgba(&mut target, image);
            blend_yuv(&mut yuv, image);
        });
        atlas.finish();
    };
    // two frames that differ, so every buffer has grown to the larger
    draw(1000);
    draw(1010);
    let ((), usage) = common::measure(|| draw(1020));
    assert_eq!(usage.allocations, 0, "{usage:?}"); // measured: 0
}

#[test]
fn reloading_the_same_track_does_not_leak() {
    let _turn = ONE_AT_A_TIME.lock();
    let Some(fonts) = pinned_fonts("memory-reload") else {
        return;
    };
    let mut renderer = AssRenderer::new(fonts, SIZE).unwrap();
    let text = track();
    let mut reload = || {
        renderer.load_track(&text).unwrap();
        renderer.render(1000, &mut |_| {});
    };
    // libass's caches (fonts, outlines, bitmaps) fill over the first few
    // dozen loads (2.6 MiB over loads 5 to 55) and then stay put
    for _ in 0..50 {
        reload();
    }
    let before = c_heap_in_use();
    let ((), usage) = common::measure(|| {
        for _ in 0..50 {
            reload();
        }
    });
    let grown = c_heap_in_use().saturating_sub(before);
    assert_eq!(usage.retained, 0, "{usage:?}"); // measured: 0
    // 50 leaked tracks of 20 events would be several hundred KiB
    assert!(grown < 64 * 1024, "the C heap grew by {grown} bytes"); // measured: 0
}

/// Bytes the C allocator (libass's) has handed out and not had back.
#[expect(unsafe_code, reason = "glibc's heap statistics are FFI")]
fn c_heap_in_use() -> usize {
    // SAFETY: mallinfo2 takes nothing and returns its statistics by value.
    let info = unsafe { libc::mallinfo2() };
    info.uordblks + info.hblkhd
}
