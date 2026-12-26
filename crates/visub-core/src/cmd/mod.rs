//! The command framework: port of bubblesub2/commands/registry.py and
//! base.py (`Command`, `run_command`, the errors).
//!
//! A command is one of four kinds, told apart by the trait it implements
//! (the [`Handler`] it is registered as), not by a `kind` field:
//!
//! - [`Edit`]: a plain command (`:set`, `enter_mode`). Runs with a [`Cx`]:
//!   the active document, the editor state and the registry.
//! - [`Motion`]: reads where the cursor goes (`j`). Never changes the
//!   document, so a motion key never goes through the undo history.
//! - [`Operator`]: acts on the lines up to a motion's target, or on the
//!   current ones when doubled (`dd`).
//! - [`TopLevel`]: needs the whole session (`:undo`, `:redo`, running an
//!   ex line). Gets a [`Top`], which nothing inside a running command has.
//!
//! # Undo runs once, at the top
//!
//! [`run`] (and [`run_operator`]) are the only callers of
//! [`UndoHistory::dispatch_with`](crate::undo::UndoHistory::dispatch_with),
//! which does not nest: an edit or operator runs inside one dispatch on
//! the active document. A command that runs another goes through
//! [`Cx::run`], which calls the other command on the same [`Cx`],
//! inside the same dispatch, so the whole thing is one undo step. A
//! [`Cx`] holds the document and the
//! [`InCommand`](crate::undo::InCommand) token the dispatch handed out,
//! not the history, so no command can reach `undo`, `redo` or
//! `dispatch` itself. Only [`run`] and [`run_operator`] make a [`Cx`]
//! (its constructor and fields are private to a module of its own), so
//! a command cannot make a fresh one to reset the nesting depth or drop
//! the token, and code outside a command (a hook, a timer) runs edits
//! through [`run`], inside the undo history. With no document open the
//! token is a stand-in that refuses the same. Asking [`Cx::run`] for a
//! [`TopLevel`] command runs its [`TopLevel::run_nested`]: `:undo` and
//! `:redo` ask the token, which refuses ([`CommandError::Undo`]), and
//! any other one is refused with [`CommandError::NotAtTopLevel`].
//! Nesting is capped at [`MAX_DEPTH`] ([`CommandError::TooDeep`]).
//! Scripted commands (Lua, later) are [`Edit`]s whose `run` calls back
//! into [`Cx::run`]: they can run any command but a top-level one, any
//! number of times, and the lot undoes as one step.
//!
//! # Arguments
//!
//! A command parses its words into its own typed `Args` ([`ParseArgs`])
//! before it runs, so a bad argument never makes an undo step, and the
//! keymap can check a binding's arguments when it loads
//! ([`CommandCatalog::check_args`]). Words come from an ex line or a
//! binding as an [`Argv`], borrowed either way.
//!
//! Differences from Python: no `kind` attribute (see above), no kwargs,
//! and a motion returns a line index, not a `MotionResult` (ranges come
//! with text objects). Commands are boxed without a `Send` bound, so one
//! may hold an `Rc` (a Lua state), and the registry takes new ones at run
//! time ([`Registry::register`]). Undo groups (`joins_undo`, nudges) and
//! the usage log are not ported yet.

#![expect(
    clippy::similar_names,
    reason = "`argv` holds a command's words, `args` what they parse to"
)]

pub mod builtin;
mod cx;
pub mod ex;

pub use crate::cmd::cx::Cx;

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;

use crate::document::Document;
use crate::editor::Editor;
use crate::keymap::{CommandCatalog, CommandKind};
use crate::session::Core;
use crate::undo::UndoError;

/// How deep [`Cx::run`] may nest.
pub const MAX_DEPTH: u8 = 32;

/// A command's place in its [`Registry`]: stable while the registry
/// lives, cheap to copy and to hold in pending input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CommandId(pub u32);

/// A command's words, borrowed from an ex line or a binding.
#[derive(Debug, Clone, Copy)]
pub enum Argv<'a> {
    Words(&'a [String]),
    Strs(&'a [&'a str]),
}

