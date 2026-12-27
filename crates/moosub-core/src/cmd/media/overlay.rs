//! Port of `overlay_commands.py`: `close_overlay`.

use crate::cmd::{CommandError, CommandResult, Cx, Edit, Registry};

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<CloseOverlay>()?;
    Ok(())
}

#[derive(Default)]
struct CloseOverlay;

command!(
    CloseOverlay,
    AsEdit,
    "close_overlay",
    "close the active popup and return to normal mode"
);

no_args!(CloseOverlay);

impl Edit for CloseOverlay {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        cx.editor_mut().exit_overlay_mode();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::media::fixture::Machine;
    use crate::state::VimMode;

    #[test]
    fn it_closes_the_popup_and_goes_back_to_normal_mode() {
        let mut m = Machine::new(1);
        m.ex("themes");
        assert_eq!(m.core.editor.modal.mode, VimMode::Overlay);
        m.ex("close_overlay");
        assert_eq!(m.core.editor.modal.mode, VimMode::Normal);
        assert!(m.core.editor.modal.overlay.is_none());
    }
}
