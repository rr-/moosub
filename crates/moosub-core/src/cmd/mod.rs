//! The command framework: the registry and `Command`, `run_command` and the
//! errors.
//!
//! A command is one of four kinds, told apart by the trait it implements
//! (the [`Handler`] it is registered as), not by a `kind` field:
//!
//! - [`Edit`]: a plain command (`:set`, `enter_mode`). Runs with a [`Cx`]:
//!   the active document, the editor state and the registry.
//! - [`Motion`]: reads where the cursor goes (`j`). Never changes the
//!   document, so a motion key never goes through the undo history; it
//!   may change the editor state (scroll the viewport, flash a message).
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
//! # Field motions and operators
//!
//! Python's `MotionResult` is a line or a character range. Here the two
//! are separate kinds: a [`Motion`] returns a line index and an
//! [`Operator`] acts on a [`Span`] of lines, while a [`FieldMotion`]
//! returns a byte range inside the field being edited
//! ([`Modal::field_edit`](crate::editor::Modal::field_edit)) and a
//! [`FieldOperator`] acts on one. The keymap sees them as motions and
//! operators all the same. [`apply_field_operator`] runs an operator on
//! a motion's range (Python's `FieldEditController.apply_operator`),
//! [`motion_range`] only asks for the range, and [`run`] on a field
//! motion moves the field's cursor ([`FieldMotion::navigate`]). A field
//! operator run any other way (from the ex line, by [`Cx::run`]) has no
//! range and does nothing, as in Python; a line operator never gets a
//! range, nor a field operator a span.
//!
//! Differences from Python: no `kind` attribute (see above), no kwargs, and
//! the motion result split (see above). Commands are boxed without a `Send`
//! bound, so one may hold an `Rc` (a Lua state), and the registry takes new
//! ones at run time ([`Registry::register`]). Undo groups (`joins_undo`,
//! nudges) and the usage log are not ported yet.
//!
//! # Where the built-in commands live
//!
//! [`builtin::register`] registers them from one module per group, each
//! with its own `register`:
//!
//! | module | commands |
//! |---|---|
//! | `about` | `:version`, `:autoupdate` |
//! | `grid` | the grid's commands |
//! | `grid_motion` | grid motions and operators |
//! | `field` | field editor commands, helpers, operators and visual mode |
//! | `field_base` | what `field` and `field_motion` share |
//! | `field_motion` | field editor motions |
//! | `problems` | text jumps, problem listing and fixing, spelling commands and motions |
//! | `timing` | karaoke, merged, timing ex, timing selection, fade |
//! | `style` | styles, metadata, actors, languages |
//! | `file` | the file and quit half of the ex commands |
//! | `document` | includes, tabs, substitute, undo, set, themes, key bindings, help, the rest of command line editing |
//!
//! What more than one of them needs goes in `util`; test helpers in
//! `testing`.

#![expect(
    clippy::similar_names,
    reason = "`argv` holds a command's words, `args` what they parse to"
)]

/// Implements [`Command`] for `$command`: `command!(Type, AsEdit, "name",
/// "what it does", hidden, aliases(&["n"]))`. The modifiers are
/// [`StaticSpec`]'s `const` builders.
macro_rules! command {
    (
        $command:ty, $kind:ident, $name:literal, $about:literal
        $(, $modifier:ident $(($($arg:tt)*))?)* $(,)?
    ) => {
        impl $crate::cmd::Command for $command {
            const SPEC: $crate::cmd::StaticSpec = $crate::cmd::StaticSpec::named($name)
                .about($about)
                $(.$modifier($($($arg)*)?))*;
            type Kind = $crate::cmd::$kind;
        }
    };
}

/// Implements [`ParseArgs`] for `$command`: no words.
macro_rules! no_args {
    ($command:ty) => {
        impl $crate::cmd::ParseArgs for $command {
            type Args<'a> = ();

            fn parse(&self, argv: $crate::cmd::Argv<'_>) -> Result<(), $crate::cmd::ArgError> {
                $crate::cmd::no_args(argv)
            }
        }
    };
}

mod about;
pub mod argparse;
pub mod builtin;
mod cx;
mod document;
pub mod ex;
mod field;
pub(crate) mod field_base;
mod field_motion;
pub mod file;
mod grid;
mod grid_motion;
pub mod invoke;
pub(crate) mod media;
mod problems;
mod scripts;
mod style;
#[cfg(test)]
pub(crate) mod testing;
mod timing;
mod util;

pub use crate::cmd::cx::{Cx, Handler, edit_document};
pub use crate::cmd::field_base::reopen_field_edit;
pub use crate::cmd::grid::enter_timing_once;
pub use crate::cmd::scripts::{finish_edit, scripts_to_edit};
pub use crate::cmd::util::{
    Edge, marks, nearest_frame, no_video, preview_around, set_boundary, step_frames,
};

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::ops::Range;

use crate::changes::Topic;
use crate::cmd::cx::Target;
use crate::document::{Document, SubsNamespace};
use crate::editor::Editor;
use crate::field_edit::{FieldEdit, FieldName};
use crate::keymap::{CommandCatalog, CommandKind};
use crate::marks::{self, MarkPos};
use crate::session::Core;
use crate::state::VimMode;
use crate::undo::UndoError;

/// How deep [`Cx::run`] may nest.
pub const MAX_DEPTH: u8 = 32;

/// A command's place in its [`Registry`]: stable while the registry
/// lives, cheap to copy and to hold in pending input. Only
/// [`Registry::register`] and [`Registry::resolve`] make one, so an id
/// cannot be made up:
///
/// ```compile_fail
/// let id = moosub_core::cmd::CommandId(3);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CommandId(u32);

