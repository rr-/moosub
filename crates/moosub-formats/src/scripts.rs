//! The `[scripts]` section as the formats see it: where a document keeps
//! its scripts, and what writing a file needs of whatever runs them.
//!
//! The section is stored verbatim as the lines of
//! `Document::extra_sections["scripts"]`: no interpretation, and it keeps
//! its place among the other sections, so it round-trips byte for byte.
//! Running the scripts, and trusting them, is the editor's business.

use moosub_document::document::Document;
use moosub_document::document::subtitle::SubtitleLine;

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

/// Replaces `document`'s scripts; an empty source drops the section.
pub fn set_scripts_source(document: &mut Document, source: &str) {
    let lines: Vec<String> = source.trim_end().lines().map(str::to_owned).collect();
    if lines.is_empty() {
        document.extra_sections.remove(SECTION);
    } else {
        document.extra_sections.insert(SECTION, lines);
    }
}
