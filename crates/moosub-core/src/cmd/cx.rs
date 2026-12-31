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
use std::ops::Range;

use crate::changes::Snapshot;
use crate::cmd::ArgError;
use crate::cmd::{
    Argv, CommandError, CommandId, CommandResult, Edit, FieldMotion, FieldOperator, LineSpan,
    MAX_DEPTH, Motion, MotionCx, Moves, Operator, Registry, Span, Top, TopLevel, motion_landing,
    parsed,
};
use crate::document::{Document, SubsNamespace};
use crate::editor::Editor;
use crate::field_edit::FieldEdit;
use crate::jumps::jump_from;
use crate::keymap::CommandKind;
use crate::marks;
use crate::merged_edit;
use crate::session::{Core, OpenDocument};
use crate::state::VimMode;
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
/// # use moosub_core::cmd::Cx;
/// fn forge<'a>(cx: &'a mut Cx<'_>) -> Cx<'a> {
///     let (registry, token) = (cx.registry(), cx.in_command());
///     Cx::new(None, cx.editor_mut(), registry, token, None)
/// }
/// ```
///
/// ```compile_fail,E0616
/// # use moosub_core::cmd::Cx;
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
    document_key: Option<u64>,
    depth: u8,
}

impl<'a> Cx<'a> {
    const fn new(
        document: Option<&'a mut Document>,
        editor: &'a mut Editor,
        registry: &'a Registry,
        in_command: &'a InCommand,
        document_key: Option<u64>,
    ) -> Self {
        Self {
            document,
            editor,
            registry,
            in_command,
            document_key,
            depth: 0,
        }
    }

