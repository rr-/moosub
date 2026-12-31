//! The style list's commands: port of the command half of
//! `style_commands.py` (`:styles`, `style_add`, `style_delete`...).
//!
//! Differences from Python: the row a command acts on is `--index` only,
//! so `style_add` appends and the others refuse without one; the popup's
//! keys (`input::popup`) pass its selection as `--index`.

use std::sync::Arc;

use crate::ass::{parse_style_line, style_line};
use crate::cmd::ArgError;
use crate::cmd::util::failed;
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::document::{AssStyle, Document};
use crate::editor::{Editor, Overlay};
use crate::overlay::PopupState;
use crate::registers::WriteKind;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<Styles>()?;
    registry.add::<Add>()?;
    registry.add::<Delete>()?;
    registry.add::<Duplicate>()?;
    registry.add::<Yank>()?;
    registry.add::<Paste>()?;
    registry.add::<Move>()?;
    registry.add::<SetFields>()?;
    registry.add::<Rename>()?;
    Ok(())
}

/// A style command's words: at most one positional word and
/// `--index N` (or `--index=N`), as its argparse parser takes them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Words<'a> {
    positional: Option<&'a str>,
    index: Option<i64>,
}

fn parse_words<'a>(argv: Argv<'a>, positional: Option<&str>) -> Result<Words<'a>, ArgError> {
    parse_words_with(argv, positional, true)
}

/// [`parse_words`], the positional word optional unless `required`.
fn parse_words_with<'a>(
    argv: Argv<'a>,
    positional: Option<&str>,
    required: bool,
) -> Result<Words<'a>, ArgError> {
    let mut words = Words::default();
    let mut iter = argv.iter();
    while let Some(word) = iter.next() {
        let value = match word.strip_prefix("--index") {
            Some("") => Some(
                iter.next()
                    .ok_or_else(|| ArgError::Invalid("--index needs a number".to_owned()))?,
            ),
            Some(rest) => rest.strip_prefix('='),
            None => None,
        };
        if let Some(value) = value {
            let index = value
                .parse()
                .map_err(|_| ArgError::Invalid(format!("--index: not a number: {value}")))?;
            words.index = Some(index);
        } else if positional.is_some() && words.positional.is_none() {
            words.positional = Some(word);
        } else {
            return Err(ArgError::Unexpected(word.to_owned()));
        }
    }
    match (positional, words.positional) {
        (Some(name), None) if required => Err(ArgError::Missing(name.to_owned())),
        _ => Ok(words),
    }
}

/// The style `explicit` names, checked; with none, the popup's selection,
/// which there is none of yet.
fn resolve_index(document: &Document, explicit: Option<i64>) -> Result<usize, CommandError> {
    let explicit = explicit.ok_or_else(|| failed("No style selected"))?;
    usize::try_from(explicit)
        .ok()
        .filter(|&index| index < document.styles.len())
        .ok_or_else(|| failed(format!("No style at index {explicit}")))
}

/// `Style1`, `Style2`...: the first one no style is called (one of the
/// first `existing.len() + 1` is free).
fn default_style_name(existing: &[AssStyle]) -> String {
    (1..=existing.len() + 1)
        .map(|index| format!("Style{index}"))
        .find(|name| existing.iter().all(|style| style.name != *name))
        .expect("an unused number")
}

/// `NAME (copy)`, `NAME (copy 2)`...: the first one no style is called
/// (one of the first `existing.len() + 1` is free).
fn duplicate_name(name: &str, existing: &[AssStyle]) -> String {
    std::iter::once(format!("{name} (copy)"))
        .chain((2..=existing.len() + 1).map(|index| format!("{name} (copy {index})")))
        .find(|candidate| existing.iter().all(|style| style.name != *candidate))
        .expect("an unused number")
}

#[derive(Default)]
struct Styles;

command!(Styles, AsEdit, "styles", "open the style list popup");

no_args!(Styles);

impl Edit for Styles {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let rows = cx
            .document()?
            .styles
            .iter()
            .map(|style| style.name.clone())
            .collect();
        let mut overlay = Overlay::new("Styles".to_owned(), rows);
        overlay.popup = Some(PopupState::StylesList { rename: None });
        cx.editor_mut().enter_overlay_mode(overlay);
        Ok(())
    }
}

#[derive(Default)]
struct Add;

command!(
    Add,
    AsEdit,
    "style_add",
    "add a new style after the selected one (in the styles popup only)",
    usage("style_add")
);

no_args!(Add);

