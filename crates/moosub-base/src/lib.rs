//! moosub's leaf utilities: events, configuration, paths, workers and
//! watching files, with nothing of the editor in them.

// pins the workspace's dependency features: see its Cargo.toml
use moosub_hack as _;

pub mod command_line;
pub mod config;
pub mod debounce;
pub mod event_hook;
pub mod file_watch;
#[doc(hidden)]
pub mod temp_dir;
pub mod thread_priority;
pub mod worker;
