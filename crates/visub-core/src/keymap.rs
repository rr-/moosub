//! Port of bubblesub2/keymap.py: key bindings per input mode, and the
//! `bindings.txt` files (the bundled one, compiled in from bubblesub2's,
//! and the user's overlay) they come from.
//!
//! Python keeps a dict of `(mode, keys)` plus a set of every proper prefix
//! and looks keys up by building a tuple. Here each mode holds a trie
//! keyed by key token, so a lookup of a `&[&str]` allocates nothing and
//! "is this a prefix" is "does the node have children"; `remove` prunes
//! the nodes nothing needs any more instead of rebuilding the prefix set.
//!
//! Differences from Python:
//! - modes are a [`Mode`] enum; a bindings file naming another mode is
//!   refused (bubblesub2 would take any word and never match it);
//! - the command registry isn't ported yet, so what Python reads from it
//!   (does a target exist, do its arguments parse, is it a motion) is a
//!   [`CommandCatalog`] the caller supplies; one catalog serves both
//!   `check_target` and the kind resolver;
//! - the overlay reports skipped lines as returned warnings, and a bad
//!   `unbind` key spec is such a warning too (Python raises);
//! - [`UserBindings`] writes atomically.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::config::write_atomic;
use crate::pytext::splitlines;

/// The bindings bubblesub2 ships, `bubblesub2/bindings.txt`.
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

    /// Visual modes inherit motions from their normal-mode counterpart, so
    /// `bindings.txt` only lists true overrides for the visual mode.
    pub fn parent(self) -> Option<Mode> {
        match self {
            Mode::Visual => Some(Mode::Normal),
            Mode::TextVisual => Some(Mode::TextNormal),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BindingKind {
    Command,
    Motion,
    Operator,
    Sequence,
}

/// A key bound in a mode to a command with arguments, or to a sequence of
/// them (`steps`, with an empty `target`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub mode: Mode,
    pub kind: BindingKind,
    pub keys: Vec<String>,
    pub target: String,
    pub args: Vec<String>,
    pub steps: Vec<(String, Vec<String>)>,
}

impl Binding {
    pub fn command(mode: Mode, kind: BindingKind, keys: &[&str], target: &str) -> Self {
        Self {
            mode,
            kind,
            keys: keys.iter().map(|key| (*key).to_owned()).collect(),
            target: target.to_owned(),
            args: Vec::new(),
            steps: Vec::new(),
        }
    }
}

/// What the keymap needs to know of the command registry.
pub trait CommandCatalog {
    /// The kind of command `target` names; `None` if there is none.
    fn kind(&self, target: &str) -> Option<BindingKind>;
    /// Why `target` refuses `args`, if it does.
    fn check_args(&self, target: &str, args: &[String]) -> Result<(), String>;
}

#[derive(Debug, Default)]
struct Node {
    binding: Option<Binding>,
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

    fn remove(&mut self, keys: &[String]) -> Option<Binding> {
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

    fn collect(&self, out: &mut Vec<Binding>) {
        out.extend(self.binding.iter().cloned());
        for child in self.children.values() {
            child.collect(out);
        }
    }
}

/// The key bindings of every mode.
#[derive(Debug, Default)]
pub struct Keymap {
    modes: [Node; Mode::ALL.len()],
}

impl Keymap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Binds `binding.keys` in `binding.mode`, replacing what was there.
    pub fn add(&mut self, binding: Binding) {
        let mut node = &mut self.modes[binding.mode.index()];
        for key in &binding.keys {
            node = node.children.entry(key.as_str().into()).or_default();
        }
        node.binding = Some(binding);
    }

    /// Unbinds `keys` in `mode`; false if there was no such binding.
    pub fn remove(&mut self, mode: Mode, keys: &[String]) -> bool {
        self.modes[mode.index()].remove(keys).is_some()
    }

    /// Makes `bindings` the keymap's only ones.
    pub fn replace_all(&mut self, bindings: &[Binding]) {
        self.modes = Default::default();
        for binding in bindings {
            self.add(binding.clone());
        }
    }

    /// Every binding, in no particular order.
    pub fn bindings(&self) -> Vec<Binding> {
        let mut all = Vec::new();
        for node in &self.modes {
            node.collect(&mut all);
        }
        all
    }

    fn exact<K: AsRef<str>>(&self, mode: Mode, keys: &[K]) -> Option<&Binding> {
        self.modes[mode.index()].find(keys)?.binding.as_ref()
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
                && matches!(binding.kind, BindingKind::Motion | BindingKind::Operator)
            {
                return Some(binding);
            }
            at = parent.parent();
        }
        None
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

/// Refuses a binding that would fail on every keypress: a target no
/// command is registered under, or arguments its parser rejects.
pub fn check_target(
    catalog: &dyn CommandCatalog,
    target: &str,
    args: &[String],
) -> Result<(), KeymapError> {
    if catalog.kind(target).is_none() {
        return Err(KeymapError(format!("Unknown command: {target}")));
    }
    catalog.check_args(target, args).map_err(KeymapError)
}

fn parse_sequence_steps(tokens: &[&str]) -> Vec<(String, Vec<String>)> {
    tokens
        .split(|token| *token == "|")
        .filter(|step| !step.is_empty())
        .map(|step| {
            (
                step[0].to_owned(),
                step[1..].iter().map(|arg| (*arg).to_owned()).collect(),
            )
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
        for (target, args) in &steps {
            check_target(catalog, target, args)?;
        }
        return Ok(Binding {
            mode,
            kind: BindingKind::Sequence,
            keys: tokenize_keys(key_spec)?,
            target: String::new(),
            args: Vec::new(),
            steps,
        });
    }
    let target = rest[0];
    let args: Vec<String> = rest[1..].iter().map(|arg| (*arg).to_owned()).collect();
    check_target(catalog, target, &args)?;
    let kind = catalog.kind(target).unwrap_or(BindingKind::Command);
    Ok(Binding {
        mode,
        kind,
        keys: tokenize_keys(key_spec)?,
        target: target.to_owned(),
        args,
        steps: Vec::new(),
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
    for (at, raw_line) in splitlines(text).enumerate() {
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
    for (at, raw_line) in splitlines(text).enumerate() {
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
#[derive(Debug)]
pub struct UserBindings {
    pub path: PathBuf,
    pub base: Vec<Binding>,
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
            base: keymap.bindings(),
        };
        let warnings = user.apply_file(keymap, catalog);
        (user, warnings)
    }

    /// Starts over from the base and applies the file as it is now.
    pub fn reload(&self, keymap: &mut Keymap, catalog: &dyn CommandCatalog) -> Vec<String> {
        keymap.replace_all(&self.base);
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
            .any(|binding| binding.mode.name() == mode && binding.keys == keys);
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
        Ok(splitlines(&text)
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
    use crate::test_support::TempDir;

    /// Knows the commands the Python tests use.
    struct Catalog;

    impl CommandCatalog for Catalog {
        fn kind(&self, target: &str) -> Option<BindingKind> {
            match target {
                "relative" | "char" | "word_end" => Some(BindingKind::Motion),
                "undo"
                | "sort_subs"
                | "top"
                | "enter_insert"
                | "swap_selection_ends"
                | "sub_seek_to_other_boundary"
                | "x" => Some(BindingKind::Command),
                _ => None,
            }
        }

        fn check_args(&self, target: &str, args: &[String]) -> Result<(), String> {
            let allowed = match target {
                "sort_subs" => ["start", "end"].as_slice(),
                _ => return Ok(()),
            };
            match args {
                [] => Ok(()),
                [arg] if allowed.contains(&arg.as_str()) => Ok(()),
                _ => Err(format!("invalid arguments for {target}: {args:?}")),
            }
        }
    }

    fn keys(spec: &[&str]) -> Vec<String> {
        spec.iter().map(|key| (*key).to_owned()).collect()
    }

    fn keymap_of(entries: &[(Mode, BindingKind, &[&str], &str)]) -> Keymap {
        let mut keymap = Keymap::new();
        for (mode, kind, keys, target) in entries {
            keymap.add(Binding::command(*mode, *kind, keys, target));
        }
        keymap
    }

    fn target(binding: Option<&Binding>) -> Option<&str> {
        binding.map(|binding| binding.target.as_str())
    }

    #[test]
    fn visual_mode_falls_back_to_normal_for_a_missing_motion() {
        let keymap = keymap_of(&[(Mode::Normal, BindingKind::Motion, &["j"], "relative")]);
        assert_eq!(target(keymap.get(Mode::Visual, &["j"])), Some("relative"));
    }

    #[test]
    fn visual_mode_override_wins_over_the_inherited_normal_binding() {
        let keymap = keymap_of(&[
            (
                Mode::Normal,
                BindingKind::Command,
                &["o"],
                "sub_seek_to_other_boundary",
            ),
            (
                Mode::Visual,
                BindingKind::Command,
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
        let keymap = keymap_of(&[(Mode::Any, BindingKind::Command, &["<esc>"], "undo")]);
        for mode in Mode::ALL {
            assert_eq!(target(keymap.get(mode, &["<esc>"])), Some("undo"), "{mode}");
        }
        assert_eq!(keymap.get_exact(Mode::Normal, &["<esc>"]), None);
    }

    #[test]
    fn text_visual_get_exact_inherits_a_motion_from_text_normal() {
        let keymap = keymap_of(&[(Mode::TextNormal, BindingKind::Motion, &["h"], "char")]);
        assert_eq!(
            target(keymap.get_exact(Mode::TextVisual, &["h"])),
            Some("char")
        );
    }

    #[test]
    fn text_visual_get_exact_does_not_inherit_a_command() {
        let keymap = keymap_of(&[(
            Mode::TextNormal,
            BindingKind::Command,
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
            BindingKind::Motion,
            &["g", "e"],
            "word_end",
        )]);
        assert!(keymap.is_prefix(Mode::TextVisual, &["g"]));
        assert!(!keymap.is_prefix(Mode::TextVisual, &["g", "e"]));
        assert!(!keymap.is_prefix(Mode::Normal, &["g"]));
        assert!(!keymap.is_prefix::<&str>(Mode::TextNormal, &[]));
    }

    #[test]
    fn remove_deletes_the_binding() {
        let mut keymap = keymap_of(&[(Mode::Normal, BindingKind::Command, &["x"], "undo")]);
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
        let mut keymap = keymap_of(&[(Mode::Normal, BindingKind::Command, &["g", "g"], "top")]);
        keymap.remove(Mode::Normal, &keys(&["g", "g"]));
        assert!(!keymap.is_prefix(Mode::Normal, &["g"]));
    }

    #[test]
    fn remove_keeps_a_prefix_another_binding_shares() {
        let mut keymap = keymap_of(&[
            (Mode::Normal, BindingKind::Command, &["g", "g"], "top"),
            (Mode::Normal, BindingKind::Command, &["g", "e"], "word_end"),
        ]);
        keymap.remove(Mode::Normal, &keys(&["g", "g"]));
        assert!(keymap.is_prefix(Mode::Normal, &["g"]));
    }

    #[test]
    fn a_binding_that_is_also_a_prefix_survives_removing_the_longer_one() {
        let mut keymap = keymap_of(&[
            (Mode::Normal, BindingKind::Command, &["g"], "top"),
            (Mode::Normal, BindingKind::Command, &["g", "g"], "top"),
        ]);
        keymap.remove(Mode::Normal, &keys(&["g", "g"]));
        assert_eq!(target(keymap.get(Mode::Normal, &["g"])), Some("top"));
        assert!(!keymap.is_prefix(Mode::Normal, &["g"]));
    }

    #[test]
    fn replace_all_makes_the_given_bindings_the_only_ones() {
        let mut keymap = keymap_of(&[(Mode::Normal, BindingKind::Command, &["g", "g"], "top")]);
        let other = [Binding::command(
            Mode::Timing,
            BindingKind::Command,
            &["u"],
            "undo",
        )];
        keymap.replace_all(&other);
        assert_eq!(keymap.bindings(), other);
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
        let binding = parse_binding_fields(&Catalog, "normal", "gg", &["sort_subs", "start"])
            .expect("parses");
        assert_eq!(binding.mode, Mode::Normal);
        assert_eq!(binding.keys, ["g", "g"]);
        assert_eq!(binding.target, "sort_subs");
        assert_eq!(binding.args, ["start"]);
        assert_eq!(binding.kind, BindingKind::Command);
    }

    #[test]
    fn parse_binding_fields_takes_the_kind_from_the_catalog() {
        let binding = parse_binding_fields(&Catalog, "normal", "j", &["relative"]).expect("parses");
        assert_eq!(binding.kind, BindingKind::Motion);
    }

    #[test]
    fn parse_binding_fields_builds_a_sequence() {
        let binding = parse_binding_fields(
            &Catalog,
            "normal",
            "x",
            &["undo", "|", "sort_subs", "end", "|", "|"],
        )
        .expect("parses");
        assert_eq!(binding.kind, BindingKind::Sequence);
        assert_eq!(binding.target, "");
        assert_eq!(
            binding.steps,
            [
                ("undo".to_owned(), vec![]),
                ("sort_subs".to_owned(), keys(&["end"]))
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
            let error = parse_binding_fields(&Catalog, mode, "x", rest).expect_err("refused");
            assert_eq!(error.to_string(), message);
        }
    }

    fn overlaid(keymap: &mut Keymap, text: &str) -> Vec<String> {
        load_keymap_overlay(keymap, text, "bindings.txt", &Catalog)
    }

    #[test]
    fn an_overlay_adds_a_new_binding() {
        let mut keymap = Keymap::new();
        let warnings = overlaid(&mut keymap, "normal X sort_subs start\n");
        let binding = keymap.get(Mode::Normal, &["X"]).expect("bound");
        assert_eq!(
            (binding.target.as_str(), binding.args.as_slice()),
            ("sort_subs", ["start".to_owned()].as_slice())
        );
        assert!(warnings.is_empty());
    }

    #[test]
    fn an_overlay_unbinds_a_default() {
        let mut keymap = keymap_of(&[(Mode::Normal, BindingKind::Command, &["u"], "undo")]);
        let warnings = overlaid(&mut keymap, "unbind normal u\nunbind normal q\n");
        assert_eq!(keymap.get(Mode::Normal, &["u"]), None);
        assert!(warnings.is_empty());
    }

    #[test]
    fn an_overlay_comments_and_blank_lines_are_ignored() {
        let mut keymap = Keymap::new();
        let warnings = overlaid(&mut keymap, "# a comment\n\nnormal X sort_subs start\n");
        assert!(keymap.get(Mode::Normal, &["X"]).is_some());
        assert!(warnings.is_empty());
    }

    #[test]
    fn an_overlay_skips_bad_lines_and_reads_on() {
        for (line, message) in [
            ("normal X", "missing target"),
            ("normal", "incomplete line"),
            ("normal X nope", "Unknown command: nope"),
            ("normal X sort_subs sideways", "invalid arguments"),
            ("normal X undo | nope", "Unknown command: nope"),
            ("sideways X undo", "Unknown mode: sideways"),
            ("normal <X undo", "Unterminated key token"),
        ] {
            let mut keymap = keymap_of(&[(Mode::Normal, BindingKind::Command, &["u"], "undo")]);
            let warnings = overlaid(&mut keymap, &format!("{line}\nnormal Y sort_subs start\n"));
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
        let mut keymap = keymap_of(&[(Mode::Normal, BindingKind::Command, &["u"], "undo")]);
        let warnings = overlaid(&mut keymap, "unbind normal u extra\nunbind sideways u\n");
        assert!(keymap.get(Mode::Normal, &["u"]).is_some());
        assert_eq!(warnings.len(), 2);
    }

    #[test]
    fn load_keymap_names_the_line_it_refuses() {
        let error =
            load_keymap("normal j relative\nnormal x\n", "b.txt", &Catalog).expect_err("refused");
        assert!(error.0.starts_with("b.txt:2: "), "{error}");
        let error = load_keymap("normal x nope\n", "b.txt", &Catalog).expect_err("refused");
        assert_eq!(error.0, "b.txt:1: Unknown command: nope: \"normal x nope\"");
        let keymap = load_keymap("# c\nnormal j relative\n", "b.txt", &Catalog).expect("loads");
        assert!(keymap.get(Mode::Normal, &["j"]).is_some());
    }

    /// Accepts any command, as a keymap test of the bundled file needs.
    struct Anything;

    impl CommandCatalog for Anything {
        fn kind(&self, _target: &str) -> Option<BindingKind> {
            Some(BindingKind::Command)
        }

        fn check_args(&self, _target: &str, _args: &[String]) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn the_bundled_bindings_load() {
        let keymap = load_keymap(BUNDLED_BINDINGS, "bindings.txt", &Anything).expect("loads");
        let lines = BUNDLED_BINDINGS
            .lines()
            .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
            .count();
        assert!(keymap.bindings().len() > 400);
        assert!(keymap.bindings().len() <= lines);
        assert!(keymap.get(Mode::Normal, &["j"]).is_some());
        let sequence = keymap.get(Mode::TextInsert, &["<c-j>"]).expect("bound");
        assert_eq!(sequence.kind, BindingKind::Sequence);
        assert_eq!(sequence.steps.len(), 3);
    }

    fn user_file(dir: &TempDir) -> PathBuf {
        dir.path().join("config").join("bindings.txt")
    }

    #[test]
    fn user_bindings_apply_and_reload_over_the_base() {
        let dir = TempDir::new();
        let path = user_file(&dir);
        let mut keymap = keymap_of(&[(Mode::Normal, BindingKind::Command, &["u"], "undo")]);
        let (user, warnings) = UserBindings::apply(&mut keymap, &path, &Catalog);
        assert!(warnings.is_empty());
        assert!(keymap.get(Mode::Normal, &["u"]).is_some());

        fs::create_dir_all(path.parent().expect("dir")).expect("makes the dir");
        fs::write(&path, "unbind normal u\nnormal X sort_subs start\n").expect("writes");
        assert!(user.reload(&mut keymap, &Catalog).is_empty());
        assert_eq!(keymap.get(Mode::Normal, &["u"]), None);
        assert!(keymap.get(Mode::Normal, &["X"]).is_some());

        fs::remove_file(&path).expect("removes");
        user.reload(&mut keymap, &Catalog);
        assert!(keymap.get(Mode::Normal, &["u"]).is_some());
        assert_eq!(keymap.get(Mode::Normal, &["X"]), None);
    }

    #[test]
    fn persist_bind_replaces_the_line_for_the_same_keys() {
        let dir = TempDir::new();
        let path = user_file(&dir);
        let mut keymap = Keymap::new();
        let (user, _) = UserBindings::apply(&mut keymap, &path, &Catalog);

        user.persist_bind("normal", "X", &["sort_subs", "start"])
            .expect("writes");
        user.persist_bind("normal", "Y", &["undo"]).expect("writes");
        user.persist_bind("normal", "X", &["sort_subs", "end"])
            .expect("writes");

        assert_eq!(
            fs::read_to_string(&path).expect("reads"),
            "normal Y undo\nnormal X sort_subs end\n"
        );
    }

    #[test]
    fn persist_unbind_of_a_base_binding_writes_an_unbind_line() {
        let dir = TempDir::new();
        let path = user_file(&dir);
        let mut keymap = keymap_of(&[(Mode::Normal, BindingKind::Command, &["u"], "undo")]);
        let (user, _) = UserBindings::apply(&mut keymap, &path, &Catalog);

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
        let (user, _) = UserBindings::apply(&mut keymap, &path, &Catalog);

        user.persist_bind("normal", "X", &["sort_subs"])
            .expect("writes");

        assert_eq!(
            fs::read_to_string(&path).expect("reads"),
            "# mine\nnormal Y undo\nnormal <bad\nnormal X sort_subs\n"
        );
    }
}
