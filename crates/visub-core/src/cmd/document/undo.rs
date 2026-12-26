//! `:undo` and `:redo`: port of `bubblesub2/commands/undo_commands.py`.
//!
//! Differences from Python: there is no field editor to resync after an
//! undo yet.

use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Handler, ParseArgs, Registry, Spec, Top, TopLevel,
    no_args,
};

pub(super) struct Undo {
    pub(super) redo: bool,
}

impl ParseArgs for Undo {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl TopLevel for Undo {
    fn run(&self, top: Top<'_>, count: Option<u32>, (): ()) -> CommandResult {
        let Some(open) = top.core.documents.active_mut() else {
            return Ok(());
        };
        for _ in 0..count.unwrap_or(1) {
            let moved = if self.redo {
                open.history.redo(&mut open.document)
            } else {
                open.history.undo(&mut open.document)
            };
            if !moved {
                top.core.editor.flash(if self.redo {
                    "Already at newest change"
                } else {
                    "Already at oldest change"
                });
                break;
            }
        }
        Ok(())
    }

    /// Run by another command: the step's token refuses, so the undo
    /// happens once, at the top, or not at all.
    fn run_nested(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> Option<CommandResult> {
        let step = cx.in_command();
        let refused = if self.redo { step.redo() } else { step.undo() };
        Some(refused.map(drop).map_err(CommandError::Undo))
    }
}

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([
        (
            Spec::new("undo")
                .alias("u")
                .requires_count()
                .describe("undo the last change (count times)"),
            Handler::top_level(Undo { redo: false }),
        ),
        (
            Spec::new("redo")
                .alias("red")
                .requires_count()
                .describe("redo the last undone change (count times)"),
            Handler::top_level(Undo { redo: true }),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use crate::cmd::testing::{ex, setup, texts};
    use crate::cmd::{
        Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Spec, ex, no_args,
    };
    use crate::document::{Document, SubsNamespace, SubtitleLine};
    use crate::undo::UndoError;

    #[test]
    fn undo_and_redo_a_ranged_delete() {
        let (mut core, registry) = setup(3);
        ex(&mut core, &registry, "1,1d");
        assert_eq!(texts(&core), ["1", "2"]);
        ex(&mut core, &registry, "undo");
        assert_eq!(texts(&core), ["0", "1", "2"]);
        ex(&mut core, &registry, "redo");
        assert_eq!(texts(&core), ["1", "2"]);
        ex(&mut core, &registry, "u");
        ex(&mut core, &registry, "red");
        assert_eq!(texts(&core), ["1", "2"]);
    }

    /// Runs `undo` from inside itself, after an edit.
    struct DeleteThenUndo;
    impl ParseArgs for DeleteThenUndo {
        type Args<'a> = ();
        fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
            no_args(argv)
        }
    }
    impl Edit for DeleteThenUndo {
        fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
            cx.run("sub_delete", None, Argv::NONE)?;
            cx.run("undo", None, Argv::NONE)
        }
    }

    #[test]
    fn undo_inside_a_command_is_refused_by_the_step() {
        let (mut core, mut registry) = setup(3);
        ex(&mut core, &registry, "1d");
        registry
            .register(Spec::new("delete_then_undo"), Handler::edit(DeleteThenUndo))
            .unwrap();
        let result = ex::execute(&mut core, &registry, "delete_then_undo");
        assert_eq!(result, Err(CommandError::Undo(UndoError::InsideCommand)));
        // the nested undo changed nothing; the delete before it is the step
        assert_eq!(texts(&core), ["2"]);
        assert_eq!(core.documents.active().unwrap().history.undo_len(), 2);
        ex(&mut core, &registry, "undo");
        assert_eq!(texts(&core), ["1", "2"]);
    }

    /// Runs the command it names from inside itself.
    struct Nested(&'static str);
    impl ParseArgs for Nested {
        type Args<'a> = ();
        fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
            no_args(argv)
        }
    }
    impl Edit for Nested {
        fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
            cx.run(self.0, None, Argv::NONE)
        }
    }

    #[test]
    fn nested_undo_is_refused_with_no_document_open_too() {
        let (mut core, mut registry) = setup(1);
        let commands = [("nested_undo", "undo"), ("nested_redo", "redo")];
        for (name, runs) in commands {
            let handler = Handler::edit(Nested(runs));
            registry.register(Spec::new(name), handler).unwrap();
        }
        let refused = Err(CommandError::Undo(UndoError::InsideCommand));
        for open in [true, false] {
            if !open {
                core.documents.close(0).unwrap();
            }
            for (name, _) in commands {
                assert_eq!(ex::execute(&mut core, &registry, name), refused, "{name}");
            }
        }
    }

    #[test]
    fn undo_flashes_only_at_the_ends() {
        // a cursor move records no step; an undo with changes left says
        // nothing
        let cases: [(&[&str], Option<&str>); 3] = [
            (&["2", "undo"], Some("Already at oldest change")),
            (&["1d", "2d", "undo"], None),
            (&["1d", "redo"], Some("Already at newest change")),
        ];
        for (lines, message) in cases {
            let (mut core, registry) = setup(3);
            for line in lines {
                ex(&mut core, &registry, line);
            }
            assert_eq!(core.editor.flash.as_deref(), message, "{lines:?}");
        }
    }

    #[test]
    fn a_new_edit_clears_redo_and_the_ends_flash() {
        let (mut core, registry) = setup(3);
        ex(&mut core, &registry, "undo");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Already at oldest change")
        );
        ex(&mut core, &registry, "1d");
        ex(&mut core, &registry, "undo");
        ex(&mut core, &registry, "2d");
        ex(&mut core, &registry, "redo");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Already at newest change")
        );
        assert_eq!(texts(&core), ["0", "2"]);
    }

    #[test]
    fn documents_undo_independently() {
        let (mut core, registry) = setup(2);
        let mut other = Document::new();
        other.subs = SubsNamespace::new(vec![SubtitleLine::with_text("x")]);
        let second = core.open(other);
        ex(&mut core, &registry, "1d");
        core.documents.set_active(Some(second)).unwrap();
        ex(&mut core, &registry, "undo");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Already at oldest change")
        );
        core.documents.set_active(Some(0)).unwrap();
        ex(&mut core, &registry, "undo");
        assert_eq!(texts(&core), ["0", "1"]);
    }

    #[test]
    fn undolevels_caps_the_history() {
        let (mut core, registry) = setup(5);
        ex(&mut core, &registry, "set undolevels=2");
        // the session's pump hands the new level to the histories; without
        // one, set it as the subscriber would
        let levels = core.undolevels();
        core.documents
            .active_mut()
            .unwrap()
            .history
            .set_levels(levels);
        for _ in 0..3 {
            ex(&mut core, &registry, "1d");
        }
        ex(&mut core, &registry, "3undo");
        ex(&mut core, &registry, "undo");
        ex(&mut core, &registry, "undo");
        ex(&mut core, &registry, "undo");
        assert_eq!(texts(&core), ["1", "2", "3", "4"]);
    }
}
