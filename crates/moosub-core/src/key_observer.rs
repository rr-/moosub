//! What the keys did, one finished chord at a time, for a plugin that
//! keeps a log of them: which bindings get used, and how long a document
//! was worked on.
//!
//! The key loop gathers a chord's keys until nothing is left pending (a
//! count, a register, an operator waiting for its motion, a find waiting
//! for its character), then hands the [`KeyPress`] to the one
//! [`KeyObserver`] the frontend set. Text typed into a field, the command
//! line or a list's filter is only counted, never passed on.

use std::fmt::Debug;
use std::path::PathBuf;

use crate::keymap::{Binding, Mode, spell_key};

/// A binding a chord ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsedBinding {
    /// The mode it is bound in, by its `bindings.txt` name (`any` for
    /// one bound in every mode).
    pub mode: &'static str,
    /// Its keys, joined and spelled as a bindings file does (`gK`,
    /// `<c-d>`, `<space>`), so they hold no blanks.
    pub keys: String,
    /// Its command line, the steps of a sequence joined by ` ; `.
    pub command: String,
}

impl UsedBinding {
    pub fn of(binding: &Binding) -> Self {
        Self {
            mode: binding.mode().name(),
            keys: binding.keys().iter().map(|key| spell_key(key)).collect(),
            command: command_line(binding),
        }
    }
}

/// `binding`'s command line: its steps joined by ` ; `.
fn command_line(binding: &Binding) -> String {
    fn words(target: &str, args: &[String]) -> String {
        let mut line = target.to_owned();
        for arg in args {
            line.push(' ');
            line.push_str(arg);
        }
        line
    }
    match binding {
        Binding::Command { target, args, .. } => words(target, args),
        Binding::Sequence { steps, .. } => steps
            .iter()
            .map(|step| words(&step.target, &step.args))
            .collect::<Vec<_>>()
            .join(" ; "),
    }
}

/// One finished chord.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPress {
    /// The editor's mode when the chord started, by its `bindings.txt`
    /// name.
    pub mode: &'static str,
    /// The chord's keys, joined and spelled as a bindings file does
    /// (`3dd`, `"ayy`, `<space>`); a key that typed a character into text
    /// is left out.
    pub keys: String,
    /// The bindings it ran, in order: an operator and then its motion.
    /// Empty for a key bound to nothing, or for typing.
    pub bindings: Vec<UsedBinding>,
    /// How many characters it typed into a field, the command line or a
    /// list's filter.
    pub typed: usize,
    /// The file of the document that was active, made absolute, if it
    /// has one.
    pub document: Option<PathBuf>,
}

/// Told about every finished chord.
pub trait KeyObserver: Debug {
    fn pressed(&self, press: &KeyPress);
}

/// The chord being typed.
#[derive(Debug, Clone, Default)]
pub struct Chord {
    mode: Option<Mode>,
    keys: String,
    bindings: Vec<UsedBinding>,
    typed: usize,
}

impl Chord {
    /// Adds `key`, typed in `mode`, which ran a binding if `bound`; the
    /// chord's mode is that of its first key. A character that ran no
    /// binding in text insert mode, the command line or a list typed
    /// text, and is only counted.
    pub fn push_key(&mut self, mode: Mode, key: &str, bound: bool) {
        self.mode.get_or_insert(mode);
        let text = matches!(mode, Mode::TextInsert | Mode::CommandLine | Mode::Overlay);
        let mut chars = key.chars();
        if text && !bound && chars.next().is_some() && chars.next().is_none() {
            self.typed += 1;
        } else {
            self.keys.push_str(spell_key(key));
        }
    }

    /// Records that the chord ran `binding`.
    pub fn ran(&mut self, binding: &Binding) {
        self.bindings.push(UsedBinding::of(binding));
    }

    /// How many bindings the chord has run so far.
    pub fn ran_count(&self) -> usize {
        self.bindings.len()
    }

    /// The finished chord, starting a new one; `None` when it has no
    /// keys.
    pub fn finish(&mut self, document: Option<PathBuf>) -> Option<KeyPress> {
        let chord = std::mem::take(self);
        Some(KeyPress {
            mode: chord.mode?.name(),
            keys: chord.keys,
            bindings: chord.bindings,
            typed: chord.typed,
            document,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::{CommandKind, Step};

    #[test]
    fn a_chord_keeps_its_first_mode_and_all_its_keys() {
        let mut chord = Chord::default();
        chord.push_key(Mode::Timing, "3", false);
        let binding = Binding::command(Mode::Timing, CommandKind::Operator, &["d"], "sub_delete");
        chord.ran(&binding);
        chord.push_key(Mode::Timing, "d", true);
        chord.push_key(Mode::OpPending, "d", false);
        let press = chord.finish(None).unwrap();
        assert_eq!(press.mode, "timing");
        assert_eq!(press.keys, "3dd");
        assert_eq!(press.typed, 0);
        assert_eq!(
            press.bindings,
            [UsedBinding {
                mode: "timing",
                keys: "d".into(),
                command: "sub_delete".into()
            }]
        );
    }

    #[test]
    fn typed_text_is_counted_but_not_kept() {
        let mut chord = Chord::default();
        chord.push_key(Mode::TextInsert, "x", false);
        let press = chord.finish(None).unwrap();
        assert_eq!((press.keys.as_str(), press.typed), ("", 1));
        chord.push_key(Mode::TextInsert, "<bs>", false);
        let press = chord.finish(None).unwrap();
        assert_eq!((press.keys.as_str(), press.typed), ("<bs>", 0));
    }

    #[test]
    fn a_character_that_runs_a_binding_is_a_key() {
        let mut chord = Chord::default();
        chord.ran(&Binding::command(
            Mode::Overlay,
            CommandKind::Command,
            &["q"],
            "close",
        ));
        chord.push_key(Mode::Overlay, "q", true);
        let press = chord.finish(None).unwrap();
        assert_eq!((press.keys.as_str(), press.typed), ("q", 0));
    }

    #[test]
    fn a_space_is_spelled_out() {
        let mut chord = Chord::default();
        chord.push_key(Mode::TextNormal, " ", true);
        assert_eq!(chord.finish(None).unwrap().keys, "<space>");
    }

    #[test]
    fn an_empty_chord_is_nothing() {
        assert_eq!(Chord::default().finish(None), None);
    }

    #[test]
    fn a_sequence_shows_its_steps() {
        let binding = Binding::Sequence {
            mode: Mode::Any,
            keys: vec!["<c-s>".into()],
            steps: vec![
                Step {
                    target: "w".into(),
                    args: vec![],
                },
                Step {
                    target: "flash".into(),
                    args: vec!["saved".into()],
                },
            ],
        };
        assert_eq!(UsedBinding::of(&binding).command, "w ; flash saved");
    }
}
