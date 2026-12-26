//! The first real commands, one of each kind, and the glue the input
//! layer needs: ports of `:set` (`set_commands.py`), `undo`/`redo`
//! (`undo_commands.py`), the `relative` motion (`grid_motions.py`), the
//! `sub_delete` operator (`grid_operators.py`), `enter_mode`
//! (`grid_commands.py`) and the command line's `cmdline_*` commands.
//!
//! Differences from Python: `enter_mode` knows normal, timing, visual and
//! `command_line` (search and the field editor are not ported yet); the
//! `:set` list goes to [`Editor::overlay`] as plain rows. There is no
//! clipboard yet, so `cmdline_paste` (`<c-v>`) fails, saying so, until
//! yank and paste are ported.

use std::borrow::Cow;

use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Edit, Handler, Motion, Operator, ParseArgs, Registry,
    Span, Spec, Top, TopLevel, ex, no_args,
};
use crate::command_line::CommandLineState;
use crate::document::{Document, Selection};
use crate::editor::{Editor, Overlay};
use crate::settings::{
    Settings, SettingsError, Value, is_bool_setting, iter_setting_names, needs_restart,
};
use crate::state::VimMode;

/// Adds the built-in commands to `registry`.
pub fn register(registry: &mut Registry) -> Result<(), CommandError> {
    let commands = [
        (
            Spec::new("set").describe("show or change settings, as vim's :set"),
            Handler::edit(Set),
        ),
        (
            Spec::new("undo")
                .alias("u")
                .requires_count()
                .describe("undo the last change (count times)"),
            Handler::top_level(Undo { redo: false }),
        ),
        (
            Spec::new("redo")
                .alias("red")
                .requires_count()
                .describe("redo the last undone change (count times)"),
            Handler::top_level(Undo { redo: true }),
        ),
        (
            Spec::new("relative")
                .hidden()
                .describe("move the cursor by N lines"),
            Handler::motion(Relative),
        ),
        (
            Spec::new("sub_delete")
                .alias("d")
                .describe("delete the subtitle lines covered by a motion or selection"),
            Handler::operator(SubDelete),
        ),
        (
            Spec::new("enter_mode").describe("switch to the given editor mode"),
            Handler::edit(EnterMode),
        ),
        (
            Spec::new("cmdline_execute")
                .hidden()
                .describe("run the command line"),
            Handler::top_level(CmdlineExecute),
        ),
        (
            Spec::new("cmdline_complete")
                .hidden()
                .describe("complete the command line's current word"),
            Handler::edit(CmdlineComplete),
        ),
        (
            Spec::new("cmdline_paste")
                .hidden()
                .describe("paste the clipboard into the command line"),
            Handler::edit(CmdlinePaste),
        ),
    ];
    for (spec, handler) in commands {
        registry.register(spec, handler)?;
    }
    for (edit, name, description) in CmdlineEdit::ALL {
        registry.register(
            Spec::new(name).hidden().describe(description),
            Handler::edit(edit),
        )?;
    }
    Ok(())
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "used as `map_err(failed)`, which passes the error by value"
)]
fn failed(error: SettingsError) -> CommandError {
    CommandError::Failed(error.to_string())
}

struct Set;

impl ParseArgs for Set {
    type Args<'a> = Argv<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Argv<'a>, String> {
        Ok(argv)
    }

    fn arg_candidates(&self, _: &Editor) -> Vec<Cow<'static, str>> {
        std::iter::once("all")
            .chain(iter_setting_names())
            .map(Cow::Borrowed)
            .collect()
    }
}

impl Set {
    fn flash_value(editor: &mut Editor, name: &str) -> CommandResult {
        let mut message = editor.settings.format(name).map_err(failed)?;
        if needs_restart(name).map_err(failed)? {
            message.push_str(" (takes effect after a restart)");
        }
        editor.flash(message);
        Ok(())
    }