    /// The running undo step's token. With no document open there is no
    /// step, and the token refuses all the same.
    pub const fn in_command(&self) -> &'a InCommand {
        self.in_command
    }

    /// Which open document this is (`OpenDocument::key`), to find it again
    /// later with [`edit_document`]; `None` with no document.
    pub const fn document_key(&self) -> Option<u64> {
        self.document_key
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
    /// step. A motion moves the cursor (a field motion the cursor of the
    /// field being edited, if one is); an operator runs doubled, and a
    /// field operator, which has no range, does nothing; a top-level
    /// command runs its
    /// [`TopLevel::run_nested`](crate::cmd::TopLevel::run_nested).
    pub fn run(&mut self, name: &str, count: Option<u32>, argv: Argv<'_>) -> CommandResult {
        let id = self
            .registry
            .resolve(name)
            .ok_or_else(|| CommandError::Unknown(name.to_owned()))?;
        self.run_id(id, count, argv)
    }

    pub fn run_id(&mut self, id: CommandId, count: Option<u32>, argv: Argv<'_>) -> CommandResult {
        self.run_id_on(id, Span::Doubled, count, argv)
    }

    /// Runs command `name` as [`run`](Self::run) does, an operator on
    /// `span` rather than doubled.
    pub fn run_on(
        &mut self,
        name: &str,
        span: Span,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> CommandResult {
        let id = self
            .registry
            .resolve(name)
            .ok_or_else(|| CommandError::Unknown(name.to_owned()))?;
        self.run_id_on(id, span, count, argv)
    }

    fn run_id_on(
        &mut self,
        id: CommandId,
        span: Span,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> CommandResult {
        let entry = self.registry.entry(id);
        let name = &*entry.spec.name;
        if self.depth >= MAX_DEPTH {
            return Err(CommandError::TooDeep);
        }
        let count = entry.spec.count(count);
        self.depth += 1;
        let result = match &entry.handler.erased {
            Erased::Edit(command) => command.run_dyn(name, self, count, argv),
            Erased::Operator(command) => command.run_dyn(name, self, span, count, argv),
            Erased::Motion(command) => {
                let (document, editor, _) = self.parts();
                match document {
                    Some(document) => {
                        let mut motion = MotionCx::new(editor);
                        let target =
                            command.target_dyn(name, document, &mut motion, count, argv)?;
                        let text_cursor = motion.text_cursor();
                        if let Some(target) = target {
                            document.subs.goto(target);
                            if let Some((field, offset)) = text_cursor {
                                merged_edit::place_text_cursor(
                                    &document.subs,
                                    editor,
                                    field,
                                    offset,
                                );
                            }
                        }
                        Ok(())
                    }
                    None => Err(CommandError::NoDocument),
                }
            }
            Erased::FieldMotion(command) => {
                let (document, editor, _) = self.parts();
                let subs = document.map(|document| &mut document.subs);
                navigate(&**command, name, editor, subs, count, argv).map(drop)
            }
            Erased::FieldOperator(_) => Ok(()),
            Erased::TopLevel(command) => command.run_nested_dyn(name, self, count, argv),
        };
        self.depth -= 1;
        result
    }
}

/// What [`dispatch`] runs an operator on: lines for an [`Operator`],
/// characters of the field being edited for a [`FieldOperator`]. Each
/// kind ignores the other's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    Span(Span),
    Chars(Range<usize>),
    /// Whole subtitles `first..=last`, for a field operator.
    Lines(usize, usize),
}

/// Moves the cursor of the field being edited, if one is, by `command`.
fn navigate(
    command: &dyn DynFieldMotion,
    name: &str,
    editor: &mut Editor,
    subs: Option<&mut SubsNamespace>,
    count: Option<u32>,
    argv: Argv<'_>,
) -> Result<bool, CommandError> {
    // under insert mode's <c-o> a motion moves as in insert mode, the
    // cursor free to sit after the line's end (`<c-o>$`), as in vim
    let mode = if editor.modal.normal_once {
        VimMode::TextInsert
    } else {
        editor.modal.mode
    };
    match editor.modal.field_edit.as_mut() {
        Some(edit) => command.navigate_dyn(name, edit, subs, mode, count, argv),
        None => Ok(false),
    }
}

/// Runs command `id` at the top level (see [`cmd::run`](crate::cmd::run)).
pub(super) fn dispatch(
    core: &mut Core,
    registry: &Registry,
    id: CommandId,
    target: &Target,
    count: Option<u32>,
    argv: Argv<'_>,
) -> CommandResult {
    let before = Snapshot::take(core);
    let result = dispatch_unannounced(core, registry, id, target, count, argv);
    before.announce(core);
    result
}

fn dispatch_unannounced(
    core: &mut Core,
    registry: &Registry,
    id: CommandId,
    target: &Target,
    count: Option<u32>,
    argv: Argv<'_>,
) -> CommandResult {
    let entry = registry.entry(id);
    let name = &*entry.spec.name;
    let count = entry.spec.count(count);
    core.sync_content_version();
    match (&entry.handler.erased, target) {
        (Erased::TopLevel(command), _) => {
            command.run_dyn(name, Top { core, registry }, count, argv)
        }
        (Erased::FieldMotion(command), _) => {
            let subs = core
                .documents
                .active_mut()
                .map(|open| &mut open.document.subs);
            let moved = navigate(&**command, name, &mut core.editor, subs, count, argv)?;
            if !moved {
                core.editor.modal.macros.note_failure();
            }
            Ok(())
        }
        (Erased::FieldOperator(_), Target::Span(_))
        | (Erased::Operator(_), Target::Chars(_) | Target::Lines(..)) => Ok(()),
        (Erased::Motion(_), _) => {
            if let (Some(target), text_cursor) = motion_landing(core, registry, id, count, argv)? {
                let open = core
                    .documents
                    .active_mut()
                    .ok_or(CommandError::NoDocument)?;
                let from = (entry.spec.moves == Moves::Jump)
                    .then(|| marks::cursor_pos(&open.document.subs, &core.editor))
                    .flatten();
                let left = jump_from(&open.document.subs, target, entry.spec.moves);
                open.document.subs.goto(target);
                if let Some((field, offset)) = text_cursor {
                    merged_edit::place_text_cursor(
                        &open.document.subs,
                        &mut core.editor,
                        field,
                        offset,
                    );
                }
                // `'` names where a jump left, the same line too (`` `a ``)
                if let Some(from) = from
                    && marks::cursor_pos(&open.document.subs, &core.editor) != Some(from)
                {
                    marks::note_jump(&mut core.editor, from, left.is_some());
                }
            } else {
                // a motion that goes nowhere stops a macro, as in vim
                core.editor.modal.macros.note_failure();
            }
            Ok(())
        }
        (Erased::Edit(_) | Erased::Operator(_) | Erased::FieldOperator(_), _) => {
            let editor = &mut core.editor;
            let mut body =
                |document: Option<&mut Document>, in_command: &InCommand, key: Option<u64>| {
                    let mut cx = Cx::new(document, editor, registry, in_command, key);
                    match (&entry.handler.erased, target) {
                        (Erased::Operator(command), Target::Span(span)) => {
                            command.run_dyn(name, &mut cx, *span, count, argv)
                        }
                        (Erased::FieldOperator(command), Target::Chars(range)) => {
                            command.run_dyn(name, &mut cx, range.clone(), count, argv)
                        }
                        (Erased::FieldOperator(command), &Target::Lines(first, last)) => {
                            command.run_lines_dyn(name, &mut cx, first, last, argv)
                        }
                        (Erased::Edit(command), _) => command.run_dyn(name, &mut cx, count, argv),
                        _ => Ok(()),
                    }
                };
            match core.documents.active_mut() {
                Some(OpenDocument {
                    document,
                    history,
                    key,
                    ..
                }) => {
                    let key = *key;
                    history.dispatch_with(document, None, |document, in_command| {
                        body(Some(document), in_command, Some(key))
                    })
                }
                None => body(None, &InCommand::NO_HISTORY, None),
            }
        }
    }
}

/// Runs `work` as one undo step on the open document with `key` (see
/// [`Cx::document_key`]), which need not be the active one: for work
/// that finishes later, such as a job's result. What it changes is
/// undone if it fails. Marks what changed, as [`run`](crate::cmd::run)
/// does. Its [`Cx`] has no commands to run: `Cx::run` finds none.
///
/// # Errors
///
/// [`CommandError::NoDocument`] when no open document has `key` (it was
/// closed), or whatever `work` fails with.
pub fn edit_document(
    core: &mut Core,
    key: u64,
    work: impl FnOnce(&mut Cx<'_>) -> CommandResult,
) -> CommandResult {
    let before = Snapshot::take(core);
    core.sync_content_version();
    let registry = Registry::default();
    let editor = &mut core.editor;
    let result = match core.documents.by_key_mut(key) {
        Some(OpenDocument {
            document, history, ..
        }) => history.dispatch_with(document, None, |document, in_command| {
            work(&mut Cx::new(
                Some(document),
                editor,
                &registry,
                in_command,
                Some(key),
            ))
        }),
        None => Err(CommandError::NoDocument),
    };
    before.announce(core);
    result
}

// The kinds, erased: each parses its words, then runs.

trait DynEdit {
    fn check(&self, argv: Argv<'_>) -> Result<(), ArgError>;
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
    fn check(&self, argv: Argv<'_>) -> Result<(), ArgError> {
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
        let args = parsed(self, name, argv)?;
        self.run(cx, count, args)
    }
}

trait DynMotion {
    fn check(&self, argv: Argv<'_>) -> Result<(), ArgError>;
    fn target_dyn(
        &self,
        name: &str,
        document: &Document,
        editor: &mut MotionCx<'_>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Result<Option<usize>, CommandError>;
}

impl<T: Motion> DynMotion for T {
    fn check(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        self.parse(argv).map(drop)
    }
    fn target_dyn(
        &self,
        name: &str,
        document: &Document,
        editor: &mut MotionCx<'_>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Result<Option<usize>, CommandError> {
        let args = parsed(self, name, argv)?;
        Ok(self.target(document, editor, count, args))
    }
}

trait DynOperator {
    fn check(&self, argv: Argv<'_>) -> Result<(), ArgError>;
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
    fn check(&self, argv: Argv<'_>) -> Result<(), ArgError> {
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
        let args = parsed(self, name, argv)?;
        self.run(cx, span, count, args)
    }
}

trait DynFieldMotion {
    fn check(&self, argv: Argv<'_>) -> Result<(), ArgError>;
    fn range_dyn(
        &self,
        name: &str,
        edit: &FieldEdit,
        operator: Option<&str>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Result<Option<Range<usize>>, CommandError>;
    fn spanned_dyn(
        &self,
        name: &str,
        edit: &mut FieldEdit,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Result<(), CommandError>;
    fn fails_when_empty_dyn(&self) -> bool;
    fn lines_dyn(
        &self,
        name: &str,
        current: usize,
        count_lines: usize,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Result<LineSpan, CommandError>;
    fn navigate_dyn(
        &self,
        name: &str,
        edit: &mut FieldEdit,
        subs: Option<&mut SubsNamespace>,
        mode: VimMode,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Result<bool, CommandError>;
}

impl<T: FieldMotion> DynFieldMotion for T {
    fn check(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        self.parse(argv).map(drop)
    }
    fn range_dyn(
        &self,
        name: &str,
        edit: &FieldEdit,
        operator: Option<&str>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Result<Option<Range<usize>>, CommandError> {
        let args = parsed(self, name, argv)?;
        Ok(self.range(edit, operator, count, args))
    }
    fn spanned_dyn(
        &self,
        name: &str,
        edit: &mut FieldEdit,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Result<(), CommandError> {
        let args = parsed(self, name, argv)?;
        self.spanned(edit, count, args);
        Ok(())
    }
    fn fails_when_empty_dyn(&self) -> bool {
        self.fails_when_empty()
    }
    fn lines_dyn(
        &self,
        name: &str,
        current: usize,
        count_lines: usize,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Result<LineSpan, CommandError> {
        let args = parsed(self, name, argv)?;
        Ok(self.lines(current, count_lines, count, args))
    }
    fn navigate_dyn(
        &self,
        name: &str,
        edit: &mut FieldEdit,
        subs: Option<&mut SubsNamespace>,
        mode: VimMode,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Result<bool, CommandError> {
        let args = parsed(self, name, argv)?;
        Ok(match subs {
            Some(subs) => self.navigate_lines(edit, subs, mode, count, args),
            None => self.navigate(edit, mode, count, args),
        })
    }
}

trait DynFieldOperator {
    fn check(&self, argv: Argv<'_>) -> Result<(), ArgError>;
    fn run_dyn(
        &self,
        name: &str,
        cx: &mut Cx<'_>,
        range: Range<usize>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> CommandResult;
    fn run_lines_dyn(
        &self,
        name: &str,
        cx: &mut Cx<'_>,
        first: usize,
        last: usize,
        argv: Argv<'_>,
    ) -> CommandResult;
}

impl<T: FieldOperator> DynFieldOperator for T {
    fn check(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        self.parse(argv).map(drop)
    }
    fn run_dyn(
        &self,
        name: &str,
        cx: &mut Cx<'_>,
        range: Range<usize>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> CommandResult {
        let args = parsed(self, name, argv)?;
        self.run(cx, range, count, args)
    }
    fn run_lines_dyn(
        &self,
        name: &str,
        cx: &mut Cx<'_>,
        first: usize,
        last: usize,
        argv: Argv<'_>,
    ) -> CommandResult {
        let args = parsed(self, name, argv)?;
        self.run_lines(cx, first, last, args)
    }
}

trait DynTopLevel {
    fn check(&self, argv: Argv<'_>) -> Result<(), ArgError>;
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
    fn check(&self, argv: Argv<'_>) -> Result<(), ArgError> {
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
        let args = parsed(self, name, argv)?;
        self.run(top, count, args)
    }
    fn run_nested_dyn(
        &self,
        name: &str,
        cx: &mut Cx<'_>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> CommandResult {
        let args = parsed(self, name, argv)?;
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
            Erased::FieldMotion(_) => "FieldMotion",
            Erased::FieldOperator(_) => "FieldOperator",
            Erased::TopLevel(_) => "TopLevel",
        })
    }
}

/// A registered command, its kind erased: what [`Registry::register`]
/// takes. Made by [`Handler::edit`], [`Handler::motion`],
/// [`Handler::operator`], [`Handler::field_motion`],
/// [`Handler::field_operator`] and [`Handler::top_level`]; nothing outside this
/// module can run one, so every nested run goes through [`Cx::run`] and
/// its depth cap:
///
/// ```compile_fail,E0616
/// # use moosub_core::cmd::Handler;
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
    FieldMotion(Box<dyn DynFieldMotion>),
    FieldOperator(Box<dyn DynFieldOperator>),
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

    pub fn field_motion(command: impl FieldMotion + 'static) -> Self {
        Self {
            erased: Erased::FieldMotion(Box::new(command)),
        }
    }

    pub fn field_operator(command: impl FieldOperator + 'static) -> Self {
        Self {
            erased: Erased::FieldOperator(Box::new(command)),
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
            Erased::Motion(_) | Erased::FieldMotion(_) => CommandKind::Motion,
            Erased::Operator(_) | Erased::FieldOperator(_) => CommandKind::Operator,
        }
    }

    pub fn check(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        match &self.erased {
            Erased::Edit(command) => command.check(argv),
            Erased::Motion(command) => command.check(argv),
            Erased::Operator(command) => command.check(argv),
            Erased::FieldMotion(command) => command.check(argv),
            Erased::FieldOperator(command) => command.check(argv),
            Erased::TopLevel(command) => command.check(argv),
        }
    }

    pub fn arg_candidates(&self, editor: &Editor) -> Vec<Cow<'static, str>> {
        match &self.erased {
            Erased::Edit(command) => command.candidates(editor),
            Erased::TopLevel(command) => command.candidates(editor),
            Erased::Motion(_)
            | Erased::Operator(_)
            | Erased::FieldMotion(_)
            | Erased::FieldOperator(_) => Vec::new(),
        }
    }

    /// Where the command, a motion, sends the cursor; `None` when it goes
    /// nowhere or is no motion. A motion never changes the document, so
    /// this is no way around [`Cx::run`].
    pub(super) fn target(
        &self,
        name: &str,
        document: &Document,
        editor: &mut MotionCx<'_>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Result<Option<usize>, CommandError> {
        match &self.erased {
            Erased::Motion(command) => command.target_dyn(name, document, editor, count, argv),
            _ => Ok(None),
        }
    }

    /// The characters the command, a field motion, spans in `edit` for
    /// `operator` (or for none); `None` when it spans nothing or is no
    /// field motion.
    pub(super) fn field_range(
        &self,
        name: &str,
        edit: &FieldEdit,
        operator: Option<&str>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Result<Option<Range<usize>>, CommandError> {
        match &self.erased {
            Erased::FieldMotion(command) => command.range_dyn(name, edit, operator, count, argv),
            _ => Ok(None),
        }
    }

    /// What the command, a field motion, leaves in `edit` when an
    /// operator takes its range ([`FieldMotion::spanned`]).
    pub(super) fn field_spanned(
        &self,
        name: &str,
        edit: &mut FieldEdit,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Result<(), CommandError> {
        match &self.erased {
            Erased::FieldMotion(command) => command.spanned_dyn(name, edit, count, argv),
            _ => Ok(()),
        }
    }

    /// Moves the cursor of the field being edited by the command, a field
    /// motion; `false` when it did not move, none is being edited or the
    /// command is no field motion.
    pub(super) fn navigate(
        &self,
        name: &str,
        editor: &mut Editor,
        subs: Option<&mut SubsNamespace>,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Result<bool, CommandError> {
        match &self.erased {
            Erased::FieldMotion(command) => navigate(&**command, name, editor, subs, count, argv),
            _ => Ok(false),
        }
    }

    /// Whether the command is a [`FieldMotion`] (else, if a motion, a
    /// line [`Motion`]).
    pub const fn is_field_motion(&self) -> bool {
        matches!(self.erased, Erased::FieldMotion(_))
    }

    /// Whether the command is a [`FieldOperator`] (else, if an operator,
    /// a line [`Operator`]).
    pub const fn is_field_operator(&self) -> bool {
        matches!(self.erased, Erased::FieldOperator(_))
    }

    /// Whether the command is a field motion that, spanning nothing
    /// under an operator, failed and leaves the cursor
    /// ([`FieldMotion::fails_when_empty`]).
    pub fn field_motion_fails_when_empty(&self) -> bool {
        match &self.erased {
            Erased::FieldMotion(command) => command.fails_when_empty_dyn(),
            _ => false,
        }
    }

    /// The whole subtitles the command, a field motion, spans under an
    /// operator from line `current` of `count_lines`
    /// ([`FieldMotion::lines`]); characters when it is none.
    pub(super) fn field_lines(
        &self,
        name: &str,
        current: usize,
        count_lines: usize,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Result<LineSpan, CommandError> {
        match &self.erased {
            Erased::FieldMotion(command) => {
                command.lines_dyn(name, current, count_lines, count, argv)
            }
            _ => Ok(LineSpan::Chars),
        }
    }
}