impl CommandId {
    /// An id with no registry behind it, for tests that only carry one.
    #[cfg(test)]
    pub(crate) const fn for_tests(index: u32) -> Self {
        Self(index)
    }
}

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
    /// A name that is a prefix of several commands, or of one but too
    /// short to pick it.
    Ambiguous {
        name: String,
        candidates: Vec<String>,
    },
    /// An unknown name close to known ones.
    DidYouMean {
        name: String,
        suggestions: Vec<String>,
    },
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
            Self::Ambiguous { name, candidates } => {
                const SHOWN: usize = 8;
                write!(f, "Ambiguous command: {name} (could be ")?;
                for (index, candidate) in candidates.iter().take(SHOWN).enumerate() {
                    let separator = if index == 0 { "" } else { ", " };
                    write!(f, "{separator}:{candidate}")?;
                }
                if candidates.len() > SHOWN {
                    write!(f, " and {} more", candidates.len() - SHOWN)?;
                }
                f.write_str(")")
            }
            Self::DidYouMean { name, suggestions } => {
                let suggestions: Vec<String> =
                    suggestions.iter().map(|name| format!(":{name}")).collect();
                write!(
                    f,
                    "Unknown command: {name} (did you mean {}?)",
                    suggestions.join(" or ")
                )
            }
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

/// The Levenshtein distance between `a` and `b`, in chars.
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, a) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, b) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = if a == *b {
                diagonal
            } else {
                1 + diagonal.min(above).min(row[j])
            };
            diagonal = above;
        }
    }
    row[b.len()]
}

pub type CommandResult = Result<(), CommandError>;

/// Why a command's words did not parse. Each variant names the word at
/// fault; [`Invalid`](Self::Invalid) is a command's own message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgError {
    /// A word the command takes no place for.
    Unexpected(String),
    /// Words the command does not know (all of them, as one string).
    Unrecognized(String),
    /// A `--flag` or a one-letter flag the command does not have.
    UnknownFlag(String),
    /// An option the command does not have.
    UnknownOption(String),
    /// A word that should have been a number.
    NotANumber(String),
    /// What the command needs and was not given.
    Missing(String),
    Invalid(String),
    /// What a command's [`argparse::Parser`] refused, and its usage line.
    Usage {
        message: String,
        usage: String,
    },
}

impl fmt::Display for ArgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unexpected(word) => write!(f, "unexpected argument: {word}"),
            Self::Unrecognized(words) => write!(f, "unrecognized arguments: {words}"),
            Self::UnknownFlag(word) => write!(f, "unknown flag: {word}"),
            Self::UnknownOption(word) => write!(f, "unknown option: {word}"),
            Self::NotANumber(word) => write!(f, "not a number: {word}"),
            Self::Missing(what) => write!(f, "needs {what}"),
            Self::Invalid(message) => f.write_str(message),
            Self::Usage { message, usage } => write!(f, "{message} (usage: {usage})"),
        }
    }
}

impl std::error::Error for ArgError {}

/// Turns a command's words into its typed arguments.
pub trait ParseArgs {
    type Args<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Self::Args<'a>, ArgError>;

    /// Completions for the command's words on the command line.
    fn arg_candidates(&self, _editor: &Editor) -> Vec<Cow<'static, str>> {
        Vec::new()
    }
}

/// For commands that take no words.
pub fn no_args(argv: Argv<'_>) -> Result<(), ArgError> {
    match argv.get(0) {
        None => Ok(()),
        Some(word) => Err(ArgError::Unexpected(word.to_owned())),
    }
}

pub trait Edit: ParseArgs {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, args: Self::Args<'_>) -> CommandResult;
}

/// What a motion gets of the editor: all of it to read, and only the
/// viewport, the flash and where the text cursor lands to change. A
/// motion can run in the middle of an operator, so it must not start or
/// finish one, or change the mode.
#[derive(Debug)]
pub struct MotionCx<'a> {
    editor: &'a mut Editor,
    text_cursor: Option<TextLanding>,
    span_chars: bool,
}

/// Where a motion lands the text cursor: a field of the target line and a
/// byte offset in it ([`MotionCx::place_text_cursor`]).
pub(crate) type TextLanding = (FieldName, usize);

impl<'a> MotionCx<'a> {
    pub(crate) fn new(editor: &'a mut Editor) -> Self {
        Self {
            editor,
            text_cursor: None,
            span_chars: false,
        }
    }

    /// Under a field operator, the motion spans the characters from the
    /// cursor to where it [places the text cursor](Self::place_text_cursor)
    /// when that is in the same subtitle (`` d`a ``), rather than whole
    /// subtitles (`d'a`).
    pub fn span_chars(&mut self) {
        self.span_chars = true;
    }

    /// Lands the text cursor on byte `offset` of the target line's
    /// `field` once the cursor is there, for a motion that goes to a spot
    /// in the text (a search match); `field` becomes the one normal mode
    /// edits. Only text normal mode's edit follows it; an operator's span
    /// or a visual selection ignores it.
    pub fn place_text_cursor(&mut self, field: FieldName, offset: usize) {
        self.text_cursor = Some((field, offset));
    }

    /// What [`place_text_cursor`](Self::place_text_cursor) asked for.
    pub(crate) const fn text_cursor(&self) -> Option<TextLanding> {
        self.text_cursor
    }

    /// Shows the search's matches again after `:nohlsearch`.
    pub fn show_search(&mut self) {
        self.editor.search.hidden = false;
    }

    pub fn set_viewport_top(&mut self, top: usize) {
        self.editor.set_viewport_top(top);
    }

    pub fn flash(&mut self, message: impl Into<String>) {
        self.editor.flash(message);
    }

    pub fn clear_flash(&mut self) {
        self.editor.clear_flash();
    }

    /// The spot the mark `name` names.
    pub fn mark(&self, name: char) -> Option<MarkPos> {
        self.editor.marks.get(name)
    }
}

impl std::ops::Deref for MotionCx<'_> {
    type Target = Editor;

    fn deref(&self) -> &Editor {
        self.editor
    }
}

