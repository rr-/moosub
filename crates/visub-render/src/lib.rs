//! Subtitle rendering for visub: libass behind the core's
//! [`SubtitleRenderer`](visub_core::media::subtitle_render::SubtitleRenderer)
//! and [`TextMeasurer`](visub_core::autobreak::TextMeasurer), and the
//! images it draws painted onto frames or packed for the GPU, and text
//! as outlines for scripts.
//!
//! This is the FFI crate: `unsafe` is allowed here (and only here and in
//! the counting allocator of the memory tests), each block with a
//! `SAFETY` comment, all of it in [`libass`]. The rest is safe Rust
//! over it.

#![expect(unsafe_code, reason = "the libass bindings are FFI")]

pub mod atlas;
pub mod blend;
pub mod fonts;
pub mod libass;
pub mod measure;
pub mod outlines;
pub mod renderer;
