//! moosub's text handling with nothing of the editor in it: breaking
//! text into lines, reading and writing numbers and quoted strings as
//! the file formats spell them, the time syntax, karaoke tags and
//! furigana readings.

// pins the workspace's dependency features: see its Cargo.toml
use moosub_hack as _;

pub mod furigana;
pub mod karaoke;
pub mod lines;
pub mod numbers;
pub mod quote;
pub mod timeparse;
