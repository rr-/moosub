//! The command line's own commands.
//!
//! `cmdline_paste` (`<c-v>`) pastes a register's text (the unnamed one,
//! or the one typed before the key).

use std::borrow::Cow;

use crate::cmd::ArgError;
use crate::cmd::{
    self, Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry, Spec, Top,
    TopLevel, ex, no_args,
};
use crate::command_line::{CommandLineState, SEARCH_PROMPTS};

/// The commands that edit the command line's own text
/// (`command_line_edit_commands.py`).
#[derive(Clone, Copy)]
pub(super) enum CmdlineEdit {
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
    pub(super) const ALL: [(Self, &'static str, &'static str); 13] = [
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

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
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
                if let Some(line) = editor.modal.command_line.as_mut() {
                    self.edit(line);
                }
            }
            _ => {
                if let Some(line) = editor.modal.command_line.as_mut() {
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
#[derive(Default)]
pub(super) struct CmdlineComplete;

command!(
    CmdlineComplete,
    AsEdit,
    "cmdline_complete",
    "complete the command line's current word",
    hidden
);

no_args!(CmdlineComplete);

impl Edit for CmdlineComplete {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (_, editor, registry) = cx.parts();
        // out of the editor for the while, so the candidates can read it
        // a search completes nothing
        let Some(mut line) = editor.modal.command_line.take_if(|line| !line.is_search()) else {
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
        editor.modal.command_line = Some(line);
        Ok(())
    }
}

/// `<c-v>` on the command line: pastes the register's text.
#[derive(Default)]
pub(super) struct CmdlinePaste;

command!(
    CmdlinePaste,
    AsEdit,
    "cmdline_paste",
    "paste the clipboard into the command line",
    hidden
);

no_args!(CmdlinePaste);

impl Edit for CmdlinePaste {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let editor = cx.editor_mut();
        let text = editor.register_content().text().to_owned();
        let Some(line) = editor.modal.command_line.as_mut() else {
            return Ok(());
        };
        line.insert_text(&text);
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct CmdlineExecute;

command!(
    CmdlineExecute,
    AsTopLevel,
    "cmdline_execute",
    "run the command line",
    hidden
);

no_args!(CmdlineExecute);

impl TopLevel for CmdlineExecute {
    fn run(&self, top: Top<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let editor = &mut top.core.editor;
        let prompt = editor.modal.command_line.as_ref().map(|line| line.prompt);
        let Some(line) = editor.leave_command_line() else {
            return Ok(());
        };
        if !prompt.is_some_and(|prompt| SEARCH_PROMPTS.contains(&prompt)) {
            editor.remember_command(&line);
            return ex::execute(top.core, top.registry, line.trim());
        }
        // Python's `_execute_search`: from where the cursor is
        let query = line.trim();
        if query.is_empty() || top.core.documents.active().is_none() {
            return Ok(());
        }
        editor.remember_search(query);
        query.clone_into(&mut editor.search.query);
        editor.search.backward = prompt == Some("?");
        let id = top.registry.resolve_ex("search_next")?;
        cmd::run(top.core, top.registry, id, None, Argv::Strs(&["--all"]))
    }
}

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<CmdlineExecute>()?;
    registry.add::<CmdlineComplete>()?;
    registry.add::<CmdlinePaste>()?;
    registry.register_all(CmdlineEdit::ALL.map(|(edit, name, description)| {
        (
            Spec::new(name).hidden().describe(description),
            Handler::edit(edit),
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::Registry;
    use crate::cmd::testing::{setup, texts};
    use crate::keymap::CommandCatalog;
    use crate::session::Core;
    use crate::state::VimMode;

    /// Types `text` on a fresh command line, then runs `keys` on it.
    fn on_command_line(
        core: &mut Core,
        registry: &Registry,
        text: &str,
        keys: &[&str],
    ) -> CommandResult {
        core.editor.enter_command_line();
        let line = core.editor.modal.command_line.as_mut().unwrap();
        line.insert_text(text);
        for key in keys {
            let id = registry.resolve(key).unwrap();
            cmd::run(core, registry, id, None, Argv::NONE)?;
        }
        Ok(())
    }

    fn prompt(core: &Core) -> &str {
        core.editor.modal.command_line.as_ref().unwrap().buffer()
    }

    #[test]
    fn tab_completes_names_and_words_and_cycles() {
        let (mut core, registry) = setup(1);
        let complete = ["cmdline_complete"];
        let cases = [
            ("ent", &complete[..], "enter_mode"),
            ("set scrollo", &complete, "set scrolloff"),
            ("enter_mode vis", &complete, "enter_mode visual"),
            ("red", &complete, "red"),
            ("red", &[complete[0]; 2], "redo"),
            ("red", &[complete[0]; 3], "red"),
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
    fn paste_inserts_the_register_text() {
        let (mut core, registry) = setup(1);
        on_command_line(&mut core, &registry, "e ", &["cmdline_paste"]).unwrap();
        assert_eq!(prompt(&core), "e ");
        core.editor.registers.set_unnamed("file.moo", false);
        core.editor.enter_command_line();
        on_command_line(&mut core, &registry, "e ", &["cmdline_paste"]).unwrap();
        assert_eq!(prompt(&core), "e file.moo");
    }

    #[test]
    fn the_command_line_executes_and_remembers() {
        let (mut core, registry) = setup(2);
        let id = |name| registry.resolve(name).unwrap();
        cmd::run(
            &mut core,
            &registry,
            id("enter_mode"),
            None,
            Argv::Strs(&["command_line"]),
        )
        .unwrap();
        core.editor
            .modal
            .command_line
            .as_mut()
            .unwrap()
            .insert_text("1d ");
        cmd::run(
            &mut core,
            &registry,
            id("cmdline_execute"),
            None,
            Argv::NONE,
        )
        .unwrap();
        assert_eq!(texts(&core), ["1"]);
        assert_eq!(core.editor.modal.mode, VimMode::Normal);
        assert_eq!(core.editor.command_history, ["1d "]);
        assert!(
            registry
                .check_args("enter_mode", &["overlay".to_owned()])
                .is_err()
        );
    }
}
