//! moosub's media backend: ffmpeg (through `ffmpeg-next`) for decoding
//! and probing, cpal for audio out. It implements the traits in
//! [`moosub_core::media::backend`], which the core's fake backend
//! implements for its tests, so the core itself links no C.
//!
//! Python's original decodes with ffms2 and plays with mpv; this crate
//! matches their behaviour (frame times, seek accuracy, the mono `f32`
//! downmix), not their libraries.

// pins the workspace's dependency features: see its Cargo.toml
use moosub_hack as _;

mod audio;
mod demux;
mod index;
mod output;
pub mod player;
pub mod probe;
mod source;
mod span;
mod video;
mod warm;

pub use output::audio_devices;
pub use player::{AudioOutput, FfmpegPlayer, PlayerOptions, Waker};
pub use source::{FfmpegBackend, FfmpegSource, OpenedSource};
pub use span::FfmpegSpans;
pub use warm::DEFAULT_CACHE_MIB;
