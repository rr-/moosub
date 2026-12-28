//! moosub's subtitle files: reading and writing ASS and .bsub, the
//! includes one file pulls from others, and breaking lines to fit, with
//! nothing of the editor in them. Running a document's scripts is left
//! to a [`scripts::ScriptHost`] the caller gives.

// pins the workspace's dependency features: see its Cargo.toml
use moosub_hack as _;

pub mod ass;
pub mod autobreak;
pub mod bsub_format;
pub mod includes;
pub mod scripts;
pub mod subtitle_files;