impl Edit for Add {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let styles = &mut cx.document()?.styles;
        let name = default_style_name(styles);
        styles.push(AssStyle {
            name,
            ..AssStyle::default()
        });
        Ok(())
    }
}

/// Parses `[--index N]` only.
fn parse_index(argv: Argv<'_>) -> Result<Option<i64>, ArgError> {
    parse_words(argv, None).map(|words| words.index)
}

#[derive(Default)]
struct Delete;

command!(
    Delete,
    AsEdit,
    "style_delete",
    "delete a style (in the styles popup only)",
    usage("style_delete [--index N]")
);

impl ParseArgs for Delete {
    type Args<'a> = Option<i64>;

    fn parse(&self, argv: Argv<'_>) -> Result<Option<i64>, ArgError> {
        parse_index(argv)
    }
}

impl Edit for Delete {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, index: Option<i64>) -> CommandResult {
        let document = cx.document()?;
        let index = resolve_index(document, index)?;
        document.styles.remove(index);
        Ok(())
    }
}

#[derive(Default)]
struct Duplicate;

command!(
    Duplicate,
    AsEdit,
    "style_duplicate",
    "duplicate a style, inserting the copy right after it"
);

impl ParseArgs for Duplicate {
    type Args<'a> = Option<i64>;

    fn parse(&self, argv: Argv<'_>) -> Result<Option<i64>, ArgError> {
        parse_index(argv)
    }
}

impl Edit for Duplicate {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, index: Option<i64>) -> CommandResult {
        let document = cx.document()?;
        let index = resolve_index(document, index)?;
        let styles = &mut document.styles;
        let copy = AssStyle {
            name: duplicate_name(&styles[index].name, styles),
            ..styles[index].clone()
        };
        styles.insert(index + 1, copy);
        Ok(())
    }
}

#[derive(Default)]
struct Yank;

command!(
    Yank,
    AsEdit,
    "style_yank",
    "yank a style's definition (as an ASS Style: line)"
);

impl ParseArgs for Yank {
    type Args<'a> = Option<i64>;

    fn parse(&self, argv: Argv<'_>) -> Result<Option<i64>, ArgError> {
        parse_index(argv)
    }
}

impl Edit for Yank {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, index: Option<i64>) -> CommandResult {
        let document = cx.document()?;
        let index = resolve_index(document, index)?;
        let style = &document.styles[index];
        let (line, name) = (style_line(style), style.name.clone());
        let editor = cx.editor_mut();
        let register = editor.register();
        editor
            .registers
            .set_text(register, WriteKind::Yank, &line, false);
        editor.flash(format!("yanked style {name}"));
        Ok(())
    }
}

#[derive(Default)]
struct Paste;

command!(
    Paste,
    AsEdit,
    "style_paste",
    "give a style the yanked definition (or a copied ASS Style: line), keeping its name"
);

impl ParseArgs for Paste {
    type Args<'a> = Option<i64>;

    fn parse(&self, argv: Argv<'_>) -> Result<Option<i64>, ArgError> {
        parse_index(argv)
    }
}

impl Edit for Paste {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, index: Option<i64>) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or_else(|| failed("No document open"))?;
        let index = resolve_index(document, index)?;
        let pasted = parse_style_line(editor.register_content().text())
            .ok_or_else(|| failed("clipboard has no style"))?;
        let target = document.styles[index].name.clone();
        let message = format!("pasted {} onto {target}", pasted.name);
        document.styles[index] = AssStyle {
            name: target,
            ..pasted
        };
        editor.flash(message);
        Ok(())
    }
}

#[derive(Default)]
struct Move;

command!(
    Move,
    AsEdit,
    "style_move",
    "move a style up/down by a relative offset (in the styles popup only)",
    usage("style_move DELTA [--index N]")
);

impl ParseArgs for Move {
    type Args<'a> = (i64, Option<i64>);

    fn parse(&self, argv: Argv<'_>) -> Result<(i64, Option<i64>), ArgError> {
        let words = parse_words(argv, Some("a delta"))?;
        let delta = words.positional.unwrap_or_default();
        let delta = delta
            .parse()
            .map_err(|_| ArgError::Invalid(format!("delta: not a number: {delta}")))?;
        Ok((delta, words.index))
    }
}

impl Edit for Move {
    fn run(
        &self,
        cx: &mut Cx<'_>,
        _: Option<u32>,
        (delta, index): (i64, Option<i64>),
    ) -> CommandResult {
        let document = cx.document()?;
        let index = resolve_index(document, index)?;
        let target = i64::try_from(index)
            .ok()
            .and_then(|index| index.checked_add(delta))
            .and_then(|target| usize::try_from(target).ok())
            .filter(|&target| target < document.styles.len())
            .ok_or_else(|| failed("Can't move style past the start/end of the list"))?;
        let style = document.styles.remove(index);
        document.styles.insert(target, style);
        Ok(())
    }
}