    fn set(editor: &mut Editor, name: &str, value: &str) -> CommandResult {
        editor.settings.set_by_name(name, value).map_err(failed)?;
        Self::flash_value(editor, name)
    }

    fn show_list(editor: &mut Editor, title: &str, names: impl Iterator<Item = &'static str>) {
        let rows = names
            .filter_map(|name| editor.settings.format(name).ok())
            .collect();
        editor.overlay = Some(Overlay {
            title: title.to_owned(),
            rows,
        });
        editor.set_mode(VimMode::Overlay);
    }

    fn apply(editor: &mut Editor, arg: &str) -> CommandResult {
        if let Some((name, value)) = arg.split_once('=') {
            return Self::set(editor, name, value);
        }
        let is_bool = |name: &str| is_bool_setting(name).map_err(failed);
        let name = if let Some(name) = arg.strip_suffix('?') {
            is_bool(name)?;
            name
        } else if let Some(name) = arg.strip_suffix('&') {
            editor.settings.reset_by_name(name).map_err(failed)?;
            name
        } else if let Some(name) = arg.strip_suffix('!').or_else(|| arg.strip_prefix("inv")) {
            if !is_bool(name)? {
                return Err(CommandError::Failed(format!(
                    "Not an on/off setting: {name}"
                )));
            }
            let on = editor.settings.get_by_name(name).map_err(failed)? == Value::Bool(true);
            editor
                .settings
                .set_by_name(name, if on { "false" } else { "true" })
                .map_err(failed)?;
            name
        } else if let Some(name) = arg
            .strip_prefix("no")
            .filter(|name| is_bool_setting(name) == Ok(true))
        {
            editor.settings.set_by_name(name, "false").map_err(failed)?;
            name
        } else {
            if is_bool(arg)? {
                editor.settings.set_by_name(arg, "true").map_err(failed)?;
            }
            arg
        };
        Self::flash_value(editor, name)
    }
}

impl Edit for Set {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, args: Argv<'_>) -> CommandResult {
        let editor = cx.editor_mut();
        match (args.get(0), args.get(1), args.len()) {
            (None, _, _) => {
                let defaults = Settings::default();
                let mut changed = iter_setting_names()
                    .filter(|name| {
                        editor.settings.get_by_name(name).ok() != defaults.get_by_name(name).ok()
                    })
                    .peekable();
                if changed.peek().is_none() {
                    editor.flash("No settings changed from their defaults");
                    return Ok(());
                }
                let mut names: Vec<&'static str> = changed.collect();
                names.sort_unstable();
                Self::show_list(editor, "Changed settings", names.into_iter());
                Ok(())
            }
            (Some("all"), None, _) => {
                let mut names: Vec<&'static str> = iter_setting_names().collect();
                names.sort_unstable();
                Self::show_list(editor, "All settings", names.into_iter());
                Ok(())
            }
            (Some(name), Some(value), 2) if !name.contains('=') && !value.contains('=') => {
                Self::set(editor, name, value)
            }
            _ => args.iter().try_for_each(|arg| Self::apply(editor, arg)),
        }
    }
}

struct Undo {
    redo: bool,
}

impl ParseArgs for Undo {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl TopLevel for Undo {
    fn run(&self, top: Top<'_>, count: Option<u32>, (): ()) -> CommandResult {
        let Some(open) = top.core.documents.active_mut() else {
            return Ok(());
        };
        for _ in 0..count.unwrap_or(1) {
            let moved = if self.redo {
                open.history.redo(&mut open.document)
            } else {
                open.history.undo(&mut open.document)
            };
            if !moved {
                top.core.editor.flash(if self.redo {
                    "Already at newest change"
                } else {
                    "Already at oldest change"
                });
                break;
            }
        }
        Ok(())
    }

    /// Run by another command: the step's token refuses, so the undo
    /// happens once, at the top, or not at all.
    fn run_nested(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> Option<CommandResult> {
        let step = cx.in_command();
        let refused = if self.redo { step.redo() } else { step.undo() };
        Some(refused.map(drop).map_err(CommandError::Undo))
    }
}

/// `relative N`: N lines down (up when negative), times the count.
struct Relative;

impl ParseArgs for Relative {
    type Args<'a> = isize;

