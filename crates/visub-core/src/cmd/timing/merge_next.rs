//! `merge_next`: Python's `MergeNextCommand`
//! (`timing_selection_commands.py`), `J` in timing mode.

use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, Registry};
use crate::state::VimMode;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<MergeNext>()?;
    Ok(())
}

#[derive(Default)]
struct MergeNext;

command!(
    MergeNext,
    AsEdit,
    "merge_next",
    "merge the next subtitle into the current one (texts on separate lines), staying in the current mode"
);

no_args!(MergeNext);

impl Edit for MergeNext {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, (): ()) -> CommandResult {
        let subs = &mut cx.document()?.subs;
        let Some(current) = subs.current_sub() else {
            return Ok(());
        };
        if current + 1 >= subs.count() {
            cx.editor_mut().flash("No next subtitle");
            return Ok(());
        }
        // merge exactly this one and the next
        let saved = subs.selection.take();
        let result = cx.run("sub_merge", count, Argv::NONE);
        let (document, editor, _) = cx.parts();
        let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
        if subs.selection.is_none() {
            subs.selection = saved;
        }
        result?;
        // the merged subtitle is a new line: load its times
        if editor.modal.mode == VimMode::Timing
            && let Some(current) = subs.current_sub()
        {
            let line = subs.line(current);
            editor.select_time(Some((line.start_time_ms, line.end_time_ms)));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::testing::{ex, setup, texts};
    use crate::document::Selection;
    use crate::state::VimMode;

    // test_timing_selection_commands.py: merge_next
    #[test]
    fn merge_next_merges_the_next_line_keeping_timing_mode() {
        let (mut core, registry) = setup(3);
        {
            let subs = &mut core.documents.active_mut().unwrap().document.subs;
            for index in 0..3 {
                let line = subs.line_mut(index);
                line.start_time_ms = i64::try_from(index).unwrap() * 1000;
                line.end_time_ms = line.start_time_ms + 1000;
            }
        }
        core.editor.set_mode(VimMode::Timing);
        ex(&mut core, &registry, "merge_next");
        assert_eq!(texts(&core), ["0\n1", "2"]);
        assert_eq!(core.editor.modal.mode, VimMode::Timing);
        assert_eq!(core.editor.time_selection, Some((0, 2000)));
        core.documents.active_mut().unwrap().document.subs.selection = Some(Selection::range(0, 1));
        ex(&mut core, &registry, "merge_next");
        assert_eq!(texts(&core), ["0\n1\n2"]);
        ex(&mut core, &registry, "merge_next");
        assert_eq!(core.editor.flash.as_deref(), Some("No next subtitle"));
    }
}