pub trait Motion: ParseArgs {
    /// Where the cursor goes; `None` to stay. May scroll the viewport or
    /// flash a message, never change the document.
    fn target(
        &self,
        document: &Document,
        editor: &mut MotionCx<'_>,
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

/// A motion inside the field being edited. Offsets are bytes of
/// [`FieldEdit::buffer`], on character boundaries.
pub trait FieldMotion: ParseArgs {
    /// The characters an operator acts on; `operator` is its name (`None`
    /// when a visual selection or a frontend asks), for the motions that
    /// span differently under one operator (`cw`). `None` spans nothing.
    fn range(
        &self,
        edit: &FieldEdit,
        operator: Option<&str>,
        count: Option<u32>,
        args: Self::Args<'_>,
    ) -> Option<Range<usize>>;

    /// What the motion leaves behind when an operator takes the range it
    /// spans, before the operator runs: `dfx` makes `x` the last find for
    /// `;`. [`range`](Self::range) only reads, so this is where such a
    /// motion writes. The default leaves nothing.
    fn spanned(&self, _edit: &mut FieldEdit, _count: Option<u32>, _args: Self::Args<'_>) {}

    /// Whether it spans whole rows (`j`, `k`), naming them in
    /// [`FieldEdit::linewise_rows`] from [`spanned`](Self::spanned) so `y`
    /// and `d` fill the register linewise. When it spans nothing it
    /// failed, and the cursor stays rather than moving by it. The default
    /// is charwise.
    fn linewise(&self) -> bool {
        false
    }

    /// Whether, spanning nothing under an operator, it failed and the
    /// cursor stays rather than moving by it: the linewise motions, and
    /// `gj` on a subtitle's last row, which never spans into the next.
    fn fails_when_empty(&self) -> bool {
        self.linewise()
    }

    /// Under an operator, the whole subtitles it spans from the current
    /// one, `current` of `count_lines` (`dj`, `d3k`), which the operator
    /// takes through [`FieldOperator::run_lines`] instead of characters.
    /// The default spans characters.
    fn lines(
        &self,
        current: usize,
        count_lines: usize,
        count: Option<u32>,
        args: Self::Args<'_>,
    ) -> LineSpan {
        let _ = (current, count_lines, count, args);
        LineSpan::Chars
    }

    /// Moves the cursor; `false` when it did not. The default does not
    /// move, as in Python: a motion that only spans (`line`) keeps it.
    fn navigate(
        &self,
        edit: &mut FieldEdit,
        mode: VimMode,
        count: Option<u32>,
        args: Self::Args<'_>,
    ) -> bool {
        let _ = (edit, mode, count, args);
        false
    }

    /// [`navigate`](Self::navigate) with the document's lines at hand,
    /// for a motion that goes on into another subtitle (`row_down`). The
    /// default leaves them alone.
    fn navigate_lines(
        &self,
        edit: &mut FieldEdit,
        subs: &mut SubsNamespace,
        mode: VimMode,
        count: Option<u32>,
        args: Self::Args<'_>,
    ) -> bool {
        let _ = subs;
        self.navigate(edit, mode, count, args)
    }
}

/// What a [`FieldMotion`] spans under an operator, by
/// [`FieldMotion::lines`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineSpan {
    /// Characters of the field, its [`FieldMotion::range`].
    Chars,
    /// Whole subtitles, but none: `dj` on the last one fails.
    Nothing,
    /// Whole subtitles, `first..=last`.
    Lines(usize, usize),
}

/// An operator on characters of the field being edited, the range a
/// [`FieldMotion`] spans ([`apply_field_operator`]).
pub trait FieldOperator: ParseArgs {
    fn run(
        &self,
        cx: &mut Cx<'_>,
        range: Range<usize>,
        count: Option<u32>,
        args: Self::Args<'_>,
    ) -> CommandResult;

    /// The operator on whole subtitles `first..=last`, when a motion
    /// spans them ([`FieldMotion::lines`]): `dj`, `yk`, `c2j`. The
    /// default refuses.
    fn run_lines(
        &self,
        cx: &mut Cx<'_>,
        first: usize,
        last: usize,
        args: Self::Args<'_>,
    ) -> CommandResult {
        let _ = (cx, first, last, args);
        Err(CommandError::Failed(
            "this operator takes no whole subtitles".to_owned(),
        ))
    }
}

/// What a top-level command gets: the whole session but its buses.
#[derive(Debug)]
pub struct Top<'a> {
    pub core: &'a mut Core,
    pub registry: &'a Registry,
}

/// A command that needs the whole session. Only Rust code writes these
/// (scripted commands are [`Edit`]s), so one that calls [`run`] on itself
/// through its [`Top`] is ordinary recursion, with no depth cap.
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

fn args_error(name: &str, error: &ArgError) -> CommandError {
    CommandError::Args {
        command: name.to_owned(),
        message: error.to_string(),
    }
}

/// `command`'s typed arguments for `argv`, or the error naming `name`.
fn parsed<'a, T: ParseArgs + ?Sized>(
    command: &T,
    name: &str,
    argv: Argv<'a>,
) -> Result<T::Args<'a>, CommandError> {
    command
        .parse(argv)
        .map_err(|error| args_error(name, &error))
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
    /// What the command line completes its words from.
    pub completion: ArgCompletion,
    /// Whether a motion jumps.
    pub moves: Moves,
    /// Its usage line, name first (`help [command]`); empty where it
    /// was never written down.
    pub usage: Box<str>,
}

/// How a motion moves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Moves {
    #[default]
    Step,
    /// The line it leaves goes on the jump list (vim's `G`, `n`,
    /// `` ` ``), for `jump_older`.
    Jump,
}

