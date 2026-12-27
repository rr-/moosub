//! moosub's editor core: documents, formats, commands and the headless
//! session, with no UI and no media backend of its own.

// pins the workspace's dependency features: see its Cargo.toml
use moosub_hack as _;

pub mod app_setup;
pub mod ass;
pub mod autobreak;
pub mod bsub_format;
pub mod burned;
pub mod changes;
pub mod clipboard;
pub mod cmd;
pub mod command_line;
pub mod config;
pub mod debounce;
pub mod demo;
pub mod disk_merge;
pub mod disk_sync;
pub mod document;
pub mod editor;
pub mod event_hook;
pub mod export;
pub mod field_edit;
pub mod file_watch;
pub mod furigana;
pub mod furigana_dict;
pub mod headless;
pub mod history_persistence;
pub mod include_snap;
pub mod includes;
pub mod input;
pub mod jobs;
pub mod karaoke;
pub mod keymap;
pub mod list_popup;
pub mod media;
pub mod media_entries;
pub mod metadata_page;
pub mod overlay;
pub mod palette;
pub mod playback_follow;
pub mod problems;
pub mod progress;
pub mod pytext;
pub mod recovery;
pub mod script_cache;
pub mod scripting;
pub mod services;
pub mod session;
pub mod settings;
pub mod spellcheck;
pub mod state;
pub mod style_edit;
pub mod subtitle_files;
pub mod theme;
pub mod timeparse;
pub mod undo;
pub mod usage_log;
pub mod view_memory;
pub mod viewport_sync;
pub mod worker;

#[cfg(test)]
mod test_support;
