//! What `moosub` and the GUI share: the [`App`], the editor opened with
//! the user's plugins, the problems engine, ffmpeg media and libass
//! measuring (see [`app`]), and the `moosub` command line (see [`cli`]).

pub mod app;
mod bench;
mod checks;
pub mod cli;
mod gui;
mod lua_api_docs;
mod measure;
mod media;
mod plugins;
pub mod run;

pub use crate::app::{App, Options, SceneCuts};