/// What the command line completes a command's words from, past its own
/// candidates: a path, from the directory a relative one is relative
/// to, or a command's name.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ArgCompletion {
    /// The handler's own [`ParseArgs::arg_candidates`].
    #[default]
    None,
    /// The working directory, as `:e` and `:w` read it.
    FromCwd,
    /// The active document's directory, as its `Video File` is resolved.
    FromDocument,
    /// The ex commands' names (`:help`, `:keys`).
    CommandName,
    /// The active document's languages, then the handler's own candidates.
    Languages,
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
            completion: ArgCompletion::None,
            moves: Moves::Step,
            usage: "".into(),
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
    pub fn usage(mut self, usage: &str) -> Self {
        self.usage = usage.into();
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

    #[must_use]
    pub const fn completes(mut self, base: ArgCompletion) -> Self {
        self.completion = base;
        self
    }

    #[must_use]
    pub const fn jumps(mut self) -> Self {
        self.moves = Moves::Jump;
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

/// A [`Spec`] known at compile time, which a [`Command`] keeps as a
/// constant: the same builders, `const` and `Copy`, so a command's name,
/// aliases and description sit beside its type with no allocation until
/// [`Registry::add`] turns it into a [`Spec`].
#[derive(Debug, Clone, Copy)]
pub struct StaticSpec {
    name: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
    ex_visible: bool,
    requires_count: bool,
    takes_range: bool,
    completion: ArgCompletion,
    moves: Moves,
    usage: &'static str,
}

impl StaticSpec {
    pub const fn named(name: &'static str) -> Self {
        Self {
            name,
            aliases: &[],
            description: "",
            ex_visible: true,
            requires_count: false,
            takes_range: false,
            completion: ArgCompletion::None,
            moves: Moves::Step,
            usage: "",
        }
    }

    pub const fn name(&self) -> &'static str {
        self.name
    }

    #[must_use]
    pub const fn aliases(mut self, aliases: &'static [&'static str]) -> Self {
        self.aliases = aliases;
        self
    }

    #[must_use]
    pub const fn about(mut self, description: &'static str) -> Self {
        self.description = description;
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

    #[must_use]
    pub const fn completes(mut self, base: ArgCompletion) -> Self {
        self.completion = base;
        self
    }

    #[must_use]
    pub const fn jumps(mut self) -> Self {
        self.moves = Moves::Jump;
        self
    }

    #[must_use]
    pub const fn usage(mut self, usage: &'static str) -> Self {
        self.usage = usage;
        self
    }
}

impl From<StaticSpec> for Spec {
    fn from(spec: StaticSpec) -> Self {
        Self {
            name: spec.name.into(),
            aliases: spec.aliases.iter().map(|&alias| alias.into()).collect(),
            description: spec.description.into(),
            ex_visible: spec.ex_visible,
            requires_count: spec.requires_count,
            takes_range: spec.takes_range,
            completion: spec.completion,
            moves: spec.moves,
            usage: spec.usage.into(),
        }
    }
}

/// A built-in command that registers itself: its spec is a constant on
/// the type and [`Kind`](Self::Kind) says which trait it implements, so
/// [`Registry::add`] needs only the type.
///
/// A command with state of its own (a plugin's, a variant of an enum)
/// still goes through [`Registry::register`].
pub trait Command: ParseArgs + Default + 'static {
    const SPEC: StaticSpec;
    type Kind: HandlerOf<Self>;
}

/// Wraps a command as the [`Handler`] of its kind: [`AsEdit`],
/// [`AsMotion`], [`AsOperator`], [`AsFieldMotion`], [`AsFieldOperator`]
/// or [`AsTopLevel`].
pub trait HandlerOf<T> {
    fn handler(command: T) -> Handler;
}

macro_rules! kinds {
    ($($marker:ident: $kind:ident => $make:ident),* $(,)?) => {$(
        #[doc = concat!("[`Command::Kind`] of a [`", stringify!($kind), "`].")]
        #[derive(Debug)]
        pub enum $marker {}

        impl<T: $kind + 'static> HandlerOf<T> for $marker {
            fn handler(command: T) -> Handler {
                Handler::$make(command)
            }
        }
    )*};
}

kinds! {
    AsEdit: Edit => edit,
    AsMotion: Motion => motion,
    AsOperator: Operator => operator,
    AsFieldMotion: FieldMotion => field_motion,
    AsFieldOperator: FieldOperator => field_operator,
    AsTopLevel: TopLevel => top_level,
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

    /// Adds `T` under its [`Command::SPEC`].
    pub fn add<T: Command>(&mut self) -> Result<CommandId, CommandError> {
        self.register(T::SPEC.into(), T::Kind::handler(T::default()))
    }

    /// [`register`](Self::register)s each command in turn, stopping at
    /// the first error.
    pub fn register_all(
        &mut self,
        commands: impl IntoIterator<Item = (Spec, Handler)>,
    ) -> Result<(), CommandError> {
        for (spec, handler) in commands {
            self.register(spec, handler)?;
        }
        Ok(())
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
    /// A word with no exact-case match is tried again in lowercase, so
    /// `:W` and `:Lang en` work. When nothing matches, the error says
    /// which commands the word could have meant: an [`Ambiguous`] prefix
    /// lists its commands, a near miss suggests the closest names.
    ///
    /// [`Ambiguous`]: CommandError::Ambiguous
    pub fn resolve_ex(&self, word: &str) -> Result<CommandId, CommandError> {
        let lower = word.to_lowercase();
        let mut candidates = match self.resolve_ex_exactly(word) {
            Ok(id) => return Ok(id),
            Err(candidates) => candidates,
        };
        if lower != word {
            match self.resolve_ex_exactly(&lower) {
                Ok(id) => return Ok(id),
                Err(more) => candidates.extend(more),
            }
            candidates.sort_unstable_by_key(|id| id.0);
            candidates.dedup();
        }
        let names = |ids: &[CommandId]| {
            let mut names: Vec<String> = ids
                .iter()
                .map(|id| self.entry(*id).spec.name.to_string())
                .collect();
            names.sort_unstable();
            names.dedup();
            names
        };
        match candidates.len() {
            0 => {}
            1 => {
                return Err(CommandError::DidYouMean {
                    name: word.to_owned(),
                    suggestions: names(&candidates),
                });
            }
            _ => {
                return Err(CommandError::Ambiguous {
                    name: word.to_owned(),
                    candidates: names(&candidates),
                });
            }
        }
        let suggestions = self.near_misses(&lower);
        if suggestions.is_empty() {
            return Err(CommandError::Unknown(word.to_owned()));
        }
        Err(CommandError::DidYouMean {
            name: word.to_owned(),
            suggestions,
        })
    }

    /// [`resolve_ex`](Self::resolve_ex) without the case fallback and
    /// the suggestions: the command, else the distinct ex-visible
    /// commands `word` is a prefix of (too short or ambiguous to pick).
    fn resolve_ex_exactly(&self, word: &str) -> Result<CommandId, Vec<CommandId>> {
        let visible = |id: &CommandId| self.entry(*id).spec.ex_visible;
        if let Some(id) = self.resolve(word).filter(visible) {
            return Ok(id);
        }
        let mut found: Vec<CommandId> = self
            .by_name
            .iter()
            .filter(|(name, id)| name.starts_with(word) && visible(id))
            .map(|(_, id)| *id)
            .collect();
        found.sort_unstable_by_key(|id| id.0);
        found.dedup();
        if let [id] = found[..]
            && word.chars().count() >= 3
        {
            return Ok(id);
        }
        Err(found)
    }

    /// The ex-visible names closest to `word` by edit distance, when
    /// close enough to be a typo (one edit for short words, two
    /// otherwise), nearest first and at most three.
    fn near_misses(&self, word: &str) -> Vec<String> {
        let limit = if word.chars().count() <= 4 { 1 } else { 2 };
        let mut close: Vec<(usize, &str)> = self
            .by_name
            .iter()
            .filter(|(_, id)| self.entry(**id).spec.ex_visible)
            // never suggest the one that quits with an error code
            .filter(|(name, _)| !name.starts_with("cq"))
            .map(|(name, _)| (edit_distance(word, name), &**name))
            .filter(|(distance, _)| *distance <= limit)
            .collect();
        close.sort_unstable();
        close
            .into_iter()
            .take(3)
            .map(|(_, name)| name.to_owned())
            .collect()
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

    /// Every command, in the order registered.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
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
            Some(entry) => entry
                .handler
                .check(Argv::Words(args))
                .map_err(|error| error.to_string()),
            None => Err(format!("unknown command: {target}")),
        }
    }
}

