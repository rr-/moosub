//! [`Cx`] and the one place that makes one, [`dispatch`].
//!
//! This module is private and its items' fields and constructor are
//! private to it, so not even the rest of `cmd` (the built-in commands,
//! the ex line) can build a [`Cx`]: every one comes from [`dispatch`],
//! inside the undo dispatch of the active document, at depth 0.

use crate::changes::Topic;
use crate::cmd::{
    Argv, CommandError, CommandId, CommandResult, Handler, MAX_DEPTH, Registry, Span, Top,
    motion_target,
};
use crate::document::Document;
use crate::editor::Editor;
use crate::session::{Core, OpenDocument};
use crate::undo::InCommand;

/// What a running edit or operator works with. It holds the active
/// document, not its history: see the [module docs](crate::cmd).
///
/// Only [`cmd::run`](crate::cmd::run) and
/// [`cmd::run_operator`](crate::cmd::run_operator) make one, so a command
/// cannot make a fresh one to step around the undo refusal or the
/// nesting cap, and code outside a command (a hook, a timer, a frontend
/// shortcut) cannot run an edit outside the undo history: it goes through
/// [`cmd::run`](crate::cmd::run) too. Neither the constructor nor the
/// fields can be reached:
///
/// ```compile_fail,E0624
/// # use visub_core::cmd::Cx;
/// fn forge<'a>(cx: &'a mut Cx<'_>) -> Cx<'a> {
///     let (registry, token) = (cx.registry(), cx.in_command());
///     Cx::new(None, cx.editor_mut(), registry, token)
/// }
/// ```
///
/// ```compile_fail,E0616
/// # use visub_core::cmd::Cx;
/// fn reach(cx: &mut Cx<'_>) {
///     let _ = &mut cx.depth;
/// }
/// ```
#[derive(Debug)]
pub struct Cx<'a> {
    document: Option<&'a mut Document>,
    editor: &'a mut Editor,
    registry: &'a Registry,
    in_command: &'a InCommand,
    depth: u8,
}

impl<'a> Cx<'a> {
    const fn new(
        document: Option<&'a mut Document>,
        editor: &'a mut Editor,
        registry: &'a Registry,
        in_command: &'a InCommand,
    ) -> Self {
        Self {
            document,
            editor,
            registry,
            in_command,
            depth: 0,
        }
    }

    /// The running undo step's token. With no document open there is no
    /// step, and the token refuses all the same.
    pub const fn in_command(&self) -> &'a InCommand {
        self.in_command
    }

    pub fn document(&mut self) -> Result<&mut Document, CommandError> {
        self.document.as_deref_mut().ok_or(CommandError::NoDocument)
    }

    pub const fn editor(&self) -> &Editor {
        self.editor
    }

    pub const fn editor_mut(&mut self) -> &mut Editor {
        self.editor
    }

    pub const fn registry(&self) -> &'a Registry {
        self.registry
    }

    /// The document (if one is open), the editor and the registry at once,
    /// for a command that changes the document and the editor together.
    pub fn parts(&mut self) -> (Option<&mut Document>, &mut Editor, &'a Registry) {
        (self.document.as_deref_mut(), self.editor, self.registry)
    }

    /// Runs the command `name` from inside this one, in the same undo
    /// step. A motion moves the cursor; an operator runs doubled; a
    /// top-level command runs its
    /// [`TopLevel::run_nested`](crate::cmd::TopLevel::run_nested).
    pub fn run(&mut self, name: &str, count: Option<u32>, argv: Argv<'_>) -> CommandResult {
        let id = self
            .registry
            .resolve(name)
            .ok_or_else(|| CommandError::Unknown(name.to_owned()))?;
        self.run_id(id, count, argv)
    }

    pub fn run_id(&mut self, id: CommandId, count: Option<u32>, argv: Argv<'_>) -> CommandResult {
        let entry = self.registry.entry(id);
        let name = &*entry.spec.name;
        if self.depth >= MAX_DEPTH {
            return Err(CommandError::TooDeep);
        }
        let count = entry.spec.count(count);
        self.depth += 1;
        let result = match &entry.handler {
            Handler::Edit(command) => command.run_dyn(name, self, count, argv),
            Handler::Operator(command) => command.run_dyn(name, self, Span::Doubled, count, argv),
            Handler::Motion(command) => {
                let (document, editor, _) = self.parts();
                match document {
                    Some(document) => {
                        if let Some(target) = command.target_dyn(document, editor, count, argv) {
                            document.subs.goto(target);
                        }
                        Ok(())
                    }
                    None => Err(CommandError::NoDocument),
                }
            }
            Handler::TopLevel(command) => command.run_nested_dyn(name, self, count, argv),
        };
        self.depth -= 1;
        result
    }
}

/// Runs command `id` at the top level (see [`cmd::run`](crate::cmd::run)).
pub(super) fn dispatch(
    core: &mut Core,
    registry: &Registry,
    id: CommandId,
    span: Span,
    count: Option<u32>,
    argv: Argv<'_>,
) -> CommandResult {
    let entry = registry.entry(id);
    let name = &*entry.spec.name;
    let count = entry.spec.count(count);
    core.editor.changes.notify(Topic::INPUT);
    match &entry.handler {
        Handler::TopLevel(command) => command.run_dyn(name, Top { core, registry }, count, argv),
        Handler::Motion(_) => {
            if let Some(target) = motion_target(core, registry, id, count, argv)? {
                let open = core
                    .documents
                    .active_mut()
                    .ok_or(CommandError::NoDocument)?;
                open.document.subs.goto(target);
            }
            Ok(())
        }
        Handler::Edit(_) | Handler::Operator(_) => {
            let editor = &mut core.editor;
            let mut body = |document: Option<&mut Document>, in_command: &InCommand| {
                let mut cx = Cx::new(document, editor, registry, in_command);
                match &entry.handler {
                    Handler::Operator(command) => command.run_dyn(name, &mut cx, span, count, argv),
                    Handler::Edit(command) => command.run_dyn(name, &mut cx, count, argv),
                    Handler::Motion(_) | Handler::TopLevel(_) => Ok(()),
                }
            };
            match core.documents.active_mut() {
                Some(OpenDocument {
                    document, history, ..
                }) => history.dispatch_with(document, None, |document, in_command| {
                    body(Some(document), in_command)
                }),
                None => body(None, &InCommand::NO_HISTORY),
            }
        }
    }
}