impl<'a> Argv<'a> {
    pub const NONE: Argv<'static> = Argv::Strs(&[]);

    pub const fn len(self) -> usize {
        match self {
            Self::Words(words) => words.len(),
            Self::Strs(words) => words.len(),
        }
    }

    pub const fn is_empty(self) -> bool {
        self.len() == 0
    }

    pub fn get(self, index: usize) -> Option<&'a str> {
        match self {
            Self::Words(words) => words.get(index).map(String::as_str),
            Self::Strs(words) => words.get(index).copied(),
        }
    }

    pub fn iter(self) -> impl Iterator<Item = &'a str> {
        (0..self.len()).filter_map(move |index| self.get(index))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandError {
    Unknown(String),
    Args {
        command: String,
        message: String,
    },
    Failed(String),
    NotAtTopLevel(String),
    /// An undo or redo asked for from inside a command.
    Undo(UndoError),
    TooDeep,
    NoDocument,
    Duplicate(String),
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(name) => write!(f, "Unknown command: {name}"),
            Self::Args { command, message } => write!(f, "{command}: {message}"),
            Self::Failed(message) => f.write_str(message),
            Self::NotAtTopLevel(name) => {
                write!(f, "{name} cannot run from inside another command")
            }
            Self::Undo(error) => write!(f, "{error}"),
            Self::TooDeep => write!(f, "Commands nested more than {MAX_DEPTH} deep"),
            Self::NoDocument => f.write_str("No document open"),
            Self::Duplicate(name) => write!(f, "Command already registered: {name}"),
        }
    }
}

impl std::error::Error for CommandError {}

pub type CommandResult = Result<(), CommandError>;

/// Turns a command's words into its typed arguments.
pub trait ParseArgs {
    type Args<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Self::Args<'a>, String>;

    /// Completions for the command's words on the command line.
    fn arg_candidates(&self, _editor: &Editor) -> Vec<Cow<'static, str>> {
        Vec::new()
    }
}

/// For commands that take no words.
pub fn no_args(argv: Argv<'_>) -> Result<(), String> {
    match argv.get(0) {
        None => Ok(()),
        Some(word) => Err(format!("unexpected argument: {word}")),
    }
}

pub trait Edit: ParseArgs {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, args: Self::Args<'_>) -> CommandResult;
}

pub trait Motion: ParseArgs {
    /// Where the cursor goes; `None` to stay.
    fn target(
        &self,
        document: &Document,
        editor: &Editor,
        count: Option<u32>,
        args: Self::Args<'_>,
    ) -> Option<usize>;
}

/// What an operator acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Span {
    /// The key typed twice (`dd`), or the operator run as an ex command.
    Doubled,
    /// From the current line to a motion's target.
    To(usize),
}

pub trait Operator: ParseArgs {
    fn run(
        &self,
        cx: &mut Cx<'_>,
        span: Span,
        count: Option<u32>,
        args: Self::Args<'_>,
    ) -> CommandResult;
}

/// What a top-level command gets: the whole session but its buses.
#[derive(Debug)]
pub struct Top<'a> {
    pub core: &'a mut Core,
    pub registry: &'a Registry,
}

pub trait TopLevel: ParseArgs {
    fn run(&self, top: Top<'_>, count: Option<u32>, args: Self::Args<'_>) -> CommandResult;

    /// What the command does when another one runs it ([`Cx::run`]),
    /// inside that one's undo step. `None`, the default, refuses it with
    /// [`CommandError::NotAtTopLevel`]; `:undo` returns the refusal of
    /// the step's [`InCommand`](crate::undo::InCommand) instead.
    fn run_nested(
        &self,
        cx: &mut Cx<'_>,
        count: Option<u32>,
        args: Self::Args<'_>,
    ) -> Option<CommandResult> {
        let _ = (cx, count, args);
        None
    }
}

fn args_error(name: &str, message: String) -> CommandError {
    CommandError::Args {
        command: name.to_owned(),
        message,
    }
}

