//! Key bindings per input mode, and the `bindings.txt` files (the bundled
//! one, compiled in, and the user's overlay) they come from.
//!
//! Python keeps a dict of `(mode, keys)` plus a set of every proper prefix
//! and looks keys up by building a tuple. Here each mode holds a trie
//! keyed by key token, so a lookup of a `&[&str]` allocates nothing and
//! "is this a prefix" is "does the node have children"; `remove` prunes
//! the nodes nothing needs any more instead of rebuilding the prefix set.
//!
//! Differences from Python:
//! - modes are a [`Mode`] enum; a bindings file naming another mode is
//!   refused;
//! - what Python reads from the command registry (does a target exist,
//!   do its arguments parse, is it a motion) is a [`CommandCatalog`] the
//!   caller supplies, which [`crate::cmd::Registry`] implements, so the
//!   keymap does not depend on the commands; one catalog serves both
//!   `check_target` and the kind resolver;
//! - the overlay reports skipped lines as returned warnings, and a bad
//!   `unbind` key spec is such a warning too (Python raises);
//! - [`UserBindings`] writes atomically.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::config::write_atomic;
use crate::lines::split_lines;

/// The bundled bindings, `bindings.txt`.
pub const BUNDLED_BINDINGS: &str = include_str!("bindings.txt");

/// An input mode; `Any` bindings apply in every mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    Any,
    Normal,
    Timing,
    Visual,
    OpPending,
    CommandLine,
    TextNormal,
    TextInsert,
    TextVisual,
    TextOperator,
    Overlay,
}

impl Mode {
    pub const ALL: [Mode; 11] = [
        Mode::Any,
        Mode::Normal,
        Mode::Timing,
        Mode::Visual,
        Mode::OpPending,
        Mode::CommandLine,
        Mode::TextNormal,
        Mode::TextInsert,
        Mode::TextVisual,
        Mode::TextOperator,
        Mode::Overlay,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Mode::Any => "any",
            Mode::Normal => "normal",
            Mode::Timing => "timing",
            Mode::Visual => "visual",
            Mode::OpPending => "op_pending",
            Mode::CommandLine => "command_line",
            Mode::TextNormal => "text_normal",
            Mode::TextInsert => "text_insert",
            Mode::TextVisual => "text_visual",
            Mode::TextOperator => "text_operator",
            Mode::Overlay => "overlay",
        }
    }

    pub fn from_name(name: &str) -> Option<Mode> {
        Mode::ALL.into_iter().find(|mode| mode.name() == name)
    }

    /// The mode whose keys this one falls back on: text visual mode
    /// inherits text normal mode's motions, so `bindings.txt` lists only
    /// its overrides, and normal mode without a line to edit (an empty
    /// document) takes the keys of the normal mode that edits one.
    pub fn parent(self) -> Option<Mode> {
        match self {
            Mode::Normal | Mode::TextVisual => Some(Mode::TextNormal),
            _ => None,
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(self.name())
    }
}

/// What a command does to the input state; a bound sequence has no kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandKind {
    Command,
    Motion,
    Operator,
}

/// One command of a bound sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub target: String,
    pub args: Vec<String>,
}

/// A key bound in a mode to a command with arguments, or to a sequence of
/// them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    Command {
        mode: Mode,
        keys: Vec<String>,
        kind: CommandKind,
        target: String,
        args: Vec<String>,
    },
    Sequence {
        mode: Mode,
        keys: Vec<String>,
        steps: Vec<Step>,
    },
}

impl Binding {
    /// A binding of `target` without arguments.
    pub fn command(mode: Mode, kind: CommandKind, keys: &[&str], target: &str) -> Self {
        Self::Command {
            mode,
            keys: keys.iter().map(|key| (*key).to_owned()).collect(),
            kind,
            target: target.to_owned(),
            args: Vec::new(),
        }
    }

    pub fn mode(&self) -> Mode {
        match self {
            Self::Command { mode, .. } | Self::Sequence { mode, .. } => *mode,
        }
    }

    pub fn keys(&self) -> &[String] {
        match self {
            Self::Command { keys, .. } | Self::Sequence { keys, .. } => keys,
        }
    }

    /// Writes what the binding runs, `target args`, a sequence's steps
    /// joined by ` | `.
    pub fn write_steps(&self, out: &mut String) {
        fn step(out: &mut String, target: &str, args: &[String]) {
            out.push_str(target);
            for arg in args {
                out.push(' ');
                out.push_str(arg);
            }
        }
        match self {
            Self::Command { target, args, .. } => step(out, target, args),
            Self::Sequence { steps, .. } => {
                for (at, Step { target, args }) in steps.iter().enumerate() {
                    if at > 0 {
                        out.push_str(" | ");
                    }
                    step(out, target, args);
                }
            }
        }
    }
}

/// A key that may follow a prefix, see [`Keymap::continuations`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Continuation<'a> {
    pub key: &'a str,
    /// What the prefix and this key run, if they are bound.
    pub binding: Option<&'a Binding>,
    /// Whether longer bindings start with the prefix and this key.
    pub longer: bool,
}

/// What the keymap needs to know of the command registry.
pub trait CommandCatalog {
    /// The kind of command `target` names; `None` if there is none.
    fn kind(&self, target: &str) -> Option<CommandKind>;
    /// Why `target` refuses `args`, if it does.
    fn check_args(&self, target: &str, args: &[String]) -> Result<(), String>;
}

#[derive(Debug, Default, Clone)]
struct Node {
    binding: Option<Arc<Binding>>,
    children: HashMap<Box<str>, Node>,
}

