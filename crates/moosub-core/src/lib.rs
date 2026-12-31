//! moosub's editor core: documents, formats, commands and the headless
//! session, with no UI and no media backend of its own.

// pins the workspace's dependency features: see its Cargo.toml
use moosub_hack as _;

pub mod app_setup;
pub mod bindings_doc;
pub use moosub_document::burned;
pub use moosub_formats::ass;
pub use moosub_formats::autobreak;
pub use moosub_formats::bsub_format;
pub mod changes;
pub use moosub_document::registers;
pub mod cmd;
pub use moosub_base::command_line;
pub use moosub_base::config;
pub use moosub_base::debounce;
pub use moosub_document::disk_merge;
pub mod disk_sync;
pub use moosub_document::document;
pub mod editor;
pub use moosub_base::event_hook;
pub mod export;
#[cfg(any(feature = "furigana", feature = "update"))]
mod fetch;
pub mod field_edit;
pub use moosub_base::file_watch;
pub use moosub_text::furigana;
pub mod furigana_dict;
pub mod headless;
pub use moosub_settings::history_persistence;
pub mod include_snap;
pub use moosub_formats::includes;
pub mod input;
pub mod jobs;
pub mod jumps;
pub use moosub_text::karaoke;
pub mod key_observer;
pub mod keymap;
pub mod list_popup;
pub mod marks;
pub mod media;
pub use moosub_document::media_entries;
pub mod merged_edit;
pub mod metadata_page;
pub mod overlap_check;
pub mod overlay;
pub use moosub_settings::palette;
pub mod playback_follow;
pub mod problems;
pub mod progress;
pub use moosub_text::lines;
pub use moosub_text::numbers;
pub use moosub_text::quote;
pub mod recovery;
pub mod script_cache;
pub mod scripting;
pub mod services;
pub mod session;
pub use moosub_settings::settings;
pub mod spellcheck;
pub mod start_screen;
pub mod state;
pub mod stderr_log;
pub mod style_edit;
pub use moosub_document::undo;
pub use moosub_formats::subtitle_files;
pub use moosub_settings::theme;
pub use moosub_text::timeparse;
pub mod view_memory;
pub mod viewport_sync;
pub mod which_key;
pub use moosub_base::worker;

#[cfg(test)]
mod test_support;
#[doc(hidden)]
pub mod testing;
pub mod timing;
pub mod translation_check;
pub mod update;
