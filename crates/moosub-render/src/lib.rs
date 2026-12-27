//! Subtitle rendering for moosub: libass behind the core's
//! [`SubtitleRenderer`](moosub_core::media::subtitle_render::SubtitleRenderer)
//! and [`TextMeasurer`](moosub_core::autobreak::TextMeasurer); the
//! images it draws painted onto frames or packed for the GPU; text as
//! outlines for scripts; and where a frontend wants its video.
//!
//! This is the FFI crate: `unsafe` is allowed here (and only here and in
//! the memory tests' allocator and heap statistics), each block with a
//! `SAFETY` comment, all of it in [`libass`] and the terminal size ioctl
//! in [`video_targets`]. The rest is safe Rust over those.

#![expect(
    unsafe_code,
    reason = "the libass bindings and the terminal size ioctl are FFI"
)]

// pins the workspace's dependency features: see its Cargo.toml
use moosub_hack as _;

pub mod atlas;
pub mod blend;
pub mod fonts;
pub mod libass;
pub mod measure;
pub mod outlines;
pub mod renderer;
pub mod video_targets;
