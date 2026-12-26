//! Port of `metadata_commands.py`: `:metadata`, the document's Script
//! Info.
//!
//! Differences from Python: `:metadata` shows the fields as plain
//! `Key: value` rows (see [the parent module](super)); editing, adding
//! and removing them, and `metadata_set_fields` committing the popup's
//! working copy, wait for the edit popup.

use crate::cmd::style::show_list;
use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry, Spec, no_args,
};
use crate::document::OrderedMap;

/// The well-known Script Info keys, always shown (absent ones empty) and
/// in this order, as bubblesub1's Properties dialog had them.
const FIELD_ORDER: [&str; 8] = [
    "Title",
    "ScriptType",
    "PlayResX",
    "PlayResY",
    "WrapStyle",
    "ScaledBorderAndShadow",
    "YCbCr Matrix",
    "Language",
];

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([(
        Spec::new("metadata").describe("open the script metadata (Script Info) editor popup"),
        Handler::edit(Metadata),
    )])
}

/// The fields shown: [`FIELD_ORDER`], then the other keys `info` has,
/// sorted.
fn field_names(info: &OrderedMap<String>) -> Vec<&str> {
    let mut extra: Vec<&str> = info
        .iter()
        .map(|(key, _)| key)
        .filter(|key| !FIELD_ORDER.contains(key))
        .collect();
    extra.sort_unstable();
    FIELD_ORDER.into_iter().chain(extra).collect()
}

struct Metadata;

impl ParseArgs for Metadata {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Edit for Metadata {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let info = &cx.document()?.script_info;
        let rows = field_names(info)
            .into_iter()
            .map(|name| format!("{name}: {}", info.get(name).map_or("", String::as_str)))
            .collect();
        show_list(cx.editor_mut(), "Script Info", rows);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::testing::{ex, setup};
    use crate::state::VimMode;

    #[test]
    fn known_fields_come_first_even_when_absent_then_the_rest_sorted() {
        let (mut core, registry) = setup(0);
        let info = &mut core.documents.active_mut().unwrap().document.script_info;
        info.insert("Video File", "ep.mkv".to_owned());
        info.insert("PlayResX", "1920".to_owned());
        info.insert("Audio File", "ep.flac".to_owned());
        ex(&mut core, &registry, "metadata");
        assert_eq!(core.editor.mode, VimMode::Overlay);
        let overlay = core.editor.overlay.clone().unwrap();
        assert_eq!(overlay.title, "Script Info");
        assert_eq!(
            overlay.rows,
            [
                "Title: ",
                "ScriptType: ",
                "PlayResX: 1920",
                "PlayResY: ",
                "WrapStyle: ",
                "ScaledBorderAndShadow: ",
                "YCbCr Matrix: ",
                "Language: ",
                "Audio File: ep.flac",
                "Video File: ep.mkv",
            ]
        );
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
