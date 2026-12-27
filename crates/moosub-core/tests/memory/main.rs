//! Memory budgets for moosub-core, one module a round or area.
//!
//! One test binary for all of them (one link, one allocator); the
//! counters are per thread, so the modules' tests run in parallel.

mod common;
mod fixtures;

install!();

mod cmd;
mod cmd_document;
mod cmd_field;
mod cmd_field_motion;
mod cmd_field_prep;
mod cmd_grid;
mod cmd_grid_motion;
mod cmd_media;
mod cmd_style;
mod cmd_timing;
mod formats;
mod harness;
mod headless;
mod media;
mod model;
mod problems;
mod problems2;
mod settings;
mod span_frames;
mod sync;
mod undo;
