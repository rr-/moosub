//! [`Cx`] and the one place that makes one, [`dispatch`].
//!
//! This module is private and its items' fields and constructor are
//! private to it, so not even the rest of `cmd` (the built-in commands,
//! the ex line) can build a [`Cx`]: every one comes from [`dispatch`],
//! inside the undo dispatch of the active document, at depth 0.
//!
//! [`Handler`] lives here for the same reason: its erased command is
//! private to this module, so only [`Cx::run_id`] and [`dispatch`] run
//! one, and a command cannot call another past the depth cap.

use std::borrow::Cow;
use std::fmt;

use crate::changes::Topic;
use crate::cmd::{
    Argv, CommandError, CommandId, CommandResult, Edit, MAX_DEPTH, Motion, MotionCx, Operator,
    Registry, Span, Top, TopLevel, args_error, motion_target,
};
use crate::document::Document;
use crate::editor::Editor;
use crate::keymap::CommandKind;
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
        let result = match &entry.handler.erased {
            Erased::Edit(command) => command.run_dyn(name, self, count, argv),
            Erased::Operator(command) => command.run_dyn(name, self, Span::Doubled, count, argv),
            Erased::Motion(command) => {
                let (document, editor, _) = self.parts();
                match document {
                    Some(document) => {
                        if let Some(target) =
                            command.target_dyn(document, &mut MotionCx::new(editor), count, argv)
                        {
                            document.subs.goto(target);
                        }
                        Ok(())
                    }
                    None => Err(CommandError::NoDocument),
                }
            }
            Erased::TopLevel(command) => command.run_nested_dyn(name, self, count, argv),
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
    match &entry.handler.erased {
        Erased::TopLevel(command) => command.run_dyn(name, Top { core, registry }, count, argv),
        Erased::Motion(_) => {
            if let Some(target) = motion_target(core, registry, id, count, argv)? {
                let open = core
                    .documents
                    .active_mut()
                    .ok_or(CommandError::NoDocument)?;
                open.document.subs.goto(target);
            }
            Ok(())
        }
        Erased::Edit(_) | Erased::Operator(_) => {
            let editor = &mut core.editor;
            let mut body = |document: Option<&mut Document>, in_command: &InCommand| {
                let mut cx = Cx::new(document, editor, registry, in_command);
                match &entry.handler.erased {
                    Erased::Operator(command) => command.run_dyn(name, &mut cx, span, count, argv),
                    Erased::Edit(command) => command.run_dyn(name, &mut cx, count, argv),
                    Erased::Motion(_) | Erased::TopLevel(_) => Ok(()),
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

// The kinds, erased: each parses its words, then runs.

trait DynEdit {
    fn check(&self, argv: Argv<'_>) -> Result<(), String>;
    fn candidates(&self, editor: &Editor) -> Vec<Cow<'static, str>>;
    fn run_dyn(
        &self,
        name: &str,
        cx: &mut Cx<'_>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> CommandResult;
}

impl<T: Edit> DynEdit for T {
    fn check(&self, argv: Argv<'_>) -> Result<(), String> {
        self.parse(argv).map(drop)
    }
    fn candidates(&self, editor: &Editor) -> Vec<Cow<'static, str>> {
        self.arg_candidates(editor)
    }
    fn run_dyn(
        &self,
        name: &str,
        cx: &mut Cx<'_>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> CommandResult {
        let args = self
            .parse(argv)
            .map_err(|message| args_error(name, message))?;
        self.run(cx, count, args)
    }
}

trait DynMotion {
    fn check(&self, argv: Argv<'_>) -> Result<(), String>;
    fn target_dyn(
        &self,
        document: &Document,
        editor: &mut MotionCx<'_>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Option<usize>;
}

impl<T: Motion> DynMotion for T {
    fn check(&self, argv: Argv<'_>) -> Result<(), String> {
        self.parse(argv).map(drop)
    }
    fn target_dyn(
        &self,
        document: &Document,
        editor: &mut MotionCx<'_>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Option<usize> {
        // the keymap checked a binding's words when it loaded
        let args = self.parse(argv).ok()?;
        self.target(document, editor, count, args)
    }
}

trait DynOperator {
    fn check(&self, argv: Argv<'_>) -> Result<(), String>;
    fn run_dyn(
        &self,
        name: &str,
        cx: &mut Cx<'_>,
        span: Span,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> CommandResult;
}

impl<T: Operator> DynOperator for T {
    fn check(&self, argv: Argv<'_>) -> Result<(), String> {
        self.parse(argv).map(drop)
    }
    fn run_dyn(
        &self,
        name: &str,
        cx: &mut Cx<'_>,
        span: Span,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> CommandResult {
        let args = self
            .parse(argv)
            .map_err(|message| args_error(name, message))?;
        self.run(cx, span, count, args)
    }
}

trait DynTopLevel {
    fn check(&self, argv: Argv<'_>) -> Result<(), String>;
    fn candidates(&self, editor: &Editor) -> Vec<Cow<'static, str>>;
    fn run_dyn(
        &self,
        name: &str,
        top: Top<'_>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> CommandResult;
    fn run_nested_dyn(
        &self,
        name: &str,
        cx: &mut Cx<'_>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> CommandResult;
}

impl<T: TopLevel> DynTopLevel for T {
    fn check(&self, argv: Argv<'_>) -> Result<(), String> {
        self.parse(argv).map(drop)
    }
    fn candidates(&self, editor: &Editor) -> Vec<Cow<'static, str>> {
        self.arg_candidates(editor)
    }
    fn run_dyn(
        &self,
        name: &str,
        top: Top<'_>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> CommandResult {
        let args = self
            .parse(argv)
            .map_err(|message| args_error(name, message))?;
        self.run(top, count, args)
    }
    fn run_nested_dyn(
        &self,
        name: &str,
        cx: &mut Cx<'_>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> CommandResult {
        let args = self
            .parse(argv)
            .map_err(|message| args_error(name, message))?;
        self.run_nested(cx, count, args)
            .unwrap_or_else(|| Err(CommandError::NotAtTopLevel(name.to_owned())))
    }
}

impl fmt::Debug for Handler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.erased {
            Erased::Edit(_) => "Edit",
            Erased::Motion(_) => "Motion",
            Erased::Operator(_) => "Operator",
            Erased::TopLevel(_) => "TopLevel",
        })
    }
}

/// A registered command, its kind erased: what [`Registry::register`]
/// takes. Made by [`Handler::edit`], [`Handler::motion`],
/// [`Handler::operator`] and [`Handler::top_level`]; nothing outside this
/// module can run one, so every nested run goes through [`Cx::run`] and
/// its depth cap:
///
/// ```compile_fail,E0616
/// # use visub_core::cmd::Handler;
/// fn bypass(handler: &Handler) {
///     let _ = &handler.erased;
/// }
/// ```
pub struct Handler {
    erased: Erased,
}

enum Erased {
    Edit(Box<dyn DynEdit>),
    Motion(Box<dyn DynMotion>),
    Operator(Box<dyn DynOperator>),
    TopLevel(Box<dyn DynTopLevel>),
}

impl Handler {
    pub fn edit(command: impl Edit + 'static) -> Self {
        Self {
            erased: Erased::Edit(Box::new(command)),
        }
    }

    pub fn motion(command: impl Motion + 'static) -> Self {
        Self {
            erased: Erased::Motion(Box::new(command)),
        }
    }

    pub fn operator(command: impl Operator + 'static) -> Self {
        Self {
            erased: Erased::Operator(Box::new(command)),
        }
    }

    pub fn top_level(command: impl TopLevel + 'static) -> Self {
        Self {
            erased: Erased::TopLevel(Box::new(command)),
        }
    }

    pub const fn kind(&self) -> CommandKind {
        match self.erased {
            Erased::Edit(_) | Erased::TopLevel(_) => CommandKind::Command,
            Erased::Motion(_) => CommandKind::Motion,
            Erased::Operator(_) => CommandKind::Operator,
        }
    }

    pub fn check(&self, argv: Argv<'_>) -> Result<(), String> {
        match &self.erased {
            Erased::Edit(command) => command.check(argv),
            Erased::Motion(command) => command.check(argv),
            Erased::Operator(command) => command.check(argv),
            Erased::TopLevel(command) => command.check(argv),
        }
    }

    pub fn arg_candidates(&self, editor: &Editor) -> Vec<Cow<'static, str>> {
        match &self.erased {
            Erased::Edit(command) => command.candidates(editor),
            Erased::TopLevel(command) => command.candidates(editor),
            Erased::Motion(_) | Erased::Operator(_) => Vec::new(),
        }
    }

    /// Where the command, a motion, sends the cursor; `None` when it goes
    /// nowhere or is no motion. A motion never changes the document, so
    /// this is no way around [`Cx::run`].
    pub(super) fn target(
        &self,
        document: &Document,
        editor: &mut MotionCx<'_>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Option<usize> {
        match &self.erased {
            Erased::Motion(command) => command.target_dyn(document, editor, count, argv),
            Erased::Edit(_) | Erased::Operator(_) | Erased::TopLevel(_) => None,
        }
    }
}
