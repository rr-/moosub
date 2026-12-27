//! What `visub` and the GUI share: the editor opened with the user's
//! plugins, the problems engine, ffmpeg media and libass measuring (see
//! [`setup`]).

mod checks;
mod measure;
mod media;
mod plugins;
pub mod setup;
