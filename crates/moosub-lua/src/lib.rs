//! Lua for moosub: the scripts a document carries in its `[scripts]`
//! section (port of `bubblesub2/scripting.py`) and the user's plugins
//! (port of `bubblesub2/plugins.py` and `bubblesub2/api.py`).
//!
//! Core keeps what needs no engine: the trust store, a postprocess
//! call's parsing, the tag helpers and the on-disk cache. This crate
//! holds the Lua state (vendored Lua 5.4 through mlua), so core stays
//! free of C.

// pins the workspace's dependency features: see its Cargo.toml
use moosub_hack as _;

pub mod api;
mod color;
mod engine;
mod frames;
mod furigana;
mod line;
mod outline;
pub mod plugins;
pub mod previewing;
pub mod reach;
pub mod runner;

pub use engine::{Engine, TIME_LIMIT};
pub use outline::Fonts;
pub use plugins::Plugins;
pub use previewing::Background;
pub use runner::{LintInput, LintProblem, RunnerHost, ScriptEvent, ScriptRunner};
