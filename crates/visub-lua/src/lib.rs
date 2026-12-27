//! Lua for visub: the scripts a document carries in its `[scripts]`
//! section (port of `bubblesub2/scripting.py`).
//!
//! Core keeps what needs no engine: the trust store, a postprocess
//! call's parsing, the tag helpers and the on-disk cache. This crate
//! holds the Lua state (vendored Lua 5.4 through mlua), so core stays
//! free of C.

mod engine;
mod line;
pub mod reach;
pub mod runner;

pub use engine::{Engine, TIME_LIMIT};
pub use runner::{LintInput, LintProblem, RunnerHost, ScriptEvent, ScriptRunner};
