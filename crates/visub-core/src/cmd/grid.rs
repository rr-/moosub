//! The subtitle grid's commands: port of
//! `bubblesub2/commands/grid_commands.py`.
//!
//! Differences from Python: `enter_mode` knows normal, timing, visual and
//! `command_line` (search and the field editor are not ported yet). Not
//! ported:
//!
//! - `move`, `move_visual`, `start_operator`, `apply_operator`: the key
//!   loop (`input.rs`) does them itself, as calls;
//! - `unglue_next`, `timing_once`: they arm state the key loop settles;
//! - `sub_paste`: there is no clipboard yet;
//! - everything on the video or audio: `toggle_pause`,
//!   `play_current_subtitle`, `play_region_around`, `sub_set_time`,
//!   `sub_seek_to_boundary`, `sub_seek_to_other_boundary`,
//!   `seek_relative`, `seek_to_keyframe`, `seek_to_scene_change`,
//!   `snap_to_keyframe`, `snap_to_scene_change`, `sub_place_at_frame`,
//!   `align`; and of what is ported, the frame steps, the timing preview
//!   and the playhead's default position for `split_sub` and
//!   `new_sub_at_pts`.

mod args;
mod boundaries;
mod cycle;
mod field;
mod lines;
mod navigation;
mod view;

use std::borrow::Cow;

use crate::cmd::ArgError;
use crate::cmd::Argv;
use crate::cmd::{CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::document::Selection;
use crate::editor::Editor;
use crate::state::VimMode;

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<EnterMode>()?;
    lines::register(registry)?;
    boundaries::register(registry)?;
    navigation::register(registry)?;
    view::register(registry)?;
    registry.register_all(cycle::commands())?;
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

impl ParseArgs for EnterMode {
    type Args<'a> = VimMode;

    fn parse(&self, argv: Argv<'_>) -> Result<VimMode, ArgError> {
        let mode = match (argv.get(0), argv.len()) {
            (Some(word), 1) => VimMode::from_name(word),
            _ => return Err(ArgError::Invalid("expected a mode".to_owned())),
        };
        match mode {
            Some(
                mode @ (VimMode::Normal | VimMode::Timing | VimMode::Visual | VimMode::CommandLine),
            ) => Ok(mode),
            _ => Err(ArgError::Invalid(format!(
                "unknown mode: {}",
                argv.get(0).unwrap_or_default()
            ))),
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