// The kinds, erased: each parses its words, then runs.

pub trait DynEdit {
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

pub trait DynMotion {
    fn check(&self, argv: Argv<'_>) -> Result<(), String>;
    fn target_dyn(
        &self,
        document: &Document,
        editor: &Editor,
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
        editor: &Editor,
        count: Option<u32>,
        argv: Argv<'_>,
    ) -> Option<usize> {
        // the keymap checked a binding's words when it loaded
        let args = self.parse(argv).ok()?;
        self.target(document, editor, count, args)
    }
}

pub trait DynOperator {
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

pub trait DynTopLevel {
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
        f.write_str(match self {
            Self::Edit(_) => "Edit",
            Self::Motion(_) => "Motion",
            Self::Operator(_) => "Operator",
            Self::TopLevel(_) => "TopLevel",
        })
    }
}

pub enum Handler {
    Edit(Box<dyn DynEdit>),
    Motion(Box<dyn DynMotion>),
    Operator(Box<dyn DynOperator>),
    TopLevel(Box<dyn DynTopLevel>),
}

impl Handler {
    pub fn edit(command: impl Edit + 'static) -> Self {
        Self::Edit(Box::new(command))
    }

    pub fn motion(command: impl Motion + 'static) -> Self {
        Self::Motion(Box::new(command))
    }

    pub fn operator(command: impl Operator + 'static) -> Self {
        Self::Operator(Box::new(command))
    }

    pub fn top_level(command: impl TopLevel + 'static) -> Self {
        Self::TopLevel(Box::new(command))
    }

    pub const fn kind(&self) -> CommandKind {
        match self {
            Self::Edit(_) | Self::TopLevel(_) => CommandKind::Command,
            Self::Motion(_) => CommandKind::Motion,
            Self::Operator(_) => CommandKind::Operator,
        }
    }

    pub fn check(&self, argv: Argv<'_>) -> Result<(), String> {
        match self {
            Self::Edit(command) => command.check(argv),
            Self::Motion(command) => command.check(argv),
            Self::Operator(command) => command.check(argv),
            Self::TopLevel(command) => command.check(argv),
        }
    }

    pub fn arg_candidates(&self, editor: &Editor) -> Vec<Cow<'static, str>> {
        match self {
            Self::Edit(command) => command.candidates(editor),
            Self::TopLevel(command) => command.candidates(editor),
            Self::Motion(_) | Self::Operator(_) => Vec::new(),
        }
    }
}

/// A command's name and how the ex line and the keymap treat it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub name: Box<str>,
    pub aliases: Vec<Box<str>>,
    pub description: Box<str>,
    /// `:name` runs it (and completion offers it).
    pub ex_visible: bool,
    /// It gets a count of at least 1 even when none was typed.
    pub requires_count: bool,
    /// `:A,Bname` runs it on lines A to B, selected for the run.
    pub takes_range: bool,
}

impl Spec {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            aliases: Vec::new(),
            description: "".into(),
            ex_visible: true,
            requires_count: false,
            takes_range: false,
        }
    }

    #[must_use]
    pub fn alias(mut self, alias: &str) -> Self {
        self.aliases.push(alias.into());
        self
    }

    #[must_use]
    pub fn describe(mut self, description: &str) -> Self {
        self.description = description.into();
        self
    }

    #[must_use]
    pub const fn hidden(mut self) -> Self {
        self.ex_visible = false;
        self
    }

    #[must_use]
    pub const fn requires_count(mut self) -> Self {
        self.requires_count = true;
        self
    }

    #[must_use]
    pub const fn takes_range(mut self) -> Self {
        self.takes_range = true;
        self
    }

    fn count(&self, count: Option<u32>) -> Option<u32> {
        if self.requires_count {
            Some(count.unwrap_or(1).max(1))
        } else {
            count
        }
    }
}

#[derive(Debug)]
pub struct Entry {
    pub spec: Spec,
    pub handler: Handler,
}

