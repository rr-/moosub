//! The field editor's commands, operators and visual-mode commands: ports
//! of `bubblesub2/commands/field_commands.py`, `field_operators.py`,
//! `field_visual.py` and the helpers of `field_helpers.py` they use.
//!
//! Differences from Python:
//!
//! - A command with no field being edited does nothing, where Python's
//!   `require_field_edit` asserts.
//! - The deleting commands put what they cut on the clipboard straight
//!   from its range; Python works it out afterwards by diffing the buffer
//!   (`diff_deleted_text`), which picks another copy of the text when the
//!   cut repeats what is around it.
//! - Normal mode is the grid, not a text edit of the current line
//!   (Python's merged normal mode, `reopen_merged_edit`, is not ported),
//!   so `exit_to_grid` and `abort_edit` end the field edit.

mod commands;
mod helpers;
mod operators;
mod visual;

use std::ops::Range;

use crate::clipboard::Clipboard;
use crate::cmd::ArgError;
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry, Spec};
use crate::editor::Editor;
use crate::field_edit::FieldEdit;
use crate::pytext;
use crate::state::VimMode;

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all(commands::all().chain(operators::all()).chain(visual::all()))?;
    commands::register(registry)?;
    operators::register(registry)
}

/// A field command that the ex line runs too (`:field_yank`): Python's
/// `ex_visible = True` on a `FieldCommand`.
fn visible_spec(name: &str, description: &str) -> Spec {
    Spec::new(name).describe(description).requires_count()
}

/// A field command that takes no words of its own: a function of the
/// command's context (or of the editor alone, for one that cannot fail)
/// and its count (at least 1). Like Python's `nargs="*"`, any words are
/// taken and ignored.
#[derive(Clone, Copy)]
enum Plain {
    Cx(fn(&mut Cx<'_>, usize) -> CommandResult),
    Editor(fn(&mut Editor, usize)),
}

impl ParseArgs for Plain {
    type Args<'a> = ();

    fn parse(&self, _: Argv<'_>) -> Result<(), ArgError> {
        Ok(())
    }
}

impl Edit for Plain {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, (): ()) -> CommandResult {
        let count = usize::try_from(count.unwrap_or(1).max(1)).unwrap_or(usize::MAX);
        match self {
            Self::Cx(run) => run(cx, count),
            Self::Editor(run) => {
                run(cx.editor_mut(), count);
                Ok(())
            }
        }
    }
}

/// The one flag of `flags` among `argv`'s words, as argparse's required
/// mutually exclusive group of `store_true` flags; other words are the
/// ignored `nargs="*"`.
fn one_flag<T: Copy + PartialEq>(argv: Argv<'_>, flags: &[(&str, T)]) -> Result<T, ArgError> {
    let mut found = None;
    for word in argv.iter().filter(|word| word.starts_with("--")) {
        let Some(&(_, value)) = flags.iter().find(|(flag, _)| *flag == word) else {
            return Err(ArgError::UnknownFlag(word.to_owned()));
        };
        if found.is_some_and(|old| old != value) {
            return Err(ArgError::Invalid("only one flag can be given".to_owned()));
        }
        found = Some(value);
    }
    found.ok_or_else(|| {
        let names: Vec<&str> = flags.iter().map(|(flag, _)| *flag).collect();
        ArgError::Invalid(format!("expected one of {}", names.join(", ")))
    })
}

/// The edit's text in `range`, `None` when the range is off the buffer.
fn text_in(edit: &FieldEdit, range: Range<usize>) -> Option<&str> {
    edit.buffer().get(range)
}

/// Puts `range` of the edit on the clipboard and deletes it, the cursor
/// where it began.
fn cut(edit: &mut FieldEdit, clipboard: &mut Clipboard, range: Range<usize>) {
    if let Some(text) = text_in(edit, range.clone()) {
        clipboard.set_text(text, false);
    }
    edit.replace_range(range, "");
}

/// Flashes what a yank put on the clipboard: its first line, cut to 24
/// characters.
fn flash_yanked(editor: &mut Editor) {
    let text = editor.clipboard.text();
    let preview = pytext::splitlines(text).next().unwrap_or_default();
    let message = match preview.char_indices().nth(24) {
        _ if preview.is_empty() => "yanked".to_owned(),
        Some((at, _)) => format!("yanked: {}", &preview[..at]),
        None => format!("yanked: {preview}"),
    };
    editor.flash(message);
}

/// Writes the edit back in the running command's undo step, then goes
/// to `mode`.
fn commit_to(cx: &mut Cx<'_>, mode: VimMode) -> CommandResult {
    let committed = crate::cmd::field_base::commit(cx);
    cx.editor_mut().set_mode(mode);
    committed
}

#[cfg(test)]
mod testing {
    //! What the field modules' tests share.

    use std::ops::Range;

    use crate::cmd::{self, ArgError, Argv, FieldMotion, Handler, ParseArgs, Registry, Spec};
    use crate::field_edit::{FieldEdit, FieldName};
    use crate::session::Core;
    use crate::state::VimMode;