impl Node {
    fn is_empty(&self) -> bool {
        self.binding.is_none() && self.children.is_empty()
    }

    fn find<K: AsRef<str>>(&self, keys: &[K]) -> Option<&Node> {
        let mut node = self;
        for key in keys {
            node = node.children.get(key.as_ref())?;
        }
        Some(node)
    }

    fn remove(&mut self, keys: &[String]) -> Option<Arc<Binding>> {
        let Some((first, rest)) = keys.split_first() else {
            return self.binding.take();
        };
        let child = self.children.get_mut(first.as_str())?;
        let removed = child.remove(rest);
        if child.is_empty() {
            self.children.remove(first.as_str());
        }
        removed
    }

    fn collect<'a>(&'a self, out: &mut Vec<&'a Arc<Binding>>) {
        out.extend(self.binding.iter());
        for child in self.children.values() {
            child.collect(out);
        }
    }
}

/// The key bindings of every mode. Cloning shares the bindings (`Arc`)
/// and copies only the trie.
#[derive(Debug, Default, Clone)]
pub struct Keymap {
    modes: [Node; Mode::ALL.len()],
}

impl Keymap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Binds `binding.keys()` in `binding.mode()`, replacing what was there.
    pub fn add(&mut self, binding: Binding) {
        self.add_shared(Arc::new(binding));
    }

    /// [`Keymap::add`] for a binding another keymap or list also holds.
    pub fn add_shared(&mut self, binding: Arc<Binding>) {
        let mut node = &mut self.modes[binding.mode().index()];
        for key in binding.keys() {
            node = node.children.entry(key.as_str().into()).or_default();
        }
        node.binding = Some(binding);
    }

    /// Unbinds `keys` in `mode`; false if there was no such binding.
    pub fn remove(&mut self, mode: Mode, keys: &[String]) -> bool {
        self.modes[mode.index()].remove(keys).is_some()
    }

    /// Makes `bindings` the keymap's only ones.
    pub fn replace_all(&mut self, bindings: impl IntoIterator<Item = Arc<Binding>>) {
        self.modes = Default::default();
        for binding in bindings {
            self.add_shared(binding);
        }
    }

    /// Every binding, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = &Binding> {
        self.shared().into_iter().map(|binding| &**binding)
    }

    /// Every binding as a shared handle, in no particular order.
    pub fn shared(&self) -> Vec<&Arc<Binding>> {
        let mut all = Vec::new();
        for node in &self.modes {
            node.collect(&mut all);
        }
        all
    }

    fn exact<K: AsRef<str>>(&self, mode: Mode, keys: &[K]) -> Option<&Binding> {
        self.modes[mode.index()].find(keys)?.binding.as_deref()
    }

    /// The binding of `keys` in `mode`, else in its parents, else in `Any`.
    pub fn get<K: AsRef<str>>(&self, mode: Mode, keys: &[K]) -> Option<&Binding> {
        let mut at = Some(mode);
        while let Some(mode) = at {
            if let Some(binding) = self.exact(mode, keys) {
                return Some(binding);
            }
            at = mode.parent();
        }
        self.exact(Mode::Any, keys)
    }

    /// Like [`Keymap::get`] without `Any`, and a parent mode contributes
    /// only motions and operators: a parent's single-key command (text
    /// normal's `i` to enter insert mode) must not leak into a child mode
    /// that reuses that key as a text-object prefix (text visual's `iw`).
    pub fn get_exact<K: AsRef<str>>(&self, mode: Mode, keys: &[K]) -> Option<&Binding> {
        if let Some(binding) = self.exact(mode, keys) {
            return Some(binding);
        }
        let mut at = mode.parent();
        while let Some(parent) = at {
            if let Some(binding) = self.exact(parent, keys)
                && matches!(
                    binding,
                    Binding::Command {
                        kind: CommandKind::Motion | CommandKind::Operator,
                        ..
                    }
                )
            {
                return Some(binding);
            }
            at = parent.parent();
        }
        None
    }

    /// The `Any` binding of `keys` alone, for the modes that look their
    /// own bindings up with [`Keymap::get_exact`].
    pub fn get_any<K: AsRef<str>>(&self, keys: &[K]) -> Option<&Binding> {
        self.exact(Mode::Any, keys)
    }

    /// Whether `keys` start a longer binding in `mode`, its parents or `Any`.
    pub fn is_prefix<K: AsRef<str>>(&self, mode: Mode, keys: &[K]) -> bool {
        if keys.is_empty() {
            return false;
        }
        let mut at = Some(mode);
        while let Some(mode) = at {
            if self.has_longer(mode, keys) {
                return true;
            }
            at = mode.parent();
        }
        self.has_longer(Mode::Any, keys)
    }

    /// The keys that may follow `keys` in `mode`, its parents or `Any`,
    /// as [`Keymap::get`] and [`Keymap::is_prefix`] look them up: a key
    /// the mode binds hides the same key of a parent or of `Any`. Sorted
    /// by key; empty when `keys` start nothing longer.
    pub fn continuations<K: AsRef<str>>(&self, mode: Mode, keys: &[K]) -> Vec<Continuation<'_>> {
        let mut out: Vec<Continuation<'_>> = Vec::new();
        let chain = std::iter::successors(Some(mode), |mode| mode.parent());
        for mode in chain.chain((mode != Mode::Any).then_some(Mode::Any)) {
            let Some(node) = self.modes[mode.index()].find(keys) else {
                continue;
            };
            for (key, child) in &node.children {
                if out.iter().any(|seen| seen.key == &**key) {
                    continue;
                }
                out.push(Continuation {
                    key,
                    binding: child.binding.as_deref(),
                    longer: !child.children.is_empty(),
                });
            }
        }
        out.sort_unstable_by(|a, b| a.key.cmp(b.key));
        out
    }

    fn has_longer<K: AsRef<str>>(&self, mode: Mode, keys: &[K]) -> bool {
        self.modes[mode.index()]
            .find(keys)
            .is_some_and(|node| !node.children.is_empty())
    }
}

