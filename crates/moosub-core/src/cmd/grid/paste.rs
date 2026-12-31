//! `sub_paste`: Python's `SubPasteCommand`, which pastes the subtitles a
//! grid yank took.

use std::sync::Arc;

use crate::cmd::ArgError;
use crate::cmd::field_base::enter_normal;
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::document::Selection;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<SubPaste>()?;
    Ok(())
}

/// Whether `--before` was given (`--after` is the default); either is
/// refused alongside the other, as Python's mutually exclusive group.
pub(crate) fn before_after(argv: Argv<'_>, required: bool) -> Result<bool, ArgError> {
    let (mut before, mut after) = (false, false);
    for word in argv.iter() {
        match word {
            "--before" => before = true,
            "--after" => after = true,
            other if other.starts_with('-') => {
                return Err(ArgError::UnknownFlag(other.to_owned()));
            }
            other => return Err(ArgError::Unexpected(other.to_owned())),
        }
    }
    match (before, after) {
        (true, true) => Err(ArgError::Invalid(
            "--before and --after are mutually exclusive".to_owned(),
        )),
        (false, false) if required => Err(ArgError::Invalid(
            "one of --before, --after is required".to_owned(),
        )),
        _ => Ok(before),
    }
}

#[derive(Default)]
struct SubPaste;

command!(
    SubPaste,
    AsEdit,
    "sub_paste",
    "paste clipboard subtitle lines after (or before) the selection"
);

impl ParseArgs for SubPaste {
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        before_after(argv, false)
    }
}

impl Edit for SubPaste {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, before: bool) -> CommandResult {
        let times = count.unwrap_or(1).max(1) as usize;
        let (document, editor, _) = cx.parts();
        let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
        let Some(lines) = editor
            .register_content()
            .lines()
            .filter(|lines| !lines.is_empty())
        else {
            let name = editor.register().as_char();
            let what = if editor.register_content().is_empty() {
                "is empty"
            } else {
                "holds text (charwise), not subtitles"
            };
            editor.flash(format!("register \"{name} {what}"));
            return Ok(());
        };
        let first = match subs.effective_range() {
            None => 0,
            Some((low, _)) if before => low,
            Some((_, high)) => high + 1,
        };
        // 3P pastes the register three times over, as vim's count does
        let pasted = lines.iter().cycle().take(lines.len() * times);
        subs.splice(first..first, pasted.map(|line| Arc::new(line.duplicate())));
        let last = first + lines.len() * times - 1;
        subs.selection = Some(Selection::range(first, last));
        subs.set_current(Some(first));
        enter_normal(cx, false);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::Argv;
    use crate::cmd::testing::{ex, setup, texts};

    // yank and paste
    #[test]
    fn yanked_lines_paste_after_or_before_as_new_lines() {
        let (mut core, registry) = setup(3);
        ex(&mut core, &registry, "sub_paste");
        assert_eq!(core.editor.flash.as_deref(), Some("register \"\" is empty"));
        core.editor.registers.set_unnamed("text", false);
        ex(&mut core, &registry, "sub_paste");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("register \"\" holds text (charwise), not subtitles")
        );
        assert_eq!(texts(&core).len(), 3);
        ex(&mut core, &registry, "sub_yank");
        assert_eq!(core.editor.flash.as_deref(), Some("yanked 1 sub"));
        ex(&mut core, &registry, "sub_paste");
        assert_eq!(texts(&core), ["0", "0", "1", "2"]);
        let subs = &core.documents.active().unwrap().document.subs;
        assert_eq!(subs.current_sub(), Some(1));
        assert_ne!(subs.line(0).id, subs.line(1).id);
        ex(&mut core, &registry, "sub_paste --before");
        assert_eq!(texts(&core), ["0", "0", "0", "1", "2"]);
        ex(&mut core, &registry, "sub_paste --before --after");
        assert!(core.editor.flash.as_deref().unwrap().contains("exclusive"));
    }

    #[test]
    fn a_count_pastes_the_lines_that_many_times() {
        let (mut core, registry) = setup(3);
        ex(&mut core, &registry, "sub_yank");
        let id = registry.resolve("sub_paste").unwrap();
        crate::cmd::run(&mut core, &registry, id, Some(3), Argv::Strs(&[])).unwrap();
        assert_eq!(texts(&core), ["0", "0", "0", "0", "1", "2"]);
        let subs = &core.documents.active().unwrap().document.subs;
        assert_eq!(subs.effective_range(), Some((1, 3)));
    }
}
