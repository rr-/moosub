//! `timing_once` (`<c-t>`) and `unglue_next` (`\`): Python's
//! `TimingOnceCommand` and `UnglueNextCommand`. They arm state that the
//! key loop settles after each key (`input/once.rs`).

use crate::cmd::field_base::commit;
use crate::cmd::{CommandError, CommandResult, Cx, Edit, Registry};
use crate::editor::{TimingOnce, Unglued};
use crate::state::VimMode;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<TimingOnceCommand>()?;
    registry.add::<UnglueNext>()?;
    Ok(())
}

#[derive(Default)]
struct TimingOnceCommand;

command!(
    TimingOnceCommand,
    AsEdit,
    "timing_once",
    "run one timing-mode key, then go back to the mode before"
);

no_args!(TimingOnceCommand);

impl Edit for TimingOnceCommand {
    /// Like vim's insert-mode `<c-o>`: the mode and its field edit are
    /// kept aside while the key runs, the edit written first so a key that
    /// changes the line loses nothing (`Editor.enter_timing_once`).
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let mode = cx.editor().modal.mode;
        let allowed = matches!(
            mode,
            VimMode::Normal
                | VimMode::TextNormal
                | VimMode::TextInsert
                | VimMode::TextVisual
                | VimMode::Visual
        );
        if cx.editor().modal.timing_once.is_some() || !allowed {
            return Ok(());
        }
        commit(cx)?;
        let modal = &mut cx.editor_mut().modal;
        let field_edit = modal.field_edit.take();
        modal.timing_once = Some(TimingOnce { mode, field_edit });
        modal.input.clear();
        cx.editor_mut().set_mode(VimMode::Timing);
        Ok(())
    }
}

#[derive(Default)]
struct UnglueNext;

command!(
    UnglueNext,
    AsEdit,
    "unglue_next",
    "move boundaries without autoglue in the next command"
);

no_args!(UnglueNext);

impl Edit for UnglueNext {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let editor = cx.editor_mut();
        editor.modal.unglued = Unglued::Armed;
        editor.flash("next move won't glue");
        Ok(())
    }
}
