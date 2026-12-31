//! The subtitle grid's commands.
//!
//! Differences from Python: `move`, `move_visual`, `start_operator` and
//! `apply_operator` are no commands: the key loop (`input.rs`) does them
//! itself, and a bound sequence's `move <motion>` step runs the motion
//! ([`crate::keymap::MOVE`]).
//!
//! What times lines from the video's playhead is Lua: the repo's
//! `commands/boundaries.lua`.

mod args;
mod field;
mod navigation;
mod once;
pub(crate) mod paste;
mod view;

pub use crate::cmd::grid::once::enter_timing_once;

use std::borrow::Cow;

use crate::cmd::ArgError;
use crate::cmd::Argv;
use crate::cmd::{CommandError, CommandResult, Cx, Edit, ParseArgs, Registry, field_base};
use crate::document::Selection;
use crate::editor::Editor;
use crate::state::VimMode;

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<EnterMode>()?;
    navigation::register(registry)?;
    once::register(registry)?;
    paste::register(registry)?;
    view::register(registry)?;
    field::register(registry)
}

#[derive(Default)]
struct EnterMode;

command!(
    EnterMode,
    AsEdit,
    "enter_mode",
    "switch to the given editor mode"
);

/// Where `enter_mode` goes: a mode, or the search prompt.
#[derive(Clone, Copy)]
enum ModeTarget {
    Mode(VimMode),
    /// `/`, or `?` upward (`backward`).
    Search {
        backward: bool,
    },
}

const MODE_NAMES: [&str; 6] = [
    "normal",
    "timing",
    "visual",
    "command_line",
    "search",
    "search_backward",
];

impl ParseArgs for EnterMode {
    type Args<'a> = ModeTarget;

    fn parse(&self, argv: Argv<'_>) -> Result<ModeTarget, ArgError> {
        let (Some(word), 1) = (argv.get(0), argv.len()) else {
            return Err(ArgError::Invalid("expected a mode".to_owned()));
        };
        match word {
            "search" => Ok(ModeTarget::Search { backward: false }),
            "search_backward" => Ok(ModeTarget::Search { backward: true }),
            _ => match VimMode::from_name(word) {
                Some(
                    mode @ (VimMode::Normal
                    | VimMode::Timing
                    | VimMode::Visual
                    | VimMode::CommandLine),
                ) => Ok(ModeTarget::Mode(mode)),
                _ => Err(ArgError::Invalid(format!("unknown mode: {word}"))),
            },
        }
    }

    fn arg_candidates(&self, _: &Editor) -> Vec<Cow<'static, str>> {
        MODE_NAMES.map(Cow::Borrowed).to_vec()
    }
}

impl Edit for EnterMode {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, target: ModeTarget) -> CommandResult {
        let mode = match target {
            ModeTarget::Mode(mode) => mode,
            ModeTarget::Search { backward } => {
                // what was typed into the field is kept, as Python commits it
                if cx.editor().modal.field_edit.is_some() {
                    field_base::commit(cx)?;
                }
                cx.editor_mut().enter_search(backward, count);
                return Ok(());
            }
        };
        let (document, editor, _) = cx.parts();
        match mode {
            VimMode::CommandLine => {
                editor.enter_command_line();
                // vim's 3: opens with the range of that many lines, .,.+2
                if let Some(count) = count
                    && let Some(line) = editor.modal.command_line.as_mut()
                {
                    line.insert_text(&match count {
                        0 | 1 => ".".to_owned(),
                        n => format!(".,.+{}", n - 1),
                    });
                }
            }
            VimMode::Visual => {
                editor.modal.input.clear();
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
                editor.modal.input.clear();
                editor.modal.command_line = None;
                editor.modal.overlay = None;
                editor.set_mode(mode);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod testing {
    use crate::cmd::{self, Argv, Registry};
    use crate::session::Core;

    /// Runs ex `line` as the tests' `ex` does, except that a count glued to
    /// the command's name (`3sub_move --below`) is a count, as a key press
    /// gives it, not the line range it would be on the command line.
    pub(super) fn ex(core: &mut Core, registry: &Registry, line: &str) {
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        let glued = line[digits..].starts_with(|c: char| c.is_ascii_alphabetic());
        if digits == 0 || !glued {
            return cmd::testing::ex(core, registry, line);
        }
        let count = line[..digits].parse().unwrap();
        let mut words = line[digits..].split_whitespace();
        let id = registry.resolve(words.next().unwrap()).unwrap();
        let words: Vec<&str> = words.collect();
        if let Err(error) = cmd::run(core, registry, id, Some(count), Argv::Strs(&words)) {
            core.editor.flash(error.to_string());
        }
    }
}