/// Port of registry.py: commands by id and by name or alias.
#[derive(Default)]
pub struct Registry {
    entries: Vec<Entry>,
    by_name: HashMap<Box<str>, CommandId>,
}

impl fmt::Debug for Registry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registry")
            .field("commands", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a command; a name or alias already taken is an error and adds
    /// nothing.
    pub fn register(&mut self, spec: Spec, handler: Handler) -> Result<CommandId, CommandError> {
        let names = || std::iter::once(&spec.name).chain(&spec.aliases);
        if let Some(taken) = names().find(|name| self.by_name.contains_key(&**name)) {
            return Err(CommandError::Duplicate(taken.to_string()));
        }
        let id = CommandId(u32::try_from(self.entries.len()).expect("fewer than 2^32 commands"));
        for name in names() {
            self.by_name.insert(name.clone(), id);
        }
        self.entries.push(Entry { spec, handler });
        Ok(id)
    }

    pub fn resolve(&self, name: &str) -> Option<CommandId> {
        self.by_name.get(name).copied()
    }

    pub fn entry(&self, id: CommandId) -> &Entry {
        &self.entries[id.0 as usize]
    }

    pub fn get(&self, name: &str) -> Option<&Entry> {
        self.resolve(name).map(|id| self.entry(id))
    }

    /// The command `:word` names: an ex-visible name or alias, else the one
    /// ex-visible command whose name starts with `word` (3 chars or more).
    pub fn resolve_ex(&self, word: &str) -> Result<CommandId, CommandError> {
        let visible = |id: &CommandId| self.entry(*id).spec.ex_visible;
        if let Some(id) = self.resolve(word).filter(visible) {
            return Ok(id);
        }
        if word.chars().count() >= 3 {
            let mut found = self
                .by_name
                .iter()
                .filter(|(name, id)| name.starts_with(word) && visible(id))
                .map(|(_, id)| *id);
            if let Some(first) = found.next()
                && found.all(|id| id == first)
            {
                return Ok(first);
            }
        }
        Err(CommandError::Unknown(word.to_owned()))
    }

    /// Ex-visible names and aliases, sorted (for completion).
    pub fn ex_names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self
            .by_name
            .iter()
            .filter(|(_, id)| self.entry(**id).spec.ex_visible)
            .map(|(name, _)| &**name)
            .collect();
        names.sort_unstable();
        names
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl CommandCatalog for Registry {
    fn kind(&self, target: &str) -> Option<CommandKind> {
        self.get(target).map(|entry| entry.handler.kind())
    }

    fn check_args(&self, target: &str, args: &[String]) -> Result<(), String> {
        match self.get(target) {
            Some(entry) => entry.handler.check(Argv::Words(args)),
            None => Err(format!("unknown command: {target}")),
        }
    }
}

/// Runs a command at the top level: an edit or operator inside one undo
/// dispatch on the active document (or with no document when none is
/// open; an operator runs doubled), a motion moving the cursor, a
/// top-level command with the whole core. Marks
/// [`Topic::INPUT`](crate::changes::Topic::INPUT).
pub fn run(
    core: &mut Core,
    registry: &Registry,
    id: CommandId,
    count: Option<u32>,
    argv: Argv<'_>,
) -> CommandResult {
    cx::dispatch(core, registry, id, Span::Doubled, count, argv)
}

/// Runs operator `id` on `span` at the top level, then leaves
/// operator-pending mode.
pub fn run_operator(
    core: &mut Core,
    registry: &Registry,
    id: CommandId,
    span: Span,
    count: Option<u32>,
    argv: Argv<'_>,
) -> CommandResult {
    let result = cx::dispatch(core, registry, id, span, count, argv);
    core.editor.finish_operator();
    result
}

/// Where motion `id` goes in the active document, without moving the
/// cursor: an operator's span, or the end a visual selection extends to.
/// `None` when it goes nowhere or `id` is no motion.
pub fn motion_target(
    core: &Core,
    registry: &Registry,
    id: CommandId,
    count: Option<u32>,
    argv: Argv<'_>,
) -> Result<Option<usize>, CommandError> {
    let entry = registry.entry(id);
    let Handler::Motion(command) = &entry.handler else {
        return Ok(None);
    };
    let open = core.documents.active().ok_or(CommandError::NoDocument)?;
    let count = entry.spec.count(count);
    Ok(command.target_dyn(&open.document, &core.editor, count, argv))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;
    use crate::document::SubtitleLine;

    struct Insert;
    impl ParseArgs for Insert {
        type Args<'a> = &'a str;
        fn parse<'a>(&self, argv: Argv<'a>) -> Result<&'a str, String> {
            argv.get(0).ok_or_else(|| "needs text".to_owned())
        }
    }
    impl Edit for Insert {
        fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, text: &str) -> CommandResult {
            let subs = &mut cx.document()?.subs;
            let index = subs.count();
            subs.insert_line(index, Some(SubtitleLine::with_text(text)));
            Ok(())
        }
    }

    /// Runs `insert` twice, then whatever it is told to.
    struct Script(&'static str);
    impl ParseArgs for Script {
        type Args<'a> = ();
        fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
            no_args(argv)
        }
    }
    impl Edit for Script {
        fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
            cx.run("insert", None, Argv::Strs(&["a"]))?;
            cx.run("insert", None, Argv::Strs(&["b"]))?;
            cx.run(self.0, None, Argv::NONE)
        }
    }

    struct Undo(Rc<Cell<Option<u32>>>);
    impl ParseArgs for Undo {
        type Args<'a> = ();
        fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
            no_args(argv)
        }
    }
    impl TopLevel for Undo {
        fn run(&self, top: Top<'_>, count: Option<u32>, (): ()) -> CommandResult {
            self.0.set(count);
            let open = top
                .core
                .documents
                .active_mut()
                .ok_or(CommandError::NoDocument)?;
            open.history.undo(&mut open.document);
            Ok(())
        }
    }

    fn setup() -> (Core, Registry, Rc<Cell<Option<u32>>>) {
        let seen = Rc::new(Cell::new(None));
        let mut registry = Registry::new();
        let commands = [
            (Spec::new("insert"), Handler::edit(Insert)),
            (Spec::new("script_undo"), Handler::edit(Script("undo"))),
            (
                Spec::new("script_self"),
                Handler::edit(Script("script_self")),
            ),
            (
                Spec::new("undo").alias("u").requires_count(),
                Handler::top_level(Undo(Rc::clone(&seen))),
            ),
        ];
        for (spec, handler) in commands {
            registry.register(spec, handler).unwrap();
        }
        let mut core = Core::default();
        core.open(Document::new());
        (core, registry, seen)
    }

    fn run_name(core: &mut Core, registry: &Registry, name: &str, argv: Argv<'_>) -> CommandResult {
        run(core, registry, registry.resolve(name).unwrap(), None, argv)
    }

    fn line_count(core: &Core) -> usize {
        core.documents.active().unwrap().document.subs.count()
    }

    #[test]
    fn registering_a_taken_name_or_alias_fails() {
        let (_, mut registry, _) = setup();
        let taken = registry.register(Spec::new("other").alias("u"), Handler::edit(Insert));
        assert_eq!(taken, Err(CommandError::Duplicate("u".to_owned())));
        assert!(registry.resolve("other").is_none());
    }

    #[test]
    fn ex_names_resolve_exactly_or_by_unique_prefix() {
        let (_, mut registry, _) = setup();
        registry
            .register(Spec::new("hidden_one").hidden(), Handler::edit(Insert))
            .unwrap();
        let id = |name| registry.resolve(name).unwrap();
        assert_eq!(registry.resolve_ex("u"), Ok(id("undo")));
        assert_eq!(registry.resolve_ex("ins"), Ok(id("insert")));
        assert!(registry.resolve_ex("in").is_err());
        assert!(registry.resolve_ex("scr").is_err());
        assert_eq!(
            registry.resolve_ex("hidden_one"),
            Err(CommandError::Unknown("hidden_one".to_owned()))
        );
        assert_eq!(registry.ex_names().first(), Some(&"insert"));
    }

    #[test]
    fn the_registry_is_the_keymaps_catalog() {
        let (_, registry, _) = setup();
        assert_eq!(registry.kind("u"), Some(CommandKind::Command));
        assert_eq!(registry.kind("nope"), None);
        assert!(registry.check_args("insert", &["x".to_owned()]).is_ok());
        assert_eq!(
            registry.check_args("insert", &[]),
            Err("needs text".to_owned())
        );
    }

    #[test]
    fn a_command_running_others_is_one_undo_step() {
        let (mut core, mut registry, _) = setup();
        registry
            .register(Spec::new("script_ok"), Handler::edit(Script("insert")))
            .unwrap();
        // the last nested call fails for want of an argument: still one step
        let result = run_name(&mut core, &registry, "script_ok", Argv::NONE);
        assert!(matches!(result, Err(CommandError::Args { .. })));
        assert_eq!(line_count(&core), 2);
        let open = core.documents.active_mut().unwrap();
        assert_eq!(open.history.undo_len(), 1);
        open.history.undo(&mut open.document);
        assert_eq!(open.document.subs.count(), 0);
    }

    #[test]
    fn undo_from_inside_a_command_is_an_error_not_a_panic() {
        let (mut core, registry, seen) = setup();
        let result = run_name(&mut core, &registry, "script_undo", Argv::NONE);
        assert_eq!(result, Err(CommandError::NotAtTopLevel("undo".to_owned())));
        assert_eq!(seen.get(), None);
        assert_eq!(line_count(&core), 2);
        // at the top it runs, with its required count
        run_name(&mut core, &registry, "u", Argv::NONE).unwrap();
        assert_eq!(seen.get(), Some(1));
        assert_eq!(line_count(&core), 0);
    }

    #[test]
    fn runaway_nesting_stops_at_the_cap() {
        let (mut core, registry, _) = setup();
        let result = run_name(&mut core, &registry, "script_self", Argv::NONE);
        assert_eq!(result, Err(CommandError::TooDeep));
        assert_eq!(line_count(&core), 2 * MAX_DEPTH as usize);
    }

    /// Runs itself, counting how deep it got.
    struct Recurse(Rc<Cell<u8>>);
    impl ParseArgs for Recurse {
        type Args<'a> = ();
        fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
            no_args(argv)
        }
    }
    impl Edit for Recurse {
        fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
            self.0.set(self.0.get() + 1);
            cx.run("recurse", None, Argv::NONE)
        }
    }

    #[test]
    fn the_cap_holds_with_no_document_open() {
        // a Cx comes only from `run`, at depth 0 (see `Cx`'s docs for the
        // forging that no longer compiles), so depth only grows
        let (mut core, mut registry, _) = setup();
        let depth = Rc::new(Cell::new(0));
        let handler = Handler::edit(Recurse(Rc::clone(&depth)));
        registry.register(Spec::new("recurse"), handler).unwrap();
        core.documents.close(0).unwrap();
        let result = run_name(&mut core, &registry, "recurse", Argv::NONE);
        assert_eq!(result, Err(CommandError::TooDeep));
        assert_eq!(depth.get(), MAX_DEPTH + 1);
    }

    #[test]
    fn bad_arguments_make_no_undo_step() {
        let (mut core, registry, _) = setup();
        let result = run_name(&mut core, &registry, "insert", Argv::NONE);
        assert_eq!(result.unwrap_err().to_string(), "insert: needs text");
        assert_eq!(core.documents.active().unwrap().history.undo_len(), 0);
    }

    #[test]
    fn edits_without_a_document_say_so() {
        let (mut core, registry, _) = setup();
        core.documents.close(0).unwrap();
        let result = run_name(&mut core, &registry, "insert", Argv::Strs(&["x"]));
        assert_eq!(result, Err(CommandError::NoDocument));
    }
}
