//! Port of the engine-free part of bubblesub2/scripting.py: the
//! `[scripts]` section, the trust store, a line's `postprocess` call and
//! the override-tag helpers scripts are given.
//!
//! The scripts themselves are Lua and run in the `moosub-lua` crate, which
//! implements [`ScriptHost`]; core keeps no C dependency. The `[scripts]`
//! section is stored verbatim as the lines of
//! `Document::extra_sections["scripts"]`: no interpretation, and it keeps
//! its place among the other sections, so it round-trips byte for byte.
//!
//! Differences from Python: the store is read when made
//! ([`TrustStore::at`]) rather than on first use, and one made with
//! [`TrustStore::in_memory`] (the core's default) never touches a file.

mod call;
mod tags;

pub use crate::scripting::call::{Call, Literal, call_name, parse_call};
pub use crate::scripting::tags::{shift_times, split_tags, tag_args, without_tags};

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::document::Document;
use crate::document::subtitle::{LineKind, SubtitleLine};
use crate::editor::Editor;
use crate::includes::IncludeCache;
use crate::state::VimMode;

/// The section of a .bsub holding the document's scripts.
pub const SECTION: &str = "scripts";

/// The file the trusted digests are kept in, under the config dir.
pub const TRUST_FILE: &str = "trusted_scripts.txt";

pub const UNTRUSTED_SCRIPTS_MESSAGE: &str = "Scripts not trusted; :trust_scripts to run them";
pub const TRUST_SCRIPTS_PROMPT: &str =
    "This file has scripts (:edit_scripts shows them). Run them? Enter: yes, Esc: no :";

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

/// Whether a document's scripts run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptsState {
    /// No line names a script.
    Unused,
    Untrusted,
    Trusted,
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

/// The scripts `document`'s lines run: those of the files its header
/// includes, then its own; only its own while an include can't be read.
pub fn runnable_source(document: &Document, includes: &mut IncludeCache) -> String {
    includes
        .scripts_of(document)
        .unwrap_or_else(|_| scripts_source(document))
}

/// What the helpers scripts are given do, as a number a cache can key
/// on (`moosub-lua` keys its results by it). Bump it by hand whenever a
/// helper here, in `call` or in `tags` changes what it returns, and
/// whenever what Lua sees changes. Two tests fail until it's bumped and
/// their digests pinned: `the_helpers_public_surface_is_pinned` here,
/// when a `pub` signature of those helpers changes, and moosub-lua's
/// `the_scripts_surface_is_pinned`, when its API registry's script
/// surface does.
pub const SCRIPT_API_VERSION: u32 = 6;

/// The sha256 of `source`, in hex: what trust and caches go by.
pub fn source_digest(source: &str) -> String {
    hex_digest(Sha256::digest(source.as_bytes()).as_slice())
}