/// Runs a command at the top level: an edit or operator inside one undo
/// dispatch on the active document (or with no document when none is
/// open; an operator runs doubled), a motion moving the cursor, a
/// top-level command with the whole core. Marks
/// what changed (see [`Snapshot`](crate::changes::Snapshot)).
pub fn run(
    core: &mut Core,
    registry: &Registry,
    id: CommandId,
    count: Option<u32>,
    argv: Argv<'_>,
) -> CommandResult {
    cx::dispatch(
        core,
        registry,
        id,
        &Target::Span(Span::Doubled),
        count,
        argv,
    )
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
    let result = cx::dispatch(core, registry, id, &Target::Span(span), count, argv);
    core.editor.finish_operator();
    result
}

/// The characters field motion `motion` spans in the field being edited,
/// for `operator` (see [`FieldMotion::range`]), made safe to slice the
/// buffer with ([`FieldEdit::char_range`]); `None` when none is being
/// edited, it spans nothing or `motion` is no field motion. A bad word
/// is an error.
pub fn motion_range(
    core: &Core,
    registry: &Registry,
    motion: CommandId,
    operator: Option<CommandId>,
    count: Option<u32>,
    argv: Argv<'_>,
) -> Result<Option<Range<usize>>, CommandError> {
    let Some(edit) = core.editor.modal.field_edit.as_ref() else {
        return Ok(None);
    };
    let entry = registry.entry(motion);
    let operator = operator.map(|id| &*registry.entry(id).spec.name);
    let count = entry.spec.count(count);
    let range = entry
        .handler
        .field_range(&entry.spec.name, edit, operator, count, argv)?;
    Ok(range.map(|range| edit.char_range(range)))
}

/// Runs field operator `operator` on what field motion `motion` spans
/// (its words are `argv`; the operator gets none), inside one undo
/// dispatch: Python's `FieldEditController.apply_operator`. `Ok(false)`
/// when the motion spans nothing, so nothing ran. The motion's
/// [`FieldMotion::spanned`] runs first. Leaving the pending mode is the
/// caller's, as the operator may switch modes itself.
pub fn apply_field_operator(
    core: &mut Core,
    registry: &Registry,
    operator: CommandId,
    motion: CommandId,
    count: Option<u32>,
    argv: Argv<'_>,
) -> Result<bool, CommandError> {
    let entry = registry.entry(operator);
    if !entry.handler.is_field_operator() {
        return Err(CommandError::Failed(format!(
            "{} is no field operator",
            entry.spec.name
        )));
    }
    let lines = match core.documents.active() {
        Some(open) => {
            let subs = &open.document.subs;
            let entry = registry.entry(motion);
            let current = subs.current_sub().unwrap_or(0);
            let count = entry.spec.count(count);
            entry
                .handler
                .field_lines(&entry.spec.name, current, subs.count(), count, argv)?
        }
        None => LineSpan::Chars,
    };
    match lines {
        LineSpan::Chars => {}
        LineSpan::Nothing => return Ok(false),
        LineSpan::Lines(first, last) => {
            let target = Target::Lines(first, last);
            let changed = changed_before(core, &target);
            cx::dispatch(core, registry, operator, &target, count, Argv::NONE)?;
            mark_changed(core, &target, changed);
            return Ok(true);
        }
    }
    let Some(range) = motion_range(core, registry, motion, Some(operator), count, argv)? else {
        return Ok(false);
    };
    if let Some(edit) = core.editor.modal.field_edit.as_mut() {
        let entry = registry.entry(motion);
        let count = entry.spec.count(count);
        entry
            .handler
            .field_spanned(&entry.spec.name, edit, count, argv)?;
    }
    let target = Target::Chars(range);
    let changed = changed_before(core, &target);
    let result = cx::dispatch(core, registry, operator, &target, count, Argv::NONE);
    if result.is_ok() {
        mark_changed(core, &target, changed);
    }
    if let Some(edit) = core.editor.modal.field_edit.as_mut() {
        edit.linewise_rows = None;
    }
    result.map(|()| true)
}