const NAMED_LITERALS: [(&str, &str); 4] = [
    ("<lt>", "<"),
    ("<gt>", ">"),
    ("<bar>", "|"),
    ("<space>", " "),
];

/// `key` as a bindings file spells it: `<space>` for a space, `<lt>`
/// for `<`, so [`tokenize_keys`] reads it back.
pub fn spell_key(key: &str) -> &str {
    NAMED_LITERALS
        .iter()
        .find(|(_, literal)| *literal == key)
        .map_or(key, |(name, _)| name)
}

/// `key` with a name [`spell_key`] gives read back as its character:
/// `<` for `<lt>`, as a frontend may send it, since a lone `<` would
/// start a key name.
pub fn literal_key(key: &str) -> &str {
    NAMED_LITERALS
        .iter()
        .find(|(name, _)| *name == key)
        .map_or(key, |(_, literal)| literal)
}

/// A line of a bindings file that can't be used; the text is Python's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeymapError(pub String);

impl fmt::Display for KeymapError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.0)
    }
}

impl std::error::Error for KeymapError {}

/// Splits `raw` into key tokens: each character, or a `<name>` (lower
/// cased, with `<lt> <gt> <bar> <space>` as the characters they name).
pub fn tokenize_keys(raw: &str) -> Result<Vec<String>, KeymapError> {
    let mut tokens = Vec::new();
    let mut rest = raw;
    while let Some(first) = rest.chars().next() {
        if first == '<' {
            let Some(end) = rest.find('>') else {
                return Err(KeymapError(format!("Unterminated key token: {raw:?}")));
            };
            let token = rest[..=end].to_lowercase();
            let literal = NAMED_LITERALS
                .iter()
                .find_map(|(name, literal)| (*name == token).then_some(*literal));
            tokens.push(literal.map_or(token, str::to_owned));
            rest = &rest[end + 1..];
        } else {
            tokens.push(first.to_string());
            rest = &rest[first.len_utf8()..];
        }
    }
    Ok(tokens)
}

/// The key loop's own action, not a command: a sequence step
/// `move <motion> [args...]` moves the cursor by that motion, as a
/// bound motion key does.
pub const MOVE: &str = "move";

/// The motion and its arguments a step names: `move`'s own words, or
/// the step itself.
pub fn unwrap_move<'a>(target: &'a str, args: &'a [String]) -> Option<(&'a str, &'a [String])> {
    if target != MOVE {
        return Some((target, args));
    }
    let (motion, args) = args.split_first()?;
    Some((motion, args))
}

/// Refuses a binding that would fail on every keypress: a target no
/// command is registered under, or arguments its parser rejects.
/// `move` takes a motion and its arguments.
pub fn check_target(
    catalog: &dyn CommandCatalog,
    target: &str,
    args: &[String],
) -> Result<(), KeymapError> {
    if target == MOVE {
        let Some((motion, motion_args)) = unwrap_move(target, args) else {
            return Err(KeymapError(format!("{MOVE} needs a motion")));
        };
        if catalog.kind(motion) != Some(CommandKind::Motion) {
            return Err(KeymapError(format!("{MOVE}: {motion} is no motion")));
        }
        return catalog.check_args(motion, motion_args).map_err(KeymapError);
    }
    if catalog.kind(target).is_none() {
        return Err(KeymapError(format!("Unknown command: {target}")));
    }
    catalog.check_args(target, args).map_err(KeymapError)
}

fn parse_sequence_steps(tokens: &[&str]) -> Vec<Step> {
    tokens
        .split(|token| *token == "|")
        .filter(|step| !step.is_empty())
        .map(|step| Step {
            target: step[0].to_owned(),
            args: step[1..].iter().map(|arg| (*arg).to_owned()).collect(),
        })
        .collect()
}

/// Builds the binding of one `mode keys target [args...]` line's fields.
pub fn parse_binding_fields(
    catalog: &dyn CommandCatalog,
    mode: &str,
    key_spec: &str,
    rest: &[&str],
) -> Result<Binding, KeymapError> {
    let mode = Mode::from_name(mode).ok_or_else(|| KeymapError(format!("Unknown mode: {mode}")))?;
    if rest.is_empty() {
        return Err(KeymapError("missing target".to_owned()));
    }
    if rest.contains(&"|") {
        let steps = parse_sequence_steps(rest);
        for step in &steps {
            check_target(catalog, &step.target, &step.args)?;
        }
        return Ok(Binding::Sequence {
            mode,
            keys: tokenize_keys(key_spec)?,
            steps,
        });
    }
    let target = rest[0];
    let args: Vec<String> = rest[1..].iter().map(|arg| (*arg).to_owned()).collect();
    check_target(catalog, target, &args)?;
    let kind = catalog.kind(target).unwrap_or(CommandKind::Command);
    Ok(Binding::Command {
        mode,
        keys: tokenize_keys(key_spec)?,
        kind,
        target: target.to_owned(),
        args,
    })
}