    fn parse(&self, argv: Argv<'_>) -> Result<isize, String> {
        match (argv.get(0), argv.len()) {
            (Some(word), 1) => word.parse().map_err(|_| format!("not a number: {word}")),
            _ => Err("expected one number".to_owned()),
        }
    }
}

impl Motion for Relative {
    fn target(
        &self,
        document: &Document,
        _: &Editor,
        count: Option<u32>,
        delta: isize,
    ) -> Option<usize> {
        let subs = &document.subs;
        if subs.count() == 0 {
            return None;
        }
        let count = isize::try_from(count.unwrap_or(1)).unwrap_or(isize::MAX);
        let current = subs.current_sub().unwrap_or(0);
        Some(subs.clamp_index(current.saturating_add_signed(delta.saturating_mul(count))))
    }
}

struct SubDelete;

impl ParseArgs for SubDelete {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Operator for SubDelete {
    fn run(&self, cx: &mut Cx<'_>, span: Span, count: Option<u32>, (): ()) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
        let Some(current) = subs.current_sub() else {
            return Ok(());
        };
        match span {
            Span::Doubled if subs.selection.is_some() => {
                let indices = subs.target_indices();
                subs.delete_indices(indices);
                if editor.mode == VimMode::Visual {
                    editor.set_mode(VimMode::Normal);
                }
            }
            Span::Doubled => {
                let count = count.unwrap_or(1).max(1) as usize;
                let end = subs.clamp_index(current.saturating_add(count - 1));
                subs.delete_range(current, end);
            }
            Span::To(target) => subs.delete_range(current, target),
        }
        Ok(())
    }
}

struct EnterMode;

impl ParseArgs for EnterMode {
    type Args<'a> = VimMode;

    fn parse(&self, argv: Argv<'_>) -> Result<VimMode, String> {
        let mode = match (argv.get(0), argv.len()) {
            (Some(word), 1) => VimMode::from_name(word),
            _ => return Err("expected a mode".to_owned()),
        };
        match mode {
            Some(
                mode @ (VimMode::Normal | VimMode::Timing | VimMode::Visual | VimMode::CommandLine),
            ) => Ok(mode),
            _ => Err(format!("unknown mode: {}", argv.get(0).unwrap_or_default())),
        }
    }