/// What a field operator is about to act on, for [`mark_changed`].
struct Changed {
    first: (usize, usize),
    last: (usize, usize),
    /// The characters the operator takes, or the subtitles it takes.
    size: usize,
    /// The field's characters, or the document's subtitles, before.
    before: usize,
}

/// What `target` covers, before the operator runs.
fn changed_before(core: &Core, target: &Target) -> Option<Changed> {
    let open = core.documents.active()?;
    let subs = &open.document.subs;
    let editor = &core.editor;
    let changed = match target {
        Target::Chars(range) => editor.modal.field_edit.as_ref().map(|edit| {
            let chars = |offset: usize| edit.buffer()[..offset].chars().count();
            let index = edit.subtitle_index;
            Changed {
                first: (index, chars(range.start)),
                last: (index, chars(range.end).saturating_sub(1)),
                size: edit.buffer()[range.clone()].chars().count(),
                before: edit.buffer().chars().count(),
            }
        }),
        &Target::Lines(first, last) => {
            let field = editor.modal.normal_field;
            let length = field.get(subs.line(last)).chars().count();
            Some(Changed {
                first: (first, 0),
                last: (last, length.saturating_sub(1)),
                size: last - first + 1,
                before: subs.count(),
            })
        }
        Target::Span(_) => None,
    };
    changed.filter(|changed| changed.last.0 < subs.count())
}

/// Sets the marks `[` and `]` to the first and last character a field
/// operator changed or yanked, as vim's `` `[ `` and `` `] ``, once it ran
/// (`changed` is from [`changed_before`]); for a delete both name where
/// the text was.
fn mark_changed(core: &mut Core, target: &Target, changed: Option<Changed>) {
    let (Some(changed), Some(open)) = (changed, core.documents.active()) else {
        return;
    };
    let subs = &open.document.subs;
    let editor = &mut core.editor;
    let (mut first, mut last) = (changed.first, changed.last);
    match target {
        Target::Chars(_) => {
            let now = editor.modal.field_edit.as_ref();
            let Some(edit) = now.filter(|edit| edit.subtitle_index == first.0) else {
                return;
            };
            let after = edit.buffer().chars().count();
            let size = (changed.size + after).saturating_sub(changed.before);
            last.1 = if size == 0 {
                first.1
            } else {
                first.1 + size - 1
            };
            first.1 = first.1.min(after.saturating_sub(1));
            last.1 = last.1.min(after.saturating_sub(1));
        }
        Target::Lines(..) => {
            let removed = changed.before.saturating_sub(subs.count());
            if removed > 0 {
                let row = first.0.min(subs.count().saturating_sub(1));
                first = (row, 0);
                last = (row, 0);
            }
        }
        Target::Span(_) => return,
    }
    if first.0 >= subs.count() || last.0 >= subs.count() {
        return;
    }
    editor
        .marks
        .set(marks::CHANGED_START, marks::pos_at(subs, first.0, first.1));
    editor
        .marks
        .set(marks::CHANGED_END, marks::pos_at(subs, last.0, last.1));
}

/// Runs field operator `operator` up to where motion `motion` lands
/// (`d'a`, `` y`a ``): the characters between the cursor and the text
/// cursor it places, when it [spans characters](MotionCx::span_chars)
/// and stays in the subtitle, exclusive as vim's `` ` ``; else whole
/// subtitles, from the current one to the target. `Ok(false)` when it
/// goes nowhere or spans nothing, so nothing ran.
pub fn apply_field_operator_to_motion(
    core: &mut Core,
    registry: &Registry,
    operator: CommandId,
    motion: CommandId,
    count: Option<u32>,
    argv: Argv<'_>,
) -> Result<bool, CommandError> {
    let entry = registry.entry(motion);
    if entry.handler.kind() != CommandKind::Motion {
        return Ok(false);
    }
    core.sync_content_version();
    let Some(open) = core.documents.active() else {
        return Ok(false);
    };
    let motion_count = entry.spec.count(count);
    let mut motion_cx = MotionCx::new(&mut core.editor);
    let target = entry.handler.target(
        &entry.spec.name,
        &open.document,
        &mut motion_cx,
        motion_count,
        argv,
    )?;
    let (text_cursor, span_chars) = (motion_cx.text_cursor, motion_cx.span_chars);
    let Some(target) = target else {
        return Ok(false);
    };
    let current = open.document.subs.current_sub().unwrap_or(target);
    let edit = core
        .editor
        .modal
        .field_edit
        .as_ref()
        .filter(|edit| edit.subtitle_index == current);
    let span = match (span_chars, text_cursor, edit) {
        (true, Some((_, offset)), Some(edit)) if target == current => {
            let cursor = edit.cursor();
            let range = edit.char_range(cursor.min(offset)..cursor.max(offset));
            if range.is_empty() {
                return Ok(false);
            }
            Target::Chars(range)
        }
        _ => Target::Lines(current.min(target), current.max(target)),
    };
    let changed = changed_before(core, &span);
    let result = cx::dispatch(core, registry, operator, &span, count, Argv::NONE);
    if result.is_ok() {
        mark_changed(core, &span, changed);
    }
    if let Some(edit) = core.editor.modal.field_edit.as_mut() {
        edit.linewise_rows = None;
    }
    result.map(|()| true)
}

/// Moves the cursor of the field being edited by field motion `id`, as
/// [`run`] does, telling whether it moved. A bad word is an error.
pub fn navigate(
    core: &mut Core,
    registry: &Registry,
    id: CommandId,
    count: Option<u32>,
    argv: Argv<'_>,
) -> Result<bool, CommandError> {
    let entry = registry.entry(id);
    core.editor.changes.notify(Topic::OVERLAY);
    let count = entry.spec.count(count);
    let subs = core
        .documents
        .active_mut()
        .map(|open| &mut open.document.subs);
    entry
        .handler
        .navigate(&entry.spec.name, &mut core.editor, subs, count, argv)
}

