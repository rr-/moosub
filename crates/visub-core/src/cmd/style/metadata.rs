//! Port of `metadata_commands.py`: `:metadata`, the popup that edits the
//! document's Script Info, and `metadata_set_fields`, which commits it.
//!
//! The popup's state is [`MetadataPage`], held as
//! [`PopupState::MetadataEdit`]; its keys (`MetadataEditState.handle_key`)
//! are in `input::popup::metadata`.
//!
//! Differences from Python: the page knows its document by
//! [`OpenDocument::key`](crate::session::OpenDocument::key), not by the
//! object, and the `w` key checks it ("Document changed, edit
//! discarded") before running `metadata_set_fields`, which sees only the
//! active document. `metadata_set_fields` also refreshes the remembered
//! video and audio files, which Script Info names.

use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry, Spec, Top, TopLevel,
    no_args,
};
use crate::command_line::CommandLineState;
use crate::document::OrderedMap;
use crate::editor::Overlay;
use crate::overlay::PopupState;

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

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([
        (
            Spec::new("metadata").describe("open the script metadata (Script Info) editor popup"),
            Handler::top_level(Metadata),
        ),
        (
            Spec::new("metadata_set_fields")
                .describe("commit the metadata edit popup's working copy to the document")
                .hidden(),
            Handler::edit(SetFields),
        ),
    ])
}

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

struct Metadata;

impl ParseArgs for Metadata {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl TopLevel for Metadata {
    fn run(&self, top: Top<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let core = top.core;
        let open = core.documents.active().ok_or(CommandError::NoDocument)?;
        let page = MetadataPage::new(open.key, open.document.script_info.clone());
        let rows = page.field_names().into_iter().map(str::to_owned).collect();
        let mut overlay = Overlay::new(TITLE.to_owned(), rows);
        overlay.popup = Some(PopupState::MetadataEdit(Box::new(page)));
        core.editor.enter_overlay_mode(overlay);
        Ok(())
    }
}

struct SetFields;

impl ParseArgs for SetFields {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

/// Replaces the document's Script Info by the popup's working copy (one
/// undo step for the whole popup session) and closes the popup; does
/// nothing when no metadata popup is open.
impl Edit for SetFields {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let working_copy = match cx.editor().overlay.as_ref().and_then(|o| o.popup.as_ref()) {
            Some(PopupState::MetadataEdit(page)) => page.working_copy.clone(),
            _ => return Ok(()),
        };
        let document = cx.document()?;
        document.script_info = working_copy;
        document.refresh_video_entries();
        cx.editor_mut().exit_overlay_mode();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::testing::{ex, setup};
    use crate::document::OrderedMap;
    use crate::overlay::PopupState;
    use crate::session::Core;
    use crate::state::VimMode;

    use super::{FIELD_ORDER, MetadataPage};

    fn page(core: &Core) -> &MetadataPage {
        match core.editor.overlay.as_ref().unwrap().popup.as_ref() {
            Some(PopupState::MetadataEdit(page)) => page,
            _ => panic!("no metadata popup"),
        }
    }

    #[test]
    fn metadata_opens_the_popup_on_a_working_copy() {
        let (mut core, registry) = setup(0);
        let info = &mut core.documents.active_mut().unwrap().document.script_info;
        info.insert("Title", "Example".to_owned());
        info.insert("Video File", "01.mp4".to_owned());
        ex(&mut core, &registry, "metadata");
        assert_eq!(core.editor.mode, VimMode::Overlay);
        let open = core.documents.active().unwrap();
        assert_eq!(page(&core).working_copy, open.document.script_info);
        assert_eq!(page(&core).document, open.key);
        assert_eq!(core.editor.overlay.as_ref().unwrap().title, "Script Info");
    }

    #[test]
    fn known_fields_come_first_even_when_absent_then_the_rest_sorted() {
        let (mut core, registry) = setup(0);
        let info = &mut core.documents.active_mut().unwrap().document.script_info;
        info.insert("Video File", "ep.mkv".to_owned());
        info.insert("PlayResX", "1920".to_owned());
        info.insert("Audio File", "ep.flac".to_owned());
        ex(&mut core, &registry, "metadata");
        let mut expected = FIELD_ORDER.to_vec();
        expected.extend(["Audio File", "Video File"]);
        assert_eq!(page(&core).field_names(), expected);
        assert_eq!(core.editor.overlay.as_ref().unwrap().rows, expected);
    }

    #[test]
    fn an_empty_script_info_shows_the_known_fields() {
        let page = MetadataPage::new(0, OrderedMap::default());
        assert_eq!(page.field_names(), FIELD_ORDER);
    }

    #[test]
    fn metadata_says_when_there_is_no_document() {
        let (mut core, registry) = setup(0);
        core.documents.close(0).unwrap();
        ex(&mut core, &registry, "metadata");
        assert_eq!(core.editor.mode, VimMode::Normal);
        assert_eq!(core.editor.flash.as_deref(), Some("No document open"));
    }
}