/// Loads a bindings file strictly (the bundled one is trusted): the first
/// bad line is an error saying `origin:lineno`.
pub fn load_keymap(
    text: &str,
    origin: &str,
    catalog: &dyn CommandCatalog,
) -> Result<Keymap, KeymapError> {
    let mut keymap = Keymap::new();
    for (at, raw_line) in split_lines(text).enumerate() {
        let lineno = at + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let [mode, key_spec, rest @ ..] = words.as_slice() else {
            return Err(KeymapError(format!(
                "{origin}:{lineno}: not enough values to unpack (expected at least 2, got {}): {raw_line:?}",
                words.len()
            )));
        };
        let binding = parse_binding_fields(catalog, mode, key_spec, rest)
            .map_err(|error| KeymapError(format!("{origin}:{lineno}: {error}: {raw_line:?}")))?;
        keymap.add(binding);
    }
    Ok(keymap)
}

/// Applies a user bindings file's `text` on top of `keymap`: the grammar of
/// [`load_keymap`] plus `unbind <mode> <keys>`. The file is user-editable
/// and can go stale, so a bad line is skipped and reported, not an error.
pub fn load_keymap_overlay(
    keymap: &mut Keymap,
    text: &str,
    origin: &str,
    catalog: &dyn CommandCatalog,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for (at, raw_line) in split_lines(text).enumerate() {
        let lineno = at + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let [first, second, rest @ ..] = words.as_slice() else {
            warnings.push(format!(
                "{origin}:{lineno}: incomplete line, skipping: {raw_line:?}"
            ));
            continue;
        };
        if *first == "unbind" {
            let [key_spec] = rest else {
                warnings.push(format!(
                    "{origin}:{lineno}: expected 'unbind <mode> <keys>', skipping: {raw_line:?}"
                ));
                continue;
            };
            let unbound = Mode::from_name(second)
                .ok_or_else(|| KeymapError(format!("Unknown mode: {second}")))
                .and_then(|mode| Ok((mode, tokenize_keys(key_spec)?)));
            match unbound {
                Ok((mode, keys)) => {
                    keymap.remove(mode, &keys);
                }
                Err(error) => {
                    warnings.push(format!(
                        "{origin}:{lineno}: {error}, skipping: {raw_line:?}"
                    ));
                }
            }
            continue;
        }
        match parse_binding_fields(catalog, first, second, rest) {
            Ok(binding) => keymap.add(binding),
            Err(error) => {
                warnings.push(format!(
                    "{origin}:{lineno}: {error}, skipping: {raw_line:?}"
                ));
            }
        }
    }
    warnings
}

/// The mode and keys a bindings file line binds or unbinds.
fn line_target(line: &str) -> Option<(&str, Vec<String>)> {
    let mut words = line.split_whitespace().peekable();
    let first = words.peek()?;
    if first.starts_with('#') {
        return None;
    }
    if *first == "unbind" {
        words.next();
    }
    let mode = words.next()?;
    let keys = words.next()?;
    Some((mode, tokenize_keys(keys).ok()?))
}

/// The user's `bindings.txt` overlay, applied over a keymap whose other
/// bindings (the bundled ones, plugins') are kept in `base`: it can be
/// applied again after the file changes ([`UserBindings::reload`]), and
/// `:bind` and `:unbind` write to it, the way `:set` writes the settings
/// file.
///
/// `base` shares the keymap's bindings (`Arc`), and is a snapshot taken at
/// [`UserBindings::apply`]: a binding a plugin adds later is lost on
/// reload, as in Python.
#[derive(Debug)]
pub struct UserBindings {
    pub path: PathBuf,
    pub base: Vec<Arc<Binding>>,
}

impl UserBindings {
    /// Remembers `keymap`'s bindings as the base and applies the file.
    pub fn apply(
        keymap: &mut Keymap,
        path: &Path,
        catalog: &dyn CommandCatalog,
    ) -> (Self, Vec<String>) {
        let user = Self {
            path: path.to_owned(),
            base: keymap.shared().into_iter().map(Arc::clone).collect(),
        };
        let warnings = user.apply_file(keymap, catalog);
        (user, warnings)
    }

    /// Starts over from the base and applies the file as it is now.
    pub fn reload(&self, keymap: &mut Keymap, catalog: &dyn CommandCatalog) -> Vec<String> {
        keymap.replace_all(self.base.iter().map(Arc::clone));
        self.apply_file(keymap, catalog)
    }

    fn apply_file(&self, keymap: &mut Keymap, catalog: &dyn CommandCatalog) -> Vec<String> {
        match fs::read_to_string(&self.path) {
            Ok(text) => {
                load_keymap_overlay(keymap, &text, &self.path.display().to_string(), catalog)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => vec![format!("{}: {error}, skipping", self.path.display())],
        }
    }

    /// Writes a `:bind` line, replacing any line for the same keys.
    pub fn persist_bind(&self, mode: &str, key_spec: &str, rest: &[&str]) -> io::Result<()> {
        let keys = tokenize_keys(key_spec).map_err(io::Error::other)?;
        let mut lines = self.lines_without(mode, &keys)?;
        let mut line = format!("{mode} {key_spec}");
        for word in rest {
            line.push(' ');
            line.push_str(word);
        }
        lines.push(line);
        self.write(&lines)
    }

    /// Writes a `:unbind`: drops the file's line for the keys, and for a
    /// binding of the base (the defaults' or a plugin's) adds an `unbind`.
    pub fn persist_unbind(&self, mode: &str, key_spec: &str) -> io::Result<()> {
        let keys = tokenize_keys(key_spec).map_err(io::Error::other)?;
        let mut lines = self.lines_without(mode, &keys)?;
        let in_base = self
            .base
            .iter()
            .any(|binding| binding.mode().name() == mode && binding.keys() == keys);
        if in_base {
            lines.push(format!("unbind {mode} {key_spec}"));
        }
        self.write(&lines)
    }

    /// The file's lines but those binding or unbinding `mode` `keys`.
    fn lines_without(&self, mode: &str, keys: &[String]) -> io::Result<Vec<String>> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        Ok(split_lines(&text)
            .filter(|line| {
                line_target(line).is_none_or(|(line_mode, line_keys)| {
                    (line_mode, line_keys.as_slice()) != (mode, keys)
                })
            })
            .map(str::to_owned)
            .collect())
    }

