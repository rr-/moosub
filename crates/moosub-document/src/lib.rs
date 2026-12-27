//! moosub's document model: subtitles, styles, metadata, their
//! undo history and the merge of a file changed on disk.

// pins the workspace's dependency features: see its Cargo.toml
use moosub_hack as _;

pub mod burned;
pub mod clipboard;
pub mod disk_merge;
pub mod document;
pub mod media_entries;
pub mod undo;