    fn arg_candidates(&self, _: &Editor) -> Vec<Cow<'static, str>> {
        ["normal", "timing", "visual", "command_line"]
            .map(Cow::Borrowed)
            .to_vec()
    }
}

impl Edit for EnterMode {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, mode: VimMode) -> CommandResult {
        let (document, editor, _) = cx.parts();
        match mode {
            VimMode::CommandLine => editor.enter_command_line(),
            VimMode::Visual => {
                editor.input.clear();
                if let Some(subs) = document.map(|document| &mut document.subs)
                    && subs.count() > 0
                {
                    let current = subs.current_sub().unwrap_or(0);
                    subs.set_current(Some(current));
                    subs.selection = Some(Selection::range(current, current));
                }
                editor.set_mode(VimMode::Visual);
            }
            mode => {
                editor.input.clear();
                editor.command_line = None;
                editor.overlay = None;
                editor.set_mode(mode);
            }
        }
        Ok(())
    }
}

/// The commands that edit the command line's own text
/// (`command_line_edit_commands.py`).
#[derive(Clone, Copy)]
enum CmdlineEdit {
    Cancel,
    MoveLeft,
    MoveRight,
    MoveHome,
    MoveEnd,
    DeleteBackward,
    DeleteForward,
    MoveWordLeft,
    MoveWordRight,
    DeletePreviousWord,
    DeleteToStart,
    HistoryPrevious,
    HistoryNext,
}

impl CmdlineEdit {
    const ALL: [(Self, &'static str, &'static str); 13] = [
        (
            Self::Cancel,
            "cmdline_cancel",
            "cancel the command line and return to the previous mode",
        ),
        (
            Self::MoveLeft,
            "cmdline_move_left",
            "move the command line cursor left",
        ),
        (
            Self::MoveRight,
            "cmdline_move_right",
            "move the command line cursor right",
        ),
        (
            Self::MoveHome,
            "cmdline_move_home",
            "move the command line cursor to the start",
        ),
        (
            Self::MoveEnd,
            "cmdline_move_end",
            "move the command line cursor to the end",
        ),
        (
            Self::DeleteBackward,
            "cmdline_delete_backward",
            "delete the character before the cursor",
        ),
        (
            Self::DeleteForward,
            "cmdline_delete_forward",
            "delete the character under the cursor",
        ),
        (
            Self::MoveWordLeft,
            "cmdline_move_word_left",
            "move the cursor one word left",
        ),
        (
            Self::MoveWordRight,
            "cmdline_move_word_right",
            "move the cursor one word right",
        ),
        (
            Self::DeletePreviousWord,
            "cmdline_delete_previous_word",
            "delete the word before the cursor",
        ),
        (
            Self::DeleteToStart,
            "cmdline_delete_to_start",
            "delete from the cursor to the start of the line",
        ),
        (
            Self::HistoryPrevious,
            "cmdline_history_previous",
            "recall the previous command line history entry",
        ),
        (
            Self::HistoryNext,
            "cmdline_history_next",
            "recall the next command line history entry",
        ),
    ];
}

impl CmdlineEdit {
    /// One edit of the line's text; the others do nothing here.
    fn edit(self, line: &mut CommandLineState) {
        match self {
            Self::MoveLeft => line.move_left(),
            Self::MoveRight => line.move_right(),
            Self::MoveHome => line.move_home(),
            Self::MoveEnd => line.move_end(),
            Self::DeleteBackward => line.delete_backward(),
            Self::DeleteForward => line.delete_forward(),
            Self::MoveWordLeft => line.move_word_left(),
            Self::MoveWordRight => line.move_word_right(),
            Self::DeletePreviousWord => line.delete_previous_word(),
            Self::DeleteToStart => line.delete_to_start(),
            Self::Cancel | Self::HistoryPrevious | Self::HistoryNext => {}
        }
    }
}

impl ParseArgs for CmdlineEdit {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Edit for CmdlineEdit {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, (): ()) -> CommandResult {
        let editor = cx.editor_mut();
        let times = count.unwrap_or(1);
        match self {
            Self::Cancel => {
                editor.leave_command_line();
            }
            Self::HistoryPrevious | Self::HistoryNext => {
                for _ in 0..times {
                    editor.step_history(matches!(self, Self::HistoryPrevious));
                }
            }
            Self::MoveHome | Self::MoveEnd | Self::DeleteToStart => {
                if let Some(line) = editor.command_line.as_mut() {
                    self.edit(line);
                }
            }
            _ => {
                if let Some(line) = editor.command_line.as_mut() {
                    for _ in 0..times {
                        self.edit(line);
                    }
                }
            }
        }
        Ok(())
    }
}

/// Completes the word at the command line's cursor: ex command names
/// first, then what the named command offers for its words.
struct CmdlineComplete;

impl ParseArgs for CmdlineComplete {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Edit for CmdlineComplete {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (_, editor, registry) = cx.parts();
        // out of the editor for the while, so the candidates can read it
        let Some(mut line) = editor.command_line.take() else {
            return Ok(());
        };
        line.complete(|command| match command {
            None => registry
                .ex_names()
                .into_iter()
                .map(|name| Cow::Owned(name.to_owned()))
                .collect(),
            Some(name) => registry
                .get(name)
                .filter(|entry| entry.spec.ex_visible)
                .map_or_else(Vec::new, |entry| entry.handler.arg_candidates(editor)),
        });
        editor.command_line = Some(line);
        Ok(())
    }
}

/// `<c-v>` on the command line; there is no clipboard to paste from yet.
struct CmdlinePaste;

impl ParseArgs for CmdlinePaste {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Edit for CmdlinePaste {
    fn run(&self, _: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        Err(CommandError::Failed(
            "cmdline_paste: there is no clipboard yet".to_owned(),
        ))
    }
}

struct CmdlineExecute;

impl ParseArgs for CmdlineExecute {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl TopLevel for CmdlineExecute {
    fn run(&self, top: Top<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let Some(line) = top.core.editor.leave_command_line() else {
            return Ok(());
        };
        top.core.editor.remember_command(&line);
        ex::execute(top.core, top.registry, line.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{SubsNamespace, SubtitleLine};
    use crate::keymap::CommandCatalog;
    use crate::session::Core;
    use crate::undo::UndoError;

    fn setup(lines: usize) -> (Core, Registry) {
        let mut registry = Registry::new();
        register(&mut registry).unwrap();
        let mut document = Document::new();
        document.subs = SubsNamespace::new(
            (0..lines)
                .map(|i| SubtitleLine::with_text(&i.to_string()))
                .collect(),
        );
        let mut core = Core::default();
        core.open(document);
        (core, registry)
    }

    fn ex(core: &mut Core, registry: &Registry, line: &str) {
        if let Err(error) = ex::execute(core, registry, line) {
            core.editor.flash(error.to_string());
        }
    }

    fn texts(core: &Core) -> Vec<String> {
        let subs = &core.documents.active().unwrap().document.subs;
        subs.iter().map(|line| line.text.clone()).collect()
    }

    // test_undo_commands.py

    #[test]
    fn undo_and_redo_a_ranged_delete() {
        let (mut core, registry) = setup(3);
        ex(&mut core, &registry, "1,1d");
        assert_eq!(texts(&core), ["1", "2"]);
        ex(&mut core, &registry, "undo");
        assert_eq!(texts(&core), ["0", "1", "2"]);
        ex(&mut core, &registry, "redo");
        assert_eq!(texts(&core), ["1", "2"]);
        ex(&mut core, &registry, "u");
        ex(&mut core, &registry, "red");
        assert_eq!(texts(&core), ["1", "2"]);
    }

    /// Runs `undo` from inside itself, after an edit.
    struct DeleteThenUndo;
    impl ParseArgs for DeleteThenUndo {
        type Args<'a> = ();
        fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
            no_args(argv)
        }
    }
    impl Edit for DeleteThenUndo {
        fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
            cx.run("sub_delete", None, Argv::NONE)?;
            cx.run("undo", None, Argv::NONE)
        }
    }