/// `bytes` in lowercase hex.
pub fn hex_digest(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // writing to a String never fails
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Whether any line runs a script.
pub fn uses_scripts(document: &Document) -> bool {
    document
        .subs
        .iter()
        .any(|line| !line.extras().postprocess.is_empty())
}

/// Whether `line` is one a script turns into events.
pub fn is_postprocessed(line: &SubtitleLine) -> bool {
    line.kind == LineKind::Dialogue && !line.extras().postprocess.is_empty()
}

/// Whether `document`'s scripts run, as `trust` (or `trust_all`, the
/// `trust_all_scripts` setting) has it.
pub fn state(
    document: &Document,
    includes: &mut IncludeCache,
    trust: &TrustStore,
    trust_all: bool,
) -> ScriptsState {
    if !uses_scripts(document) {
        return ScriptsState::Unused;
    }
    let digest = source_digest(&runnable_source(document, includes));
    if trust_all || trust.is_trusted(&digest) {
        ScriptsState::Trusted
    } else {
        ScriptsState::Untrusted
    }
}

/// The sha256 digests of the scripts the user trusts, one a line in a
/// file under the config dir (or none: [`TrustStore::in_memory`]).
#[derive(Debug, Clone, Default)]
pub struct TrustStore {
    path: Option<PathBuf>,
    digests: BTreeSet<String>,
}

impl TrustStore {
    /// A store that is never written anywhere, for tests and headless
    /// runs.
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// The store kept at `path`; a file that doesn't read is an empty one.
    pub fn at(path: PathBuf) -> Self {
        let digests = fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        Self {
            path: Some(path),
            digests,
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn is_trusted(&self, digest: &str) -> bool {
        self.digests.contains(digest)
    }

    pub fn trust(&mut self, digest: &str) -> io::Result<()> {
        if !self.digests.contains(digest) {
            self.digests.insert(digest.to_owned());
        }
        self.save()
    }

    pub fn untrust(&mut self, digest: &str) -> io::Result<()> {
        self.digests.remove(digest);
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut text = String::new();
        for digest in &self.digests {
            text.push_str(digest);
            text.push('\n');
        }
        fs::write(path, text)
    }
}

/// Offers `:trust_scripts` on the command line, for Enter to accept and
/// Esc to decline, unless the user is busy with something else, when it
/// only says so. What a frontend does when untrusted scripts would have
/// run.
pub fn ask_to_trust(editor: &mut Editor) {
    let busy = !matches!(editor.modal.mode, VimMode::Normal | VimMode::TextNormal)
        || editor
            .modal
            .field_edit
            .as_ref()
            .is_some_and(|edit| edit.buffer() != edit.original_buffer());
    if busy {
        editor.flash(UNTRUSTED_SCRIPTS_MESSAGE);
        return;
    }
    editor.enter_command_line();
    if let Some(line) = editor.modal.command_line.as_mut() {
        line.prompt = TRUST_SCRIPTS_PROMPT;
        line.set_buffer("trust_scripts");
    }
}

#[cfg(test)]
mod tests {
    /// The helpers behind the Lua API, whose `pub` lines
    /// [`PUBLIC_DIGESTS`] pins.
    const PUBLIC_SOURCES: [&str; 3] = [
        include_str!("scripting.rs"),
        include_str!("scripting/call.rs"),
        include_str!("scripting/tags.rs"),
    ];
    /// Each [`SCRIPT_API_VERSION`] with the digest of
    /// [`PUBLIC_SOURCES`]' `pub` lines when it was bumped, oldest first.
    const PUBLIC_DIGESTS: &[(u32, &str)] = &[
        (
            1,
            "d63a1b9f2b5ad451eb494bb51064dd2afebb385db06e8eea2ff1619eba1ab1fd",
        ),
        // v2 changed only the Lua surface (lines' kind, video and with):
        // core's `pub` lines didn't move, so its digest is v1's
        (
            2,
            "d63a1b9f2b5ad451eb494bb51064dd2afebb385db06e8eea2ff1619eba1ab1fd",
        ),
        // v3 added `moosub.furigana`, again only to the Lua surface
        (
            3,
            "d63a1b9f2b5ad451eb494bb51064dd2afebb385db06e8eea2ff1619eba1ab1fd",
        ),
        // v4 added outlines, also Lua only
        (
            4,
            "d63a1b9f2b5ad451eb494bb51064dd2afebb385db06e8eea2ff1619eba1ab1fd",
        ),
        // v5 added video frames, Lua only too
        (
            5,
            "d63a1b9f2b5ad451eb494bb51064dd2afebb385db06e8eea2ff1619eba1ab1fd",
        ),
        // v6 renamed the Lua global to `moosub`, Lua only
        (
            6,
            "d63a1b9f2b5ad451eb494bb51064dd2afebb385db06e8eea2ff1619eba1ab1fd",
        ),
    ];

    use super::*;
    use crate::bsub_format::parse_bsub;
    use crate::test_support::TempDir;

    const BSUB: &str = "[Script Info]\nLanguages: pl\nEditing: pl\n\n[scripts]\nfunction f(line) return {} end\n\n[Events]\n\n0:00:01.000 0:00:02.000 Default\n  pl: A\n  postprocess: f\n";

    #[test]
    fn the_helpers_public_surface_is_pinned() {
        let public: String = PUBLIC_SOURCES
            .iter()
            .flat_map(|source| source.lines())
            .map(str::trim_start)
            .filter(|line| line.starts_with("pub ") && !line.contains("SCRIPT_API_VERSION"))
            .flat_map(|line| [line, "\n"])
            .collect();
        let versions: Vec<u32> = PUBLIC_DIGESTS.iter().map(|&(version, _)| version).collect();
        assert!(versions.is_sorted_by(|a, b| a < b), "versions only go up");
        assert_eq!(
            PUBLIC_DIGESTS.last(),
            Some(&(SCRIPT_API_VERSION, source_digest(&public).as_str())),
            "the helpers' public items changed: bump SCRIPT_API_VERSION and \
             add its digest to PUBLIC_DIGESTS"
        );
    }

    #[test]
    fn set_scripts_source_empty_drops_the_section() {
        let mut document = parse_bsub(BSUB, None).unwrap();
        set_scripts_source(&mut document, "\n\n");
        assert!(document.extra_sections.get(SECTION).is_none());
    }

    #[test]
    fn untrust_forgets() {
        let dir = TempDir::new();
        let path = dir.path().join(TRUST_FILE);
        let mut store = TrustStore::at(path.clone());
        store.trust("abc").unwrap();
        assert!(TrustStore::at(path.clone()).is_trusted("abc"));
        store.untrust("abc").unwrap();
        assert!(!TrustStore::at(path).is_trusted("abc"));
    }

    #[test]
    fn trust_is_by_the_source_and_kept_on_disk() {
        let dir = TempDir::new();
        let path = dir.path().join(TRUST_FILE);
        let mut document = parse_bsub(BSUB, None).unwrap();
        let source = scripts_source(&document);
        TrustStore::at(path.clone())
            .trust(&source_digest(&source))
            .unwrap();
        let store = TrustStore::at(path.clone());
        let mut includes = IncludeCache::new();
        assert_eq!(
            state(&document, &mut includes, &store, false),
            ScriptsState::Trusted
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            format!("{}\n", source_digest(&source))
        );
        set_scripts_source(&mut document, &format!("{source}\n-- changed\n"));
        assert_eq!(
            state(&document, &mut includes, &store, false),
            ScriptsState::Untrusted
        );
        assert_eq!(
            state(&document, &mut includes, &store, true),
            ScriptsState::Trusted
        );
    }

    #[test]
    fn state_without_postprocess_is_unused() {
        let mut document = parse_bsub(BSUB, None).unwrap();
        document.subs.line_mut(0).extras_mut().postprocess.clear();
        let mut includes = IncludeCache::new();
        let store = TrustStore::in_memory();
        assert_eq!(
            state(&document, &mut includes, &store, false),
            ScriptsState::Unused
        );
    }

    #[test]
    fn the_digest_is_sha256_hex() {
        assert_eq!(
            source_digest(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn untrusted_scripts_ask_on_the_command_line() {
        let mut editor = Editor::default();
        ask_to_trust(&mut editor);
        assert_eq!(editor.modal.mode, VimMode::CommandLine);
        let line = editor.modal.command_line.as_ref().unwrap();
        assert_eq!(line.buffer(), "trust_scripts");
        assert_eq!(line.prompt, TRUST_SCRIPTS_PROMPT);
    }

    #[test]
    fn a_busy_user_gets_a_message_instead() {
        let mut editor = Editor::default();
        editor.set_mode(VimMode::Visual);
        ask_to_trust(&mut editor);
        assert_eq!(editor.modal.mode, VimMode::Visual);
        assert_eq!(editor.flash.as_deref(), Some(UNTRUSTED_SCRIPTS_MESSAGE));
    }
}
