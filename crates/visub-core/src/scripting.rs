//! The part of bubblesub2/scripting.py the file formats need: the name of
//! the section a document keeps its scripts in, and the hook through
//! which a script runner turns lines into events.
//!
//! The runner itself (Python today, Lua later) is a later round. The
//! `[scripts]` section is stored verbatim as the lines of
//! `Document::extra_sections["scripts"]`: no interpretation, and it keeps
//! its place among the other sections, so it round-trips byte for byte.

use crate::document::Document;
use crate::document::subtitle::SubtitleLine;

/// The section of a .bsub holding the document's scripts.
pub const SECTION: &str = "scripts";

/// What `dump_ass` needs of a script runner.
pub trait ScriptHost {
    /// The events a line with a `postprocess` becomes, run in `owner`
    /// (the document whose scripts and styles apply).
    fn expand(
        &mut self,
        owner: &Document,
        line: &SubtitleLine,
        language: &str,
    ) -> Vec<SubtitleLine>;

    /// Tells the user something went wrong with a script or an include.
    fn report(&mut self, message: &str);
}

/// The scripts of `document` as written, one string (`"\n".join` of the
/// section's lines).
pub fn scripts_source(document: &Document) -> String {
    document
        .extra_sections
        .get(SECTION)
        .map_or_else(String::new, |lines| lines.join("\n"))
}