    #[test]
    fn undo_inside_a_command_is_refused_by_the_step() {
        let (mut core, mut registry) = setup(3);
        ex(&mut core, &registry, "1d");
        registry
            .register(Spec::new("delete_then_undo"), Handler::edit(DeleteThenUndo))
            .unwrap();
        let result = ex::execute(&mut core, &registry, "delete_then_undo");
        assert_eq!(result, Err(CommandError::Undo(UndoError::InsideCommand)));
        // the nested undo changed nothing; the delete before it is the step
        assert_eq!(texts(&core), ["2"]);
        assert_eq!(core.documents.active().unwrap().history.undo_len(), 2);
        ex(&mut core, &registry, "undo");
        assert_eq!(texts(&core), ["1", "2"]);
    }

    /// Runs the command it names from inside itself.
    struct Nested(&'static str);
    impl ParseArgs for Nested {
        type Args<'a> = ();
        fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
            no_args(argv)
        }
    }
    impl Edit for Nested {
        fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
            cx.run(self.0, None, Argv::NONE)
        }
    }

    #[test]
    fn nested_undo_is_refused_with_no_document_open_too() {
        let (mut core, mut registry) = setup(1);
        let commands = [("nested_undo", "undo"), ("nested_redo", "redo")];
        for (name, runs) in commands {
            let handler = Handler::edit(Nested(runs));
            registry.register(Spec::new(name), handler).unwrap();
        }
        let refused = Err(CommandError::Undo(UndoError::InsideCommand));
        for open in [true, false] {
            if !open {
                core.documents.close(0).unwrap();
            }
            for (name, _) in commands {
                assert_eq!(ex::execute(&mut core, &registry, name), refused, "{name}");
            }
        }
    }

