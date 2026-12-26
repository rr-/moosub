//! The subtitle grid's commands: port of
//! `bubblesub2/commands/grid_commands.py`.
//!
//! Differences from Python: `enter_mode` knows normal, timing, visual and
//! `command_line` (search and the field editor are not ported yet).

use std::borrow::Cow;

use crate::cmd::Argv;
use crate::cmd::{CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry, Spec};
use crate::document::Selection;
use crate::editor::Editor;
use crate::state::VimMode;

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([(
        Spec::new("enter_mode").describe("switch to the given editor mode"),
        Handler::edit(EnterMode),
    )])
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