#[derive(Default)]
struct SetFields;

command!(
    SetFields,
    AsEdit,
    "style_set_fields",
    "replace a style by a Style: line, or by the edit popup's working copy"
);

impl ParseArgs for SetFields {
    type Args<'a> = Words<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Words<'a>, ArgError> {
        parse_words_with(argv, Some("a Style line"), false)
    }
}

/// Replaces the style at `--index` with the one the `Style:` line gives
/// (one undo entry for the whole popup session), keeping its name:
/// `style_rename` renames, updating the lines.
impl Edit for SetFields {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, words: Words<'_>) -> CommandResult {
        let (mut style, explicit) = if let Some(line) = words.positional {
            (
                parse_style_line(line).ok_or_else(|| failed("Not a Style line"))?,
                words.index,
            )
        } else {
            // no line: commit the edit popup's working copy, as Python does
            let (index, style) = popup_working_copy(cx.editor_mut())
                .ok_or_else(|| failed("No style edit popup is open"))?;
            (style, i64::try_from(index).ok())
        };
        let document = cx.document()?;
        let index = resolve_index(document, explicit)?;
        style.name.clone_from(&document.styles[index].name);
        document.styles[index] = style;
        Ok(())
    }
}

/// The style the open edit popup edits, and where it is.
fn popup_working_copy(editor: &Editor) -> Option<(usize, AssStyle)> {
    match editor.modal.overlay.as_ref()?.popup.as_ref()? {
        PopupState::StyleEdit(page) => Some((page.index, page.edit.working_copy.clone())),
        _ => None,
    }
}

#[derive(Default)]
struct Rename;

command!(
    Rename,
    AsEdit,
    "style_rename",
    "rename a style, updating any events that reference it"
);

impl ParseArgs for Rename {
    type Args<'a> = Words<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Words<'a>, ArgError> {
        parse_words(argv, Some("a new name"))
    }
}