    /// A field motion spanning the bytes its two words give (`span 2 5`),
    /// standing in for the `field_motion` module's.
    struct Bytes;

    impl ParseArgs for Bytes {
        type Args<'a> = Range<usize>;

        fn parse(&self, argv: Argv<'_>) -> Result<Range<usize>, ArgError> {
            let word = |index| {
                argv.get(index)
                    .and_then(|word: &str| word.parse().ok())
                    .ok_or_else(|| ArgError::Invalid("expected two offsets".to_owned()))
            };
            Ok(word(0)?..word(1)?)
        }
    }

    impl FieldMotion for Bytes {
        fn range(
            &self,
            _: &FieldEdit,
            _: Option<&str>,
            _: Option<u32>,
            range: Range<usize>,
        ) -> Option<Range<usize>> {
            Some(range)
        }

        fn navigate(
            &self,
            edit: &mut FieldEdit,
            _: VimMode,
            _: Option<u32>,
            range: Range<usize>,
        ) -> bool {
            edit.set_cursor(range.start);
            true
        }
    }

    /// One line of text `text`, a field edit of it with the cursor at
    /// byte `cursor` in text normal mode, every built-in command and the
    /// `span` motion.
    pub(super) fn setup(text: &str, cursor: usize) -> (Core, Registry) {
        setup_field(FieldName::Text, text, cursor)
    }

    /// [`setup`] for `field` of the line.
    pub(super) fn setup_field(field: FieldName, text: &str, cursor: usize) -> (Core, Registry) {
        let (mut core, mut registry) = cmd::testing::setup(1);
        registry
            .register(Spec::new("span").hidden(), Handler::field_motion(Bytes))
            .unwrap();
        let subs = &mut core.documents.active_mut().unwrap().document.subs;
        field.set(subs.line_mut(0), text);
        let edit = FieldEdit::new(field, 0, text.to_owned(), cursor);
        core.editor.modal.field_edit = Some(edit);
        core.editor.modal.mode = VimMode::TextNormal;
        (core, registry)
    }

    /// Runs command `name` with `words`, as a key would.
    pub(super) fn run(core: &mut Core, registry: &Registry, name: &str, words: &[&str]) {
        run_counted(core, registry, name, None, words);
    }

    pub(super) fn run_counted(
        core: &mut Core,
        registry: &Registry,
        name: &str,
        count: Option<u32>,
        words: &[&str],
    ) {
        let id = registry.resolve(name).unwrap();
        cmd::run(core, registry, id, count, Argv::Strs(words)).unwrap();
    }

    /// Runs field operator `name` on bytes `range`.
    pub(super) fn operate(core: &mut Core, registry: &Registry, name: &str, range: Range<usize>) {
        let (start, end) = (range.start.to_string(), range.end.to_string());
        let operator = registry.resolve(name).unwrap();
        let motion = registry.resolve("span").unwrap();
        let words = [start.as_str(), end.as_str()];
        let ran =
            cmd::apply_field_operator(core, registry, operator, motion, None, Argv::Strs(&words));
        assert_eq!(ran, Ok(true));
    }

    pub(super) fn edit(core: &Core) -> &FieldEdit {
        core.editor.modal.field_edit.as_ref().unwrap()
    }

    pub(super) fn edit_mut(core: &mut Core) -> &mut FieldEdit {
        core.editor.modal.field_edit.as_mut().unwrap()
    }

    /// The buffer and the cursor.
    pub(super) fn state(core: &Core) -> (&str, usize) {
        (edit(core).buffer(), edit(core).cursor())
    }

    /// The line's text as written back.
    pub(super) fn text(core: &Core) -> String {
        cmd::testing::texts(core).remove(0)
    }

    pub(super) fn clipboard(core: &Core) -> (&str, bool) {
        let clipboard = &core.editor.clipboard;
        (clipboard.text(), clipboard.linewise())
    }

    pub(super) fn undo(core: &mut Core, registry: &Registry) {
        cmd::testing::ex(core, registry, "undo");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::field::testing;

    #[test]
    fn one_flag_takes_exactly_one() {
        let flags = [("--before", true), ("--after", false)];
        let parse = |words: &[&str]| one_flag(Argv::Strs(words), &flags);
        assert_eq!(parse(&["--after", "extra"]), Ok(false));
        assert_eq!(parse(&["--before", "--before"]), Ok(true));
        assert!(parse(&[]).is_err());
        assert!(parse(&["--before", "--after"]).is_err());
        assert!(parse(&["--sideways"]).is_err());
    }

    #[test]
    fn a_yank_flashes_its_first_line_cut_short() {
        let (mut core, _) = testing::setup("", 0);
        let mut flashed = |text: &str| {
            core.editor.clipboard.set_text(text, false);
            flash_yanked(&mut core.editor);
            core.editor.flash.clone().unwrap()
        };
        assert_eq!(flashed("ab\ncd"), "yanked: ab");
        assert_eq!(flashed("\nab"), "yanked");
        assert_eq!(flashed(""), "yanked");
        let long = "é".repeat(30);
        assert_eq!(flashed(&long), format!("yanked: {}", "é".repeat(24)));
    }
}