    #[test]
    fn a_motion_records_no_undo_step() {
        let (mut core, registry) = setup(3);
        let id = registry.resolve("relative").unwrap();
        crate::cmd::run(&mut core, &registry, id, Some(2), Argv::Strs(&["1"])).unwrap();
        let open = core.documents.active().unwrap();
        assert_eq!(open.document.subs.current_sub(), Some(2));
        assert_eq!(open.history.undo_len(), 0);
    }

    #[test]
    fn a_new_edit_clears_redo_and_the_ends_flash() {
        let (mut core, registry) = setup(3);
        ex(&mut core, &registry, "undo");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Already at oldest change")
        );
        ex(&mut core, &registry, "1d");
        ex(&mut core, &registry, "undo");
        ex(&mut core, &registry, "2d");
        ex(&mut core, &registry, "redo");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Already at newest change")
        );
        assert_eq!(texts(&core), ["0", "2"]);
    }

    #[test]
    fn documents_undo_independently() {
        let (mut core, registry) = setup(2);
        let mut other = Document::new();
        other.subs = SubsNamespace::new(vec![SubtitleLine::with_text("x")]);
        let second = core.open(other);
        ex(&mut core, &registry, "1d");
        core.documents.set_active(Some(second)).unwrap();
        ex(&mut core, &registry, "undo");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Already at oldest change")
        );
        core.documents.set_active(Some(0)).unwrap();
        ex(&mut core, &registry, "undo");
        assert_eq!(texts(&core), ["0", "1"]);
    }

    #[test]
    fn undolevels_caps_the_history() {
        let (mut core, registry) = setup(5);
        ex(&mut core, &registry, "set undolevels=2");
        // the session's pump hands the new level to the histories; without
        // one, set it as the subscriber would
        let levels = core.undolevels();
        core.documents
            .active_mut()
            .unwrap()
            .history
            .set_levels(levels);
        for _ in 0..3 {
            ex(&mut core, &registry, "1d");
        }
        ex(&mut core, &registry, "3undo");
        ex(&mut core, &registry, "undo");
        ex(&mut core, &registry, "undo");
        ex(&mut core, &registry, "undo");
        assert_eq!(texts(&core), ["1", "2", "3", "4"]);
    }

    // test_vim_cmdline.py, the :set forms

    #[test]
    fn set_forms() {
        let (mut core, registry) = setup(1);
        let flash = |core: &Core| core.editor.flash.clone().unwrap_or_default();
        ex(&mut core, &registry, "set scrolloff=3");
        assert_eq!(
            (core.editor.settings.scrolloff, flash(&core).as_str()),
            (3, "scrolloff=3")
        );
        ex(&mut core, &registry, "set scrolloff 4");
        assert_eq!(core.editor.settings.scrolloff, 4);
        ex(&mut core, &registry, "set scrolloff&");
        assert_eq!(
            core.editor.settings.scrolloff,
            Settings::default().scrolloff
        );
        let flag = iter_setting_names()
            .find(|name| is_bool_setting(name) == Ok(true) && !needs_restart(name).unwrap())
            .unwrap();
        let value = |core: &Core| core.editor.settings.get_by_name(flag).unwrap();
        ex(&mut core, &registry, &format!("set no{flag}"));
        assert_eq!(value(&core), Value::Bool(false));
        ex(&mut core, &registry, &format!("set {flag}"));
        assert_eq!(value(&core), Value::Bool(true));
        ex(&mut core, &registry, &format!("set inv{flag}"));
        assert_eq!(value(&core), Value::Bool(false));
        ex(&mut core, &registry, &format!("set {flag}!"));
        assert_eq!(value(&core), Value::Bool(true));
        ex(&mut core, &registry, &format!("set {flag}?"));
        assert_eq!(flash(&core), format!("{flag}=True"));
        ex(&mut core, &registry, "set scrolloff!");
        assert_eq!(flash(&core), "Not an on/off setting: scrolloff");
        ex(&mut core, &registry, "set nosuch=1");
        assert_eq!(flash(&core), "Unknown setting: nosuch");
    }

    #[test]
    fn set_alone_lists_changed_settings() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "set");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("No settings changed from their defaults")
        );
        ex(&mut core, &registry, "set scrolloff=7");
        ex(&mut core, &registry, "set");
        let overlay = core.editor.overlay.clone().unwrap();
        assert_eq!(
            (overlay.title.as_str(), overlay.rows.as_slice()),
            ("Changed settings", ["scrolloff=7".to_owned()].as_slice())
        );
        assert_eq!(core.editor.mode, VimMode::Overlay);
        ex(&mut core, &registry, "set all");
        assert!(core.editor.overlay.as_ref().unwrap().rows.len() > 10);
    }

    /// Types `text` on a fresh command line, then runs `keys` on it.
    fn on_command_line(
        core: &mut Core,
        registry: &Registry,
        text: &str,
        keys: &[&str],
    ) -> CommandResult {
        core.editor.enter_command_line();
        let line = core.editor.command_line.as_mut().unwrap();
        line.insert_text(text);
        for key in keys {
            let id = registry.resolve(key).unwrap();
            crate::cmd::run(core, registry, id, None, Argv::NONE)?;
        }
        Ok(())
    }

    fn prompt(core: &Core) -> &str {
        core.editor.command_line.as_ref().unwrap().buffer()
    }

    #[test]
    fn tab_completes_names_and_words_and_cycles() {
        let (mut core, registry) = setup(1);
        let complete = ["cmdline_complete"];
        let cases = [
            ("en", &complete[..], "enter_mode"),
            ("set scrollo", &complete, "set scrolloff"),
            ("enter_mode vis", &complete, "enter_mode visual"),
            ("re", &complete, "red"),
            ("re", &[complete[0]; 2], "redo"),
            ("re", &[complete[0]; 3], "red"),
            // hidden commands are neither offered nor asked for words
            ("cmdline_ex", &complete, "cmdline_ex"),
            ("relative x", &complete, "relative x"),
        ];
        for (typed, keys, expected) in cases {
            on_command_line(&mut core, &registry, typed, keys).unwrap();
            assert_eq!(prompt(&core), expected, "{typed} {keys:?}");
        }
    }

    #[test]
    fn paste_says_there_is_no_clipboard() {
        let (mut core, registry) = setup(1);
        let result = on_command_line(&mut core, &registry, "e ", &["cmdline_paste"]);
        let message = result.unwrap_err().to_string();
        assert_eq!(message, "cmdline_paste: there is no clipboard yet");
        assert_eq!(prompt(&core), "e ");
    }

    #[test]
    fn the_command_line_executes_and_remembers() {
        let (mut core, registry) = setup(2);
        let id = |name| registry.resolve(name).unwrap();
        crate::cmd::run(
            &mut core,
            &registry,
            id("enter_mode"),
            None,
            Argv::Strs(&["command_line"]),
        )
        .unwrap();
        core.editor
            .command_line
            .as_mut()
            .unwrap()
            .insert_text("1d ");
        crate::cmd::run(
            &mut core,
            &registry,
            id("cmdline_execute"),
            None,
            Argv::NONE,
        )
        .unwrap();
        assert_eq!(texts(&core), ["1"]);
        assert_eq!(core.editor.mode, VimMode::Normal);
        assert_eq!(core.editor.command_history, ["1d "]);
        assert!(
            registry
                .check_args("enter_mode", &["overlay".to_owned()])
                .is_err()
        );
    }
}
