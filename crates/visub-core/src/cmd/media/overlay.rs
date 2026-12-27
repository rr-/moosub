//! Port of `overlay_commands.py`: `close_overlay`.

use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry, Spec, no_args,
};

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([(
        Spec::new("close_overlay").describe("close the active popup and return to normal mode"),
        Handler::edit(CloseOverlay),
    )])
}

struct CloseOverlay;

impl ParseArgs for CloseOverlay {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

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
        assert_eq!(m.core.editor.mode, VimMode::Overlay);
        m.ex("close_overlay");
        assert_eq!(m.core.editor.mode, VimMode::Normal);
        assert!(m.core.editor.overlay.is_none());
    }
}
