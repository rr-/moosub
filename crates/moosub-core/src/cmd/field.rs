//! The field editor's commands, operators and visual-mode commands: with
//! the helpers they use.
//!
//! Differences from Python:
//!
//! - A command with no field being edited does nothing, where Python's
//!   `require_field_edit` asserts.
//! - The deleting commands put what they cut on the clipboard straight
//!   from its range; Python works it out afterwards by diffing the buffer
//!   (`diff_deleted_text`), which picks another copy of the text when the
//!   cut repeats what is around it.
//! - `exit_to_grid` and `abort_edit` leave for normal mode, which
//!   [`Core::sync_merged_edit`](crate::session::Core::sync_merged_edit)
//!   reopens as a text edit of the current line (merged normal mode).

mod commands;
mod format;
mod helpers;
mod operators;
mod visual;

use std::ops::Range;

use crate::cmd::ArgError;
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry, Spec};
use crate::editor::Editor;
use crate::field_edit::FieldEdit;
use crate::lines::split_lines;
use crate::registers::{RegisterName, Registers, WriteKind};
use crate::state::VimMode;

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all(
        commands::all()
            .chain(operators::all())
            .chain(format::all())
            .chain(visual::all())
            .chain(visual::block()),
    )?;
    commands::register(registry)?;
    format::register(registry)?;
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

/// Puts `range` of the edit in register `name` as `kind`: charwise, or
/// when a linewise motion spans it ([`FieldEdit::linewise_rows`]) as
/// those rows, each ending in a newline, as `yy` keeps them. `None` when
/// the range is off the buffer.
fn store<'a>(
    edit: &'a FieldEdit,
    registers: &mut Registers,
    name: RegisterName,
    kind: WriteKind,
    range: Range<usize>,
) -> Option<&'a str> {
    let text = text_in(edit, range)?;
    match edit.linewise_rows {
        Some((first, last)) => {
            let mut rows = String::new();
            for row in edit.lines().skip(first).take(last - first + 1) {
                rows.push_str(row);
                rows.push('\n');
            }
            registers.set_text(name, kind, &rows, true);
        }
        None => registers.set_text(name, kind, text, false),
    }
    Some(text)
}

/// Puts `range` of the edit in register `name` (see [`store`]) and
/// deletes it, the cursor where it began, or after whole rows on the
/// start of the row now there.
fn cut(edit: &mut FieldEdit, registers: &mut Registers, name: RegisterName, range: Range<usize>) {
    store(edit, registers, name, WriteKind::Delete, range.clone());
    let start = range.start;
    edit.replace_range(range, "");
    if edit.linewise_rows.is_some() {
        let (row_start, _) = edit.line_bounds(start.min(edit.buffer().len()));
        edit.set_cursor(row_start);
    }
}

/// What flashes after a yank of `text`: its first line, cut to 24
/// characters.
fn yanked_message(text: &str) -> String {
    let preview = split_lines(text).next().unwrap_or_default();
    match preview.char_indices().nth(24) {
        _ if preview.is_empty() => "yanked".to_owned(),
        Some((at, _)) => format!("yanked: {}", &preview[..at]),
        None => format!("yanked: {preview}"),
    }
}

/// Puts `text` in the register the running command is for, as a yank,
/// and flashes it.
fn yank_text(editor: &mut Editor, text: &str, linewise: bool) {
    let name = editor.register();
    editor
        .registers
        .set_text(name, WriteKind::Yank, text, linewise);
    editor.flash(yanked_message(text));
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
        let register = core.editor.registers.unnamed();
        (register.text(), register.linewise())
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
            yank_text(&mut core.editor, text, false);
            core.editor.flash.clone().unwrap()
        };
        assert_eq!(flashed("ab\ncd"), "yanked: ab");
        assert_eq!(flashed("\nab"), "yanked");
        assert_eq!(flashed(""), "yanked");
        let long = "é".repeat(30);
        assert_eq!(flashed(&long), format!("yanked: {}", "é".repeat(24)));
    }
}
