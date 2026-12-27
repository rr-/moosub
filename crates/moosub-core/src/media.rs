//! Port of `bubblesub2/media/`: the media logic that needs no backend.
//!
//! moosub-core decodes nothing itself. The ffmpeg + libass backend lives
//! in its own crate and plugs in through the traits in `backend`; what
//! is here is the logic around it, tested against the fake backend in
//! the crate's test support.

pub mod audio;
pub mod backend;
pub mod bin_cache;
pub mod host;
pub mod managers;
pub mod npz;
pub mod playback;
pub mod preview;
pub mod preview_subs;
pub mod scene_changes;
pub mod span_frames;
pub mod spectrogram;
pub mod subtitle_render;
pub mod video_aspect;
pub mod video_band;
pub mod video_crop;
pub mod video_frame;