    fn write(&self, lines: &[String]) -> io::Result<()> {
        let mut text = String::new();
        for line in lines {
            text.push_str(line);
            text.push('\n');
        }
        write_atomic(&self.path, text.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::Registry;
    use crate::cmd::builtin;
    use crate::test_support::TempDir;

    /// The real registry, with the commands ported so far.
    fn catalog() -> Registry {
        let mut registry = Registry::new();
        builtin::register(&mut registry).expect("registers");
        crate::cmd::testing::register_stand_ins(&mut registry);
        registry
    }

    fn keys(spec: &[&str]) -> Vec<String> {
        spec.iter().map(|key| (*key).to_owned()).collect()
    }

    fn keymap_of(entries: &[(Mode, CommandKind, &[&str], &str)]) -> Keymap {
        let mut keymap = Keymap::new();
        for (mode, kind, keys, target) in entries {
            keymap.add(Binding::command(*mode, *kind, keys, target));
        }
        keymap
    }

    fn target(binding: Option<&Binding>) -> Option<&str> {
        binding.and_then(|binding| match binding {
            Binding::Command { target, .. } => Some(target.as_str()),
            Binding::Sequence { .. } => None,
        })
    }

    #[test]
    fn normal_mode_without_a_line_falls_back_to_text_normal() {
        let keymap = keymap_of(&[(Mode::TextNormal, CommandKind::Motion, &["j"], "flow")]);
        assert_eq!(target(keymap.get(Mode::Normal, &["j"])), Some("flow"));
        assert_eq!(target(keymap.get(Mode::Visual, &["j"])), None);
    }

    #[test]
    fn visual_mode_override_wins_over_the_inherited_normal_binding() {
        let keymap = keymap_of(&[
            (
                Mode::Normal,
                CommandKind::Command,
                &["o"],
                "sub_seek_to_other_boundary",
            ),
            (
                Mode::Visual,
                CommandKind::Command,
                &["o"],
                "swap_selection_ends",
            ),
        ]);
        assert_eq!(
            target(keymap.get(Mode::Visual, &["o"])),
            Some("swap_selection_ends")
        );
        assert_eq!(
            target(keymap.get(Mode::Normal, &["o"])),
            Some("sub_seek_to_other_boundary")
        );
    }

    #[test]
    fn any_applies_in_every_mode() {
        let keymap = keymap_of(&[(Mode::Any, CommandKind::Command, &["<esc>"], "undo")]);
        for mode in Mode::ALL {
            assert_eq!(target(keymap.get(mode, &["<esc>"])), Some("undo"), "{mode}");
        }
        assert_eq!(keymap.get_exact(Mode::Normal, &["<esc>"]), None);
    }

    #[test]
    fn text_visual_get_exact_inherits_a_motion_from_text_normal() {
        let keymap = keymap_of(&[(Mode::TextNormal, CommandKind::Motion, &["h"], "char")]);
        assert_eq!(
            target(keymap.get_exact(Mode::TextVisual, &["h"])),
            Some("char")
        );
    }

    #[test]
    fn text_visual_get_exact_does_not_inherit_a_command() {
        let keymap = keymap_of(&[(
            Mode::TextNormal,
            CommandKind::Command,
            &["i"],
            "enter_insert",
        )]);
        assert_eq!(keymap.get_exact(Mode::TextVisual, &["i"]), None);
        // `get` does inherit it
        assert_eq!(
            target(keymap.get(Mode::TextVisual, &["i"])),
            Some("enter_insert")
        );
    }

    #[test]
    fn text_visual_is_prefix_inherits_from_text_normal() {
        let keymap = keymap_of(&[(
            Mode::TextNormal,
            CommandKind::Motion,
            &["g", "e"],
            "word_end",
        )]);
        assert!(keymap.is_prefix(Mode::TextVisual, &["g"]));
        assert!(!keymap.is_prefix(Mode::TextVisual, &["g", "e"]));
        assert!(!keymap.is_prefix(Mode::Timing, &["g"]));
        assert!(!keymap.is_prefix::<&str>(Mode::TextNormal, &[]));
    }

    #[test]
    fn continuations_list_the_next_keys_the_mode_hiding_its_parents() {
        let keymap = keymap_of(&[
            (Mode::Normal, CommandKind::Command, &["g", "t"], "tab_next"),
            (
                Mode::TextNormal,
                CommandKind::Motion,
                &["g", "t"],
                "word_end",
            ),
            (
                Mode::TextNormal,
                CommandKind::Motion,
                &["g", "e"],
                "word_end",
            ),
            (Mode::Any, CommandKind::Command, &["g", "x", "y"], "undo"),
        ]);
        let next = keymap.continuations(Mode::Normal, &["g"]);
        let shown: Vec<_> = next
            .iter()
            .map(|c| (c.key, target(c.binding), c.longer))
            .collect();
        assert_eq!(
            shown,
            [
                ("e", Some("word_end"), false),
                ("t", Some("tab_next"), false),
                ("x", None, true),
            ]
        );
        assert!(keymap.continuations(Mode::Timing, &["t"]).is_empty());
    }

    #[test]
    fn remove_deletes_the_binding() {
        let mut keymap = keymap_of(&[(Mode::Normal, CommandKind::Command, &["x"], "undo")]);
        assert!(keymap.remove(Mode::Normal, &keys(&["x"])));
        assert_eq!(keymap.get(Mode::Normal, &["x"]), None);
    }

    #[test]
    fn remove_of_a_missing_binding_is_false() {
        let mut keymap = Keymap::new();
        assert!(!keymap.remove(Mode::Normal, &keys(&["x"])));
        assert!(!keymap.remove(Mode::Normal, &keys(&["x", "y"])));
    }

    #[test]
    fn remove_prunes_a_prefix_no_other_binding_shares() {
        let mut keymap = keymap_of(&[(Mode::Normal, CommandKind::Command, &["g", "g"], "top")]);
        keymap.remove(Mode::Normal, &keys(&["g", "g"]));
        assert!(!keymap.is_prefix(Mode::Normal, &["g"]));
    }

    #[test]
    fn remove_keeps_a_prefix_another_binding_shares() {
        let mut keymap = keymap_of(&[
            (Mode::Normal, CommandKind::Command, &["g", "g"], "top"),
            (Mode::Normal, CommandKind::Command, &["g", "e"], "word_end"),
        ]);
        keymap.remove(Mode::Normal, &keys(&["g", "g"]));
        assert!(keymap.is_prefix(Mode::Normal, &["g"]));
    }

    #[test]
    fn a_binding_that_is_also_a_prefix_survives_removing_the_longer_one() {
        let mut keymap = keymap_of(&[
            (Mode::Normal, CommandKind::Command, &["g"], "top"),
            (Mode::Normal, CommandKind::Command, &["g", "g"], "top"),
        ]);
        keymap.remove(Mode::Normal, &keys(&["g", "g"]));
        assert_eq!(target(keymap.get(Mode::Normal, &["g"])), Some("top"));
        assert!(!keymap.is_prefix(Mode::Normal, &["g"]));
    }

    #[test]
    fn replace_all_makes_the_given_bindings_the_only_ones() {
        let mut keymap = keymap_of(&[(Mode::Normal, CommandKind::Command, &["g", "g"], "top")]);
        let other = Binding::command(Mode::Timing, CommandKind::Command, &["u"], "undo");
        keymap.replace_all([Arc::new(other.clone())]);
        assert_eq!(keymap.iter().collect::<Vec<_>>(), [&other]);
        assert!(!keymap.is_prefix(Mode::Normal, &["g"]));
    }

    #[test]
    fn tokenize_keys_reads_characters_and_named_tokens() {
        let cases: [(&str, &[&str]); 6] = [
            ("gg", &["g", "g"]),
            ("<C-J>x", &["<c-j>", "x"]),
            ("a<lt>b<gt>", &["a", "<", "b", ">"]),
            ("<bar><space>", &["|", " "]),
            ("日本", &["日", "本"]),
            ("", &[]),
        ];
        for (raw, expected) in cases {
            assert_eq!(tokenize_keys(raw).expect("tokenizes"), expected, "{raw}");
        }
        let error = tokenize_keys("a<b").expect_err("unterminated");
        assert_eq!(error.to_string(), "Unterminated key token: \"a<b\"");
    }

    #[test]
    fn parse_binding_fields_matches_the_load_grammar() {
        let binding = parse_binding_fields(&catalog(), "normal", "gg", &["enter_mode", "normal"])
            .expect("parses");
        assert_eq!(
            binding,
            Binding::Command {
                mode: Mode::Normal,
                keys: keys(&["g", "g"]),
                kind: CommandKind::Command,
                target: "enter_mode".to_owned(),
                args: keys(&["normal"]),
            }
        );
    }

    #[test]
    fn parse_binding_fields_takes_the_kind_from_the_catalog() {
        let binding =
            parse_binding_fields(&catalog(), "normal", "j", &["relative", "1"]).expect("parses");
        assert!(matches!(
            binding,
            Binding::Command {
                kind: CommandKind::Motion,
                ..
            }
        ));
    }

    #[test]
    fn parse_binding_fields_builds_a_sequence() {
        let binding = parse_binding_fields(
            &catalog(),
            "normal",
            "x",
            &["undo", "|", "enter_mode", "visual", "|", "|"],
        )
        .expect("parses");
        let Binding::Sequence { steps, .. } = binding else {
            panic!("not a sequence: {binding:?}");
        };
        assert_eq!(
            steps,
            [
                Step {
                    target: "undo".to_owned(),
                    args: vec![]
                },
                Step {
                    target: "enter_mode".to_owned(),
                    args: keys(&["visual"])
                }
            ]
        );
    }

    #[test]
    fn parse_binding_fields_rejects_what_it_cannot_bind() {
        for (mode, rest, message) in [
            ("normal", &[][..], "missing target"),
            ("normal", &["nope"], "Unknown command: nope"),
            ("sideways", &["undo"], "Unknown mode: sideways"),
            ("normal", &["undo", "|", "nope"], "Unknown command: nope"),
        ] {
            let error = parse_binding_fields(&catalog(), mode, "x", rest).expect_err("refused");
            assert_eq!(error.to_string(), message);
        }
    }

    fn overlaid(keymap: &mut Keymap, text: &str) -> Vec<String> {
        load_keymap_overlay(keymap, text, "bindings.txt", &catalog())
    }

    #[test]
    fn an_overlay_adds_a_new_binding() {
        let mut keymap = Keymap::new();
        let warnings = overlaid(&mut keymap, "normal X enter_mode normal\n");
        let binding = keymap.get(Mode::Normal, &["X"]).expect("bound");
        assert!(matches!(
            binding,
            Binding::Command { target, args, .. }
                if target == "enter_mode" && args == &["normal".to_owned()]
        ));
        assert!(warnings.is_empty());
    }

    #[test]
    fn an_overlay_unbinds_a_default() {
        let mut keymap = keymap_of(&[(Mode::Normal, CommandKind::Command, &["u"], "undo")]);
        let warnings = overlaid(&mut keymap, "unbind normal u\nunbind normal q\n");
        assert_eq!(keymap.get(Mode::Normal, &["u"]), None);
        assert!(warnings.is_empty());
    }

    #[test]
    fn an_overlay_comments_and_blank_lines_are_ignored() {
        let mut keymap = Keymap::new();
        let warnings = overlaid(&mut keymap, "# a comment\n\nnormal X enter_mode normal\n");
        assert!(keymap.get(Mode::Normal, &["X"]).is_some());
        assert!(warnings.is_empty());
    }

    #[test]
    fn an_overlay_skips_bad_lines_and_reads_on() {
        for (line, message) in [
            ("normal X", "missing target"),
            ("normal", "incomplete line"),
            ("normal X nope", "Unknown command: nope"),
            ("normal X enter_mode sideways", "unknown mode: sideways"),
            ("normal X undo | nope", "Unknown command: nope"),
            ("sideways X undo", "Unknown mode: sideways"),
            ("normal <X undo", "Unterminated key token"),
        ] {
            let mut keymap = keymap_of(&[(Mode::Normal, CommandKind::Command, &["u"], "undo")]);
            let warnings = overlaid(
                &mut keymap,
                &format!("{line}\nnormal Y enter_mode normal\n"),
            );
            assert_eq!(keymap.get(Mode::Normal, &["X"]), None, "{line}");
            assert!(keymap.get(Mode::Normal, &["Y"]).is_some(), "{line}");
            assert_eq!(warnings.len(), 1, "{line}");
            assert!(warnings[0].starts_with("bindings.txt:1: "), "{warnings:?}");
            assert!(warnings[0].contains(message), "{warnings:?}");
            assert!(warnings[0].contains("skipping"), "{warnings:?}");
        }
    }

    #[test]
    fn a_malformed_unbind_changes_nothing() {
        let mut keymap = keymap_of(&[(Mode::Normal, CommandKind::Command, &["u"], "undo")]);
        let warnings = overlaid(&mut keymap, "unbind normal u extra\nunbind sideways u\n");
        assert!(keymap.get(Mode::Normal, &["u"]).is_some());
        assert_eq!(warnings.len(), 2);
    }

    #[test]
    fn load_keymap_names_the_line_it_refuses() {
        let error = load_keymap("normal j relative 1\nnormal x\n", "b.txt", &catalog())
            .expect_err("refused");
        assert!(error.0.starts_with("b.txt:2: "), "{error}");
        let error = load_keymap("normal x nope\n", "b.txt", &catalog()).expect_err("refused");
        assert_eq!(error.0, "b.txt:1: Unknown command: nope: \"normal x nope\"");
        let keymap = load_keymap(
            "# c\nnormal j relative 1\nnormal d sub_delete\n",
            "b.txt",
            &catalog(),
        )
        .expect("loads");
        assert!(keymap.get(Mode::Normal, &["j"]).is_some());
    }

    /// Accepts any command, as a keymap test of the bundled file needs.
    /// Takes every target, as a motion so that `move` takes it too.
    struct Anything;

    impl CommandCatalog for Anything {
        fn kind(&self, _target: &str) -> Option<CommandKind> {
            Some(CommandKind::Motion)
        }

        fn check_args(&self, _target: &str, _args: &[String]) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn the_bundled_bindings_of_ported_commands_take_the_registry_kinds() {
        let registry = catalog();
        let mut keymap = Keymap::new();
        let mut bound = 0;
        for line in BUNDLED_BINDINGS
            .lines()
            .filter(|line| !line.starts_with('#'))
        {
            let words: Vec<&str> = line.split_whitespace().collect();
            // search mode isn't ported, so `enter_mode` refuses it
            // a sequence binds only once every step's command is ported
            if let [mode, keys, target, rest @ ..] = words.as_slice()
                && registry.resolve(target).is_some()
                && rest.split(|word| *word == "|").skip(1).all(|step| {
                    step.first()
                        .is_some_and(|step| registry.resolve(step).is_some())
                })
                && !rest.first().is_some_and(|arg| arg.starts_with("search"))
            {
                let mut fields = vec![*target];
                fields.extend_from_slice(rest);
                keymap.add(parse_binding_fields(&registry, mode, keys, &fields).expect(line));
                bound += 1;
            }
        }
        assert!(bound > 20, "{bound}");
        let kind = |mode, keys: &[&str]| match keymap.get(mode, keys) {
            Some(Binding::Command { kind, .. }) => Some(*kind),
            _ => None,
        };
        assert_eq!(kind(Mode::Normal, &["j"]), Some(CommandKind::Motion));
        assert_eq!(kind(Mode::Timing, &["d"]), Some(CommandKind::Operator));
        assert_eq!(kind(Mode::Normal, &["u"]), Some(CommandKind::Command));
        assert_eq!(kind(Mode::Visual, &["k"]), Some(CommandKind::Motion));
        // and the real arguments are checked
        let error = parse_binding_fields(&registry, "normal", "j", &["relative", "x"]);
        assert_eq!(error.expect_err("refused").to_string(), "not a number: x");
    }

    #[test]
    fn normal_mode_s_p_and_r_edit_and_playback_has_its_own_keys() {
        let keymap = load_keymap(BUNDLED_BINDINGS, "bindings.txt", &Anything).expect("loads");
        let bound = |mode, key| target(keymap.get(mode, &[key])).map(str::to_owned);
        assert_eq!(bound(Mode::TextNormal, "p").as_deref(), Some("smart_paste"));
        assert_eq!(
            bound(Mode::TextNormal, "R").as_deref(),
            Some("enter_insert")
        );
        assert_eq!(bound(Mode::Timing, "p").as_deref(), Some("toggle_pause"));
        assert_eq!(
            bound(Mode::Timing, "r").as_deref(),
            Some("play_current_subtitle")
        );
        for mode in [Mode::TextNormal, Mode::Timing] {
            assert_eq!(bound(mode, "<a-p>").as_deref(), Some("toggle_pause"));
            assert_eq!(
                bound(mode, "<a-r>").as_deref(),
                Some("play_current_subtitle")
            );
        }
    }

    #[test]
    fn the_bundled_bindings_load() {
        let keymap = load_keymap(BUNDLED_BINDINGS, "bindings.txt", &Anything).expect("loads");
        let lines = BUNDLED_BINDINGS
            .lines()
            .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
            .count();
        assert!(keymap.iter().count() > 400);
        assert!(keymap.iter().count() <= lines);
        assert!(keymap.get(Mode::Normal, &["j"]).is_some());
        let sequence = keymap.get(Mode::TextInsert, &["<c-j>"]).expect("bound");
        assert!(matches!(sequence, Binding::Sequence { steps, .. } if steps.len() == 3));
    }

    fn user_file(dir: &TempDir) -> PathBuf {
        dir.path().join("config").join("bindings.txt")
    }

    #[test]
    fn user_bindings_apply_and_reload_over_the_base() {
        let dir = TempDir::new();
        let path = user_file(&dir);
        let mut keymap = keymap_of(&[(Mode::Normal, CommandKind::Command, &["u"], "undo")]);
        let (user, warnings) = UserBindings::apply(&mut keymap, &path, &catalog());
        assert!(warnings.is_empty());
        assert!(keymap.get(Mode::Normal, &["u"]).is_some());

        fs::create_dir_all(path.parent().expect("dir")).expect("makes the dir");
        fs::write(&path, "unbind normal u\nnormal X enter_mode normal\n").expect("writes");
        assert!(user.reload(&mut keymap, &catalog()).is_empty());
        assert_eq!(keymap.get(Mode::Normal, &["u"]), None);
        assert!(keymap.get(Mode::Normal, &["X"]).is_some());

        fs::remove_file(&path).expect("removes");
        user.reload(&mut keymap, &catalog());
        assert!(keymap.get(Mode::Normal, &["u"]).is_some());
        assert_eq!(keymap.get(Mode::Normal, &["X"]), None);
    }

    #[test]
    fn persist_bind_replaces_the_line_for_the_same_keys() {
        let dir = TempDir::new();
        let path = user_file(&dir);
        let mut keymap = Keymap::new();
        let (user, _) = UserBindings::apply(&mut keymap, &path, &catalog());

        user.persist_bind("normal", "X", &["enter_mode", "normal"])
            .expect("writes");
        user.persist_bind("normal", "Y", &["undo"]).expect("writes");
        user.persist_bind("normal", "X", &["enter_mode", "visual"])
            .expect("writes");

        assert_eq!(
            fs::read_to_string(&path).expect("reads"),
            "normal Y undo\nnormal X enter_mode visual\n"
        );
    }

    #[test]
    fn persist_unbind_of_a_base_binding_writes_an_unbind_line() {
        let dir = TempDir::new();
        let path = user_file(&dir);
        let mut keymap = keymap_of(&[(Mode::Normal, CommandKind::Command, &["u"], "undo")]);
        let (user, _) = UserBindings::apply(&mut keymap, &path, &catalog());

        user.persist_bind("normal", "X", &["undo"]).expect("writes");
        user.persist_unbind("normal", "X").expect("writes");
        assert_eq!(fs::read_to_string(&path).expect("reads"), "");

        user.persist_unbind("normal", "u").expect("writes");
        user.persist_unbind("normal", "u").expect("writes");
        assert_eq!(
            fs::read_to_string(&path).expect("reads"),
            "unbind normal u\n"
        );
    }

    #[test]
    fn lines_for_other_keys_and_comments_are_kept() {
        let dir = TempDir::new();
        let path = user_file(&dir);
        fs::create_dir_all(path.parent().expect("dir")).expect("makes the dir");
        fs::write(&path, "# mine\nnormal Y undo\nnormal <bad\nnormal X undo\n").expect("writes");
        let mut keymap = Keymap::new();
        let (user, _) = UserBindings::apply(&mut keymap, &path, &catalog());

        user.persist_bind("normal", "X", &["sort_subs"])
            .expect("writes");

        assert_eq!(
            fs::read_to_string(&path).expect("reads"),
            "# mine\nnormal Y undo\nnormal <bad\nnormal X sort_subs\n"
        );
    }
}