impl Edit for Rename {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, words: Words<'_>) -> CommandResult {
        let new_name = words.positional.unwrap_or_default();
        let document = cx.document()?;
        let index = resolve_index(document, words.index)?;
        let taken = document
            .styles
            .iter()
            .enumerate()
            .any(|(other, style)| other != index && style.name == new_name);
        if taken {
            return Err(failed(format!("\"{new_name}\" already exists")));
        }
        let old_name = std::mem::replace(&mut document.styles[index].name, new_name.to_owned());
        // one shared name for every line that takes it
        let shared: Arc<str> = Arc::from(new_name);
        let subs = &mut document.subs;
        for line in 0..subs.count() {
            if *subs.line(line).style == *old_name {
                subs.line_mut(line).style = Arc::clone(&shared);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::testing::{ex, setup};
    use crate::session::Core;
    use crate::state::VimMode;

    fn document(core: &mut Core) -> &mut Document {
        &mut core.documents.active_mut().unwrap().document
    }

    fn names(core: &mut Core) -> Vec<String> {
        let styles = &document(core).styles;
        styles.iter().map(|style| style.name.clone()).collect()
    }

    fn with_styles(lines: usize, names: &[&str]) -> (Core, Registry) {
        let (mut core, registry) = setup(lines);
        document(&mut core).styles = names
            .iter()
            .map(|name| AssStyle {
                name: (*name).to_owned(),
                ..AssStyle::default()
            })
            .collect();
        (core, registry)
    }

    #[test]
    fn styles_lists_the_style_names() {
        let (mut core, registry) = with_styles(0, &["Default", "Alt"]);
        ex(&mut core, &registry, "styles");
        let overlay = core.editor.modal.overlay.clone().unwrap();
        assert_eq!(overlay.title, "Styles");
        assert_eq!(overlay.rows, ["Default", "Alt"]);
        assert_eq!(core.editor.modal.mode, VimMode::Overlay);
    }

    #[test]
    fn set_fields_replaces_a_style_in_one_undo_step() {
        let (mut core, registry) = with_styles(0, &["Default", "Alt"]);
        let mut edited = document(&mut core).styles[1].clone();
        edited.font_name = "Comic Sans".to_owned();
        edited.name = "Ignored".to_owned();
        let line = style_line(&edited).replace('\'', "'\\''");
        ex(
            &mut core,
            &registry,
            &format!("style_set_fields --index 1 '{line}'"),
        );
        assert_eq!(document(&mut core).styles[1].font_name, "Comic Sans");
        assert_eq!(names(&mut core), ["Default", "Alt"]);
        ex(&mut core, &registry, "undo");
        assert_eq!(document(&mut core).styles[1].font_name, "Arial");
        ex(
            &mut core,
            &registry,
            "style_set_fields --index 5 'Style: x'",
        );
        assert!(
            core.editor
                .flash
                .as_deref()
                .unwrap()
                .contains("No style at index 5")
        );
    }

    #[test]
    fn styles_says_when_there_is_no_document() {
        let (mut core, registry) = setup(0);
        core.documents.close(0).unwrap();
        ex(&mut core, &registry, "styles");
        assert_eq!(core.editor.modal.mode, VimMode::Normal);
        assert_eq!(core.editor.flash.as_deref(), Some("No document open"));
    }

    #[test]
    fn list_edits_undo_and_redo() {
        let cases: [(&str, &[&str], &[&str]); 6] = [
            ("style_add", &["Default"], &["Default", "Style1"]),
            (
                "style_add",
                &["Style1", "Style3"],
                &["Style1", "Style3", "Style2"],
            ),
            ("style_delete --index 0", &["Default", "Extra"], &["Extra"]),
            (
                "style_duplicate --index=0",
                &["Default", "Default (copy)"],
                &["Default", "Default (copy 2)", "Default (copy)"],
            ),
            ("style_move 1 --index 0", &["A", "B"], &["B", "A"]),
            ("style_move --index 1 -1", &["A", "B"], &["B", "A"]),
        ];
        for (line, before, after) in cases {
            let (mut core, registry) = with_styles(0, before);
            ex(&mut core, &registry, line);
            assert_eq!(names(&mut core), after, "{line}");
            ex(&mut core, &registry, "undo");
            assert_eq!(names(&mut core), before, "{line}");
            ex(&mut core, &registry, "redo");
            assert_eq!(names(&mut core), after, "{line}");
        }
    }

    #[test]
    fn list_edits_refuse_a_missing_or_bad_index() {
        let cases = [
            ("style_delete", "No style selected"),
            ("style_delete --index 2", "No style at index 2"),
            ("style_duplicate --index -1", "No style at index -1"),
            (
                "style_move 1 --index 1",
                "Can't move style past the start/end of the list",
            ),
            (
                "style_move -2 --index 1",
                "Can't move style past the start/end of the list",
            ),
            ("style_move --index 1", "style_move: needs a delta"),
            (
                "style_move x --index 1",
                "style_move: delta: not a number: x",
            ),
            (
                "style_delete --index",
                "style_delete: --index needs a number",
            ),
            ("style_delete 3", "style_delete: unexpected argument: 3"),
        ];
        for (line, message) in cases {
            let (mut core, registry) = with_styles(0, &["A", "B"]);
            ex(&mut core, &registry, line);
            assert_eq!(core.editor.flash.as_deref(), Some(message), "{line}");
            assert_eq!(names(&mut core), ["A", "B"], "{line}");
        }
    }

    #[test]
    fn rename_updates_the_lines_using_it_and_undoes() {
        let (mut core, registry) = with_styles(2, &["Default", "Alt"]);
        document(&mut core).subs.line_mut(1).style = Arc::from("Alt");
        ex(&mut core, &registry, "style_rename Narrator --index 0");
        assert_eq!(names(&mut core), ["Narrator", "Alt"]);
        let styles = |core: &mut Core| -> Vec<String> {
            let subs = &document(core).subs;
            subs.iter().map(|line| line.style.to_string()).collect()
        };
        assert_eq!(styles(&mut core), ["Narrator", "Alt"]);
        ex(&mut core, &registry, "undo");
        assert_eq!(names(&mut core), ["Default", "Alt"]);
        assert_eq!(styles(&mut core), ["Default", "Alt"]);
    }

    #[test]
    fn rename_refuses_a_taken_name() {
        let (mut core, registry) = with_styles(0, &["Default", "Alt"]);
        ex(&mut core, &registry, "style_rename Alt --index 0");
        assert_eq!(names(&mut core), ["Default", "Alt"]);
        assert_eq!(core.editor.flash.as_deref(), Some("\"Alt\" already exists"));
        // its own name is no clash
        ex(&mut core, &registry, "style_rename Alt --index 1");
        assert_eq!(names(&mut core), ["Default", "Alt"]);
    }
}
