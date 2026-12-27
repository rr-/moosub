//! The `:metadata` popup's state: port of `MetadataEditState` in
//! `metadata_commands.py` (the commands that open and commit it are in
//! [`cmd`](crate::cmd), its keys in `input::popup::metadata`). It is held as
//! [`PopupState::MetadataEdit`](crate::overlay::PopupState::MetadataEdit).

use crate::command_line::CommandLineState;
use crate::document::OrderedMap;

/// The well-known Script Info keys, always shown (absent ones empty) and
/// in this order, as bubblesub1's Properties dialog had them.
pub const FIELD_ORDER: [&str; 8] = [
    "Title",
    "ScriptType",
    "PlayResX",
    "PlayResY",
    "WrapStyle",
    "ScaledBorderAndShadow",
    "YCbCr Matrix",
    "Language",
];

/// The popup's title.
pub const TITLE: &str = "Script Info";

/// The `:metadata` popup (`MetadataEditState`): a working copy of the
/// document's Script Info, not the document's, until `w` commits it as
/// one undo step; `<esc>` drops it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataPage {
    /// The document it edits ([`OpenDocument::key`](crate::session::OpenDocument::key)).
    pub document: u64,
    pub working_copy: OrderedMap<String>,
    /// The field whose value is being typed, and that value.
    pub entry: Option<(String, CommandLineState)>,
    /// The name of a field being added (`a`), being typed.
    pub adding: Option<CommandLineState>,
}

impl MetadataPage {
    pub const fn new(document: u64, working_copy: OrderedMap<String>) -> Self {
        Self {
            document,
            working_copy,
            entry: None,
            adding: None,
        }
    }

    /// The fields shown: [`FIELD_ORDER`], then the working copy's other
    /// keys, sorted.
    pub fn field_names(&self) -> Vec<&str> {
        let mut extra: Vec<&str> = self
            .working_copy
            .iter()
            .map(|(key, _)| key)
            .filter(|key| !FIELD_ORDER.contains(key))
            .collect();
        extra.sort_unstable();
        FIELD_ORDER.into_iter().chain(extra).collect()
    }

    /// The field's value in the working copy, empty when absent.
    pub fn value(&self, name: &str) -> &str {
        self.working_copy.get(name).map_or("", String::as_str)
    }

    /// The line being typed into: the new field's name, else a value.
    pub fn line(&self) -> Option<&CommandLineState> {
        self.adding
            .as_ref()
            .or_else(|| self.entry.as_ref().map(|(_, line)| line))
    }

    pub const fn line_mut(&mut self) -> Option<&mut CommandLineState> {
        match (&mut self.adding, &mut self.entry) {
            (Some(line), _) | (None, Some((_, line))) => Some(line),
            (None, None) => None,
        }
    }

    /// Starts typing the value of the field `name`, from its value.
    pub fn start_entry(&mut self, name: &str) {
        let mut line = CommandLineState::new("");
        line.set_buffer(self.value(name));
        self.entry = Some((name.to_owned(), line));
    }
}
