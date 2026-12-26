//! Grid motions and the operators that act on what they cover: ports of
//! `bubblesub2/commands/grid_motions.py` and `grid_operators.py`.

use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Handler, Motion, Operator, ParseArgs, Registry, Span,
    Spec, no_args,
};
use crate::document::Document;
use crate::editor::Editor;
use crate::state::VimMode;

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([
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
    ])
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

#[cfg(test)]
mod tests {
    use crate::cmd::Argv;
    use crate::cmd::testing::setup;

    #[test]
    fn a_motion_records_no_undo_step() {
        let (mut core, registry) = setup(3);
        let id = registry.resolve("relative").unwrap();
        crate::cmd::run(&mut core, &registry, id, Some(2), Argv::Strs(&["1"])).unwrap();
        let open = core.documents.active().unwrap();
        assert_eq!(open.document.subs.current_sub(), Some(2));
        assert_eq!(open.history.undo_len(), 0);
    }
}