/// Where motion `id` goes in the active document, without moving the
/// cursor (it may scroll the viewport or flash): an operator's span, or
/// the end a visual selection extends to.
/// `None` when it goes nowhere or `id` is no motion. Its scrolling and
/// flash stay when the operator then fails (`d<c-d>` scrolls even if the
/// delete errors).
pub fn motion_target(
    core: &mut Core,
    registry: &Registry,
    id: CommandId,
    count: Option<u32>,
    argv: Argv<'_>,
) -> Result<Option<usize>, CommandError> {
    motion_landing(core, registry, id, count, argv).map(|(target, _)| target)
}

/// [`motion_target`], and the text cursor's field and offset in the
/// target line when the motion places it ([`MotionCx::place_text_cursor`]).
pub(crate) fn motion_landing(
    core: &mut Core,
    registry: &Registry,
    id: CommandId,
    count: Option<u32>,
    argv: Argv<'_>,
) -> Result<(Option<usize>, Option<TextLanding>), CommandError> {
    let entry = registry.entry(id);
    if entry.handler.kind() != CommandKind::Motion {
        return Ok((None, None));
    }
    core.sync_content_version();
    let open = core.documents.active().ok_or(CommandError::NoDocument)?;
    let count = entry.spec.count(count);
    let mut editor = MotionCx::new(&mut core.editor);
    let target =
        entry
            .handler
            .target(&entry.spec.name, &open.document, &mut editor, count, argv)?;
    Ok((target, editor.text_cursor()))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;
    use crate::cmd::testing;
    use crate::document::SubtitleLine;
    use crate::field_edit::{CursorAt, LastFind};

    struct Insert;
    impl ParseArgs for Insert {
        type Args<'a> = &'a str;
        fn parse<'a>(&self, argv: Argv<'a>) -> Result<&'a str, ArgError> {
            argv.get(0)
                .ok_or_else(|| ArgError::Invalid("needs text".to_owned()))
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
        fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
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
        fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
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
        assert_eq!(registry.resolve_ex("U"), Ok(id("undo")));
        assert_eq!(registry.resolve_ex("Ins"), Ok(id("insert")));
        assert_eq!(
            registry.resolve_ex("hidden_one"),
            Err(CommandError::Unknown("hidden_one".to_owned()))
        );
        assert_eq!(registry.ex_names().first(), Some(&"insert"));
    }

    #[test]
    fn unresolved_ex_names_say_what_they_could_be() {
        let (_, registry, _) = setup();
        let error = |word| registry.resolve_ex(word).unwrap_err().to_string();
        assert_eq!(
            error("scr"),
            "Ambiguous command: scr (could be :script_self, :script_undo)"
        );
        assert_eq!(
            error("SCR"),
            "Ambiguous command: SCR (could be :script_self, :script_undo)"
        );
        assert_eq!(error("in"), "Unknown command: in (did you mean :insert?)");
        assert_eq!(
            error("insrt"),
            "Unknown command: insrt (did you mean :insert?)"
        );
        assert_eq!(error("Undp"), "Unknown command: Undp (did you mean :undo?)");
        assert_eq!(
            registry.resolve_ex("frobnicate"),
            Err(CommandError::Unknown("frobnicate".to_owned()))
        );
    }

    #[test]
    fn edit_distance_counts_single_char_edits() {
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("undo", "undo"), 0);
        assert_eq!(edit_distance("ś", "s"), 1);
    }

    #[test]
    fn ambiguous_lists_are_cut_short() {
        let error = CommandError::Ambiguous {
            name: "s".to_owned(),
            candidates: (0..10).map(|n| format!("s{n}")).collect(),
        };
        assert_eq!(
            error.to_string(),
            "Ambiguous command: s (could be :s0, :s1, :s2, :s3, :s4, :s5, :s6, :s7 and 2 more)"
        );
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
        fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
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

    /// From the cursor to the end of the field; the whole field for
    /// `shout`.
    struct Rest;
    impl ParseArgs for Rest {
        type Args<'a> = ();
        fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
            no_args(argv)
        }
    }
    impl FieldMotion for Rest {
        fn range(
            &self,
            edit: &FieldEdit,
            operator: Option<&str>,
            _: Option<u32>,
            (): (),
        ) -> Option<Range<usize>> {
            let start = if operator == Some("shout") {
                0
            } else {
                edit.cursor()
            };
            (start < edit.buffer().len()).then_some(start..edit.buffer().len())
        }
        fn spanned(&self, edit: &mut FieldEdit, _: Option<u32>, (): ()) {
            edit.last_find = Some(LastFind {
                character: 'r',
                backward: false,
                till: false,
            });
        }
    }

    /// Past the end down to the middle of a character, backward.
    struct Wild;
    impl ParseArgs for Wild {
        type Args<'a> = ();
        fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
            no_args(argv)
        }
    }
    impl FieldMotion for Wild {
        fn range(
            &self,
            edit: &FieldEdit,
            _: Option<&str>,
            _: Option<u32>,
            (): (),
        ) -> Option<Range<usize>> {
            Some(edit.buffer().len() + 7..2)
        }
    }

    /// Upper-cases its range and commits the field.
    struct Shout;
    impl ParseArgs for Shout {
        type Args<'a> = ();
        fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
            no_args(argv)
        }
    }
    impl FieldOperator for Shout {
        fn run(
            &self,
            cx: &mut Cx<'_>,
            range: Range<usize>,
            _: Option<u32>,
            (): (),
        ) -> CommandResult {
            let (document, editor, _) = cx.parts();
            let (Some(document), Some(edit)) = (document, editor.modal.field_edit.as_mut()) else {
                return Err(CommandError::Failed("no field".to_owned()));
            };
            let upper = edit.buffer()[range.clone()].to_uppercase();
            edit.replace_range(range, &upper);
            edit.commit(&mut document.subs);
            Ok(())
        }
    }

    /// A motion that wants one word.
    struct NeedsWord;
    impl ParseArgs for NeedsWord {
        type Args<'a> = &'a str;
        fn parse<'a>(&self, argv: Argv<'a>) -> Result<&'a str, ArgError> {
            argv.get(0)
                .ok_or_else(|| ArgError::Invalid("needs a word".to_owned()))
        }
    }
    impl Motion for NeedsWord {
        fn target(
            &self,
            _: &Document,
            _: &mut MotionCx<'_>,
            _: Option<u32>,
            _: &str,
        ) -> Option<usize> {
            Some(0)
        }
    }

    #[test]
    fn a_motion_with_bad_arguments_reports_them() {
        let (mut core, mut registry) = testing::setup(2);
        let id = registry
            .register(Spec::new("needs_word").hidden(), Handler::motion(NeedsWord))
            .unwrap();
        let bad = motion_target(&mut core, &registry, id, None, Argv::NONE);
        assert!(
            matches!(bad, Err(CommandError::Args { ref command, .. }) if command == "needs_word"),
            "{bad:?}"
        );
        let good = motion_target(&mut core, &registry, id, None, Argv::Strs(&["x"]));
        assert_eq!(good, Ok(Some(0)));
    }

    /// One line, `abc` typed into its emptied text, the cursor on `b`.
    fn field_setup() -> (Core, Registry) {
        let (mut core, mut registry) = testing::setup(1);
        registry
            .register(Spec::new("rest").hidden(), Handler::field_motion(Rest))
            .unwrap();
        registry
            .register(Spec::new("shout").hidden(), Handler::field_operator(Shout))
            .unwrap();
        registry
            .register(Spec::new("wild").hidden(), Handler::field_motion(Wild))
            .unwrap();
        let subs = &mut core.documents.active_mut().unwrap().document.subs;
        let mut edit = FieldEdit::start(subs, FieldName::Text, true, CursorAt::End).unwrap();
        edit.insert_text("abc");
        edit.set_cursor(1);
        core.editor.modal.field_edit = Some(edit);
        (core, registry)
    }

    #[test]
    fn a_field_operator_acts_on_its_motions_range_in_one_undo_step() {
        let (mut core, registry) = field_setup();
        let [rest, shout] = ["rest", "shout"].map(|name| registry.resolve(name).unwrap());
        assert_eq!(registry.kind("rest"), Some(CommandKind::Motion));
        assert_eq!(registry.kind("shout"), Some(CommandKind::Operator));
        let range = motion_range(&core, &registry, rest, None, None, Argv::NONE);
        assert_eq!(range, Ok(Some(1..3)));
        assert!(registry.entry(rest).handler.is_field_motion());
        assert!(registry.entry(shout).handler.is_field_operator());
        assert_eq!(
            apply_field_operator(&mut core, &registry, shout, rest, None, Argv::NONE),
            Ok(true)
        );
        assert_eq!(testing::texts(&core), ["ABC"]);
        let last_find = core.editor.modal.field_edit.as_ref().unwrap().last_find;
        assert_eq!(last_find.map(|find| find.character), Some('r'));
        testing::ex(&mut core, &registry, "undo");
        assert_eq!(testing::texts(&core), ["0"]);
    }

    #[test]
    fn a_field_operator_without_a_range_does_nothing() {
        let (mut core, registry) = field_setup();
        let [rest, shout] = ["rest", "shout"].map(|name| registry.resolve(name).unwrap());
        assert_eq!(run(&mut core, &registry, shout, None, Argv::NONE), Ok(()));
        core.editor
            .modal
            .field_edit
            .as_mut()
            .unwrap()
            .set_buffer("");
        let applied = apply_field_operator(&mut core, &registry, shout, rest, None, Argv::NONE);
        assert_eq!(applied, Ok(false));
        assert_eq!(testing::texts(&core), ["0"]);
        assert_eq!(
            core.editor.modal.field_edit.as_ref().unwrap().last_find,
            None
        );
        assert_eq!(
            motion_target(&mut core, &registry, rest, None, Argv::NONE),
            Ok(None)
        );
    }

    #[test]
    fn only_a_field_operator_applies_and_bad_words_are_errors() {
        let (mut core, registry) = field_setup();
        let [rest, shout] = ["rest", "shout"].map(|name| registry.resolve(name).unwrap());
        let applied = apply_field_operator(&mut core, &registry, rest, rest, None, Argv::NONE);
        assert!(matches!(applied, Err(CommandError::Failed(_))));
        let words = Argv::Strs(&["x"]);
        let applied = apply_field_operator(&mut core, &registry, shout, rest, None, words);
        assert!(matches!(applied, Err(CommandError::Args { .. })));
        assert!(navigate(&mut core, &registry, rest, None, words).is_err());
        assert_eq!(testing::texts(&core), ["0"]);
    }

    #[test]
    fn a_motions_range_is_clamped_to_the_buffer_and_its_characters() {
        let (mut core, registry) = field_setup();
        let [wild, shout] = ["wild", "shout"].map(|name| registry.resolve(name).unwrap());
        core.editor
            .modal
            .field_edit
            .as_mut()
            .unwrap()
            .set_buffer("añc");
        let range = motion_range(&core, &registry, wild, Some(shout), None, Argv::NONE);
        assert_eq!(range, Ok(Some(1..4)));
        let applied = apply_field_operator(&mut core, &registry, shout, wild, None, Argv::NONE);
        assert_eq!(applied, Ok(true));
        assert_eq!(testing::texts(&core), ["aÑC"]);
    }

    #[test]
    fn a_field_motion_moves_the_cursor_only_if_it_navigates() {
        let (mut core, registry) = field_setup();
        let rest = registry.resolve("rest").unwrap();
        core.editor.modal.mode = VimMode::TextVisual;
        assert_eq!(
            navigate(&mut core, &registry, rest, None, Argv::NONE),
            Ok(false)
        );
        assert_eq!(run(&mut core, &registry, rest, None, Argv::NONE), Ok(()));
        let edit = core.editor.modal.field_edit.as_ref().unwrap();
        assert_eq!((edit.visual_anchor(), edit.cursor()), (None, 1));
        core.editor.modal.field_edit = None;
        assert_eq!(
            navigate(&mut core, &registry, rest, None, Argv::NONE),
            Ok(false)
        );
        let range = motion_range(&core, &registry, rest, None, None, Argv::NONE);
        assert_eq!(range, Ok(None));
    }
}
