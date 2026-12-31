//! Vim's registers: where yanks and deletes put what they took, and
//! where pastes read it from.
//!
//! A [`Register`] is what one holds: text, whether it is whole lines,
//! and, after a grid yank, the subtitles themselves, shared with the
//! document (lines never change in place, so a yank copies no text and
//! reuses the register's storage). [`Registers`] is the file of them, as
//! vim has it:
//!
//! - `"` is the unnamed register, what a command uses when no register
//!   is typed. It is not a store of its own so much as a pointer at the
//!   register written last, so a yank into `a` leaves `"` holding it too.
//!   A delete with no register writes `"` itself;
//! - `a`-`z` are named, and `A`-`Z` append to the lowercase one;
//! - `0` is the last yank with no register named: a delete never writes
//!   it, so it survives the deletes that follow;
//! - `_` is the black hole: writes vanish, reads find nothing;
//! - `+` and `*` are the OS clipboard. The frontend keeps `"` in step
//!   with it (see `clipboard_sync` in the GUI), so they are other names
//!   for `"`.
//!
//! Left out so far: the numbered registers `1`-`9` and `-` (the small
//! delete).

use std::sync::{Arc, OnceLock};

use crate::document::SubtitleLine;

/// What one register holds.
#[derive(Debug, Clone, Default)]
pub struct Register {
    /// The text, while there are no subtitles.
    text: String,
    /// The subtitles' texts a row each, joined the first time they are
    /// asked for: yanking 5000 lines keeps 5000 shared lines, not a copy
    /// of their text as well.
    joined: OnceLock<String>,
    /// The whole subtitles a grid yank took, timing and all; `None` after
    /// a text yank, which is how `sub_paste` tells there is nothing
    /// subtitle-shaped to paste.
    lines: Option<Vec<Arc<SubtitleLine>>>,
    linewise: bool,
}

impl Register {
    pub fn text(&self) -> &str {
        match &self.lines {
            Some(lines) => self.joined.get_or_init(|| {
                let mut joined =
                    String::with_capacity(lines.iter().map(|l| l.text.len() + 1).sum());
                for (at, line) in lines.iter().enumerate() {
                    if at > 0 {
                        joined.push('\n');
                    }
                    joined.push_str(&line.text);
                }
                joined
            }),
            None => &self.text,
        }
    }

    /// Whether it holds whole lines (vim's `yy`, `dd`), which a paste
    /// puts on lines of their own rather than at the cursor.
    pub const fn linewise(&self) -> bool {
        self.linewise
    }

    /// The subtitles yanked whole, if the last yank was of subtitles.
    pub fn lines(&self) -> Option<&[Arc<SubtitleLine>]> {
        self.lines.as_deref()
    }

    /// Whether nothing was ever put in it (or only empty text).
    pub fn is_empty(&self) -> bool {
        self.lines
            .as_ref()
            .map_or_else(|| self.text.is_empty(), Vec::is_empty)
    }

    /// Holds `text` from now on, reusing the old text's storage.
    pub fn set_text(&mut self, text: &str, linewise: bool) {
        self.text.clear();
        self.text.push_str(text);
        self.lines = None;
        self.joined.take();
        self.linewise = linewise;
    }

    /// Holds `lines` from now on, and their texts a row each as the
    /// text (made when asked for). Shares the subtitles; reuses the old
    /// storage.
    pub fn set_lines<'a>(&mut self, lines: impl IntoIterator<Item = &'a Arc<SubtitleLine>>) {
        let kept = self.lines.get_or_insert_with(Vec::new);
        kept.clear();
        kept.extend(lines.into_iter().map(Arc::clone));
        self.joined.take();
        self.linewise = true;
    }

    /// Adds `text` after what is held, as vim's `"Ayw` does. Whole lines
    /// on either side make the result whole lines, the characters of the
    /// other side getting a line of their own; characters on both sides
    /// run together. Subtitles held are given up: text cannot join them.
    pub fn append_text(&mut self, text: &str, linewise: bool) {
        if self.is_empty() {
            self.set_text(text, linewise);
            return;
        }
        if self.lines.is_some() {
            self.text = self.text().to_owned();
            self.lines = None;
            self.joined.take();
        }
        let wholes = self.linewise || linewise;
        if wholes && !self.text.ends_with('\n') {
            self.text.push('\n');
        }
        self.text.push_str(text);
        if wholes && !self.text.ends_with('\n') {
            self.text.push('\n');
        }
        self.linewise = wholes;
    }

    /// Adds subtitles to the ones held, in order. A register holding
    /// only text takes them as lines of text, as
    /// [`append_text`](Self::append_text) has it.
    pub fn append_lines<'a>(&mut self, lines: impl IntoIterator<Item = &'a Arc<SubtitleLine>>) {
        if self.is_empty() {
            self.set_lines(lines);
        } else if let Some(kept) = self.lines.as_mut() {
            kept.extend(lines.into_iter().map(Arc::clone));
            self.joined.take();
        } else {
            let mut joined = String::new();
            for (at, line) in lines.into_iter().enumerate() {
                if at > 0 {
                    joined.push('\n');
                }
                joined.push_str(&line.text);
            }
            self.append_text(&joined, true);
        }
    }
}

/// A register's name, as typed after `"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RegisterName {
    /// `"`: what a command uses when none is typed.
    #[default]
    Unnamed,
    /// `0`: the last yank.
    Yank,
    /// `_`.
    BlackHole,
    /// `a`-`z`, by their index from 0.
    Named(u8),
    /// `A`-`Z`: writes to the lowercase register add to it.
    Append(u8),
}

impl RegisterName {
    /// The register `name` stands for, if there is one.
    pub const fn from_char(name: char) -> Option<Self> {
        Some(match name {
            // the OS clipboard, which the frontend keeps in step with `"`
            '"' | '+' | '*' => Self::Unnamed,
            '0' => Self::Yank,
            '_' => Self::BlackHole,
            'a'..='z' => Self::Named(name as u8 - b'a'),
            'A'..='Z' => Self::Append(name as u8 - b'A'),
            _ => return None,
        })
    }

    /// The register a one-character string names.
    pub fn parse(name: &str) -> Option<Self> {
        let mut chars = name.chars();
        chars
            .next()
            .filter(|_| chars.next().is_none())
            .and_then(Self::from_char)
    }

    /// The character that names it.
    pub const fn as_char(self) -> char {
        match self {
            Self::Unnamed => '"',
            Self::Yank => '0',
            Self::BlackHole => '_',
            Self::Named(at) => (b'a' + at) as char,
            Self::Append(at) => (b'A' + at) as char,
        }
    }
}

/// Why a command writes: a yank also sets `0`, a delete does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteKind {
    Yank,
    Delete,
}

/// Where `"` points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Slot {
    /// Its own storage: what a delete with no register wrote.
    #[default]
    Own,
    Yanked,
    Named(u8),
}

/// All the registers.
#[derive(Debug, Clone, Default)]
pub struct Registers {
    unnamed: Register,
    yanked: Register,
    named: [Register; 26],
    /// The register `"` reads.
    points_at: Slot,
    /// What `_` reads.
    empty: Register,
}

impl Registers {
    /// What register `name` holds. `A`-`Z` read as their lowercase.
    pub fn get(&self, name: RegisterName) -> &Register {
        match name {
            RegisterName::Unnamed => self.slot(self.points_at),
            RegisterName::Yank => &self.yanked,
            RegisterName::BlackHole => &self.empty,
            RegisterName::Named(at) | RegisterName::Append(at) => self.slot(Slot::Named(at)),
        }
    }

    /// `"`, what a command with no register typed reads.
    pub fn unnamed(&self) -> &Register {
        self.get(RegisterName::Unnamed)
    }

    /// Puts `text` in `name`, adding to it for `A`-`Z`; see [`WriteKind`].
    pub fn set_text(&mut self, name: RegisterName, kind: WriteKind, text: &str, linewise: bool) {
        self.write(name, kind, |register, append| {
            if append {
                register.append_text(text, linewise);
            } else {
                register.set_text(text, linewise);
            }
        });
    }

    /// Replaces `"` with `text`, leaving `0` and the named registers be:
    /// what the OS clipboard's text becomes when it changes under us.
    pub fn set_unnamed(&mut self, text: &str, linewise: bool) {
        self.set_text(RegisterName::Unnamed, WriteKind::Delete, text, linewise);
    }

    /// Puts whole subtitles in `name`, adding to it for `A`-`Z`; they
    /// are shared, not copied.
    pub fn set_lines<'a>(
        &mut self,
        name: RegisterName,
        kind: WriteKind,
        lines: impl IntoIterator<Item = &'a Arc<SubtitleLine>>,
    ) {
        self.write(name, kind, |register, append| {
            if append {
                register.append_lines(lines);
            } else {
                register.set_lines(lines);
            }
        });
    }

    /// Every register that holds something, with its name, in vim's
    /// order: `"`, `0`, then `a` to `z`.
    pub fn filled(&self) -> impl Iterator<Item = (char, &Register)> {
        let names = [RegisterName::Unnamed, RegisterName::Yank]
            .into_iter()
            .chain((0..26).map(RegisterName::Named));
        names
            .map(|name| (name.as_char(), self.get(name)))
            .filter(|(_, register)| !register.is_empty())
    }

    fn slot(&self, slot: Slot) -> &Register {
        match slot {
            Slot::Own => &self.unnamed,
            Slot::Yanked => &self.yanked,
            Slot::Named(at) => &self.named[usize::from(at)],
        }
    }

    fn write(
        &mut self,
        name: RegisterName,
        kind: WriteKind,
        put: impl FnOnce(&mut Register, bool),
    ) {
        let (slot, append) = match (name, kind) {
            (RegisterName::BlackHole, _) => return,
            (RegisterName::Unnamed, WriteKind::Delete) => (Slot::Own, false),
            (RegisterName::Unnamed | RegisterName::Yank, _) => (Slot::Yanked, false),
            (RegisterName::Named(at), _) => (Slot::Named(at), false),
            (RegisterName::Append(at), _) => (Slot::Named(at), true),
        };
        let register = match slot {
            Slot::Own => &mut self.unnamed,
            Slot::Yanked => &mut self.yanked,
            Slot::Named(at) => &mut self.named[usize::from(at)],
        };
        put(register, append);
        self.points_at = slot;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use RegisterName::{Append, BlackHole, Named, Unnamed, Yank};

    fn lines(texts: &[&str]) -> Vec<Arc<SubtitleLine>> {
        texts
            .iter()
            .map(|text| Arc::new(SubtitleLine::with_text(text)))
            .collect()
    }

    /// `(text, linewise)` of what `name` holds.
    fn read(registers: &Registers, name: RegisterName) -> (&str, bool) {
        let register = registers.get(name);
        (register.text(), register.linewise())
    }

    #[test]
    fn set_text_replaces_the_text_and_the_linewise_mark() {
        let mut register = Register::default();
        register.set_text("a\n", true);
        assert_eq!((register.text(), register.linewise()), ("a\n", true));
        register.set_text("b", false);
        assert_eq!((register.text(), register.linewise()), ("b", false));
    }

    #[test]
    fn set_lines_keeps_whole_subtitles_until_a_text_yank() {
        let mut register = Register::default();
        let lines = lines(&["a", "b"]);
        register.set_lines(&lines);
        assert_eq!((register.text(), register.linewise()), ("a\nb", true));
        assert_eq!(register.lines(), Some(&lines[..]));
        register.set_text("c", false);
        assert_eq!(register.lines(), None);
    }

    #[test]
    fn names_round_trip_and_the_unsupported_ones_are_refused() {
        for name in ['"', '0', '_', 'a', 'z', 'A', 'Z'] {
            assert_eq!(RegisterName::from_char(name).unwrap().as_char(), name);
        }
        for name in ['1', '9', '-', ' ', 'é'] {
            assert_eq!(RegisterName::from_char(name), None, "{name}");
        }
        for name in ['+', '*'] {
            assert_eq!(RegisterName::from_char(name), Some(Unnamed), "{name}");
        }
        assert_eq!(RegisterName::parse("b"), Some(Named(1)));
        assert_eq!(RegisterName::parse("B"), Some(Append(1)));
        assert_eq!(RegisterName::parse(""), None);
        assert_eq!(RegisterName::parse("ab"), None);
    }

    #[test]
    fn a_yank_with_no_register_sets_unnamed_and_zero_a_delete_only_unnamed() {
        let mut registers = Registers::default();
        registers.set_text(Unnamed, WriteKind::Yank, "y", false);
        assert_eq!(read(&registers, Unnamed), ("y", false));
        assert_eq!(read(&registers, Yank), ("y", false));
        registers.set_text(Unnamed, WriteKind::Delete, "d\n", true);
        assert_eq!(read(&registers, Unnamed), ("d\n", true));
        assert_eq!(read(&registers, Yank), ("y", false));
    }

    #[test]
    fn a_named_write_also_sets_unnamed_but_not_zero() {
        let mut registers = Registers::default();
        registers.set_text(Unnamed, WriteKind::Yank, "zero", false);
        for kind in [WriteKind::Yank, WriteKind::Delete] {
            registers.set_text(Named(0), kind, "named", false);
            assert_eq!(read(&registers, Unnamed), ("named", false));
            assert_eq!(read(&registers, Named(0)), ("named", false));
            assert_eq!(read(&registers, Yank), ("zero", false));
        }
        // and the next delete with no register takes `"` back
        registers.set_text(Unnamed, WriteKind::Delete, "d", false);
        assert_eq!(read(&registers, Unnamed), ("d", false));
        assert_eq!(read(&registers, Named(0)), ("named", false));
    }

    #[test]
    fn the_black_hole_drops_writes_and_reads_empty() {
        let mut registers = Registers::default();
        registers.set_text(Unnamed, WriteKind::Yank, "kept", false);
        registers.set_text(BlackHole, WriteKind::Yank, "gone", false);
        registers.set_lines(BlackHole, WriteKind::Delete, &lines(&["gone"]));
        assert_eq!(read(&registers, Unnamed), ("kept", false));
        assert!(registers.get(BlackHole).is_empty());
        assert!(registers.get(BlackHole).lines().is_none());
    }

    #[test]
    fn appending_text_is_linewise_aware() {
        // (held first, appended, what the register holds after)
        let cases = [
            // characters run together
            (("ab", false), ("cd", false), ("abcd", false)),
            // whole lines either side: the characters get a line
            (("ab\n", true), ("cd\n", true), ("ab\ncd\n", true)),
            (("ab", false), ("cd\n", true), ("ab\ncd\n", true)),
            (("ab\n", true), ("cd", false), ("ab\ncd\n", true)),
            // an empty register just takes it
            (("", false), ("cd\n", true), ("cd\n", true)),
        ];
        for (held, added, want) in cases {
            let mut registers = Registers::default();
            registers.set_text(Named(0), WriteKind::Yank, held.0, held.1);
            registers.set_text(Append(0), WriteKind::Yank, added.0, added.1);
            assert_eq!(read(&registers, Named(0)), want, "{held:?} + {added:?}");
            assert_eq!(read(&registers, Unnamed), want, "{held:?} + {added:?}");
        }
    }

    #[test]
    fn appending_subtitles_extends_the_list_and_text_gives_them_up() {
        let mut registers = Registers::default();
        let (first, second) = (lines(&["a", "b"]), lines(&["c"]));
        registers.set_lines(Named(0), WriteKind::Yank, &first);
        registers.set_lines(Append(0), WriteKind::Yank, &second);
        let held = registers.get(Named(0));
        assert_eq!(held.text(), "a\nb\nc");
        let kept: Vec<&str> = held.lines().unwrap().iter().map(|l| &*l.text).collect();
        assert_eq!(kept, ["a", "b", "c"]);
        assert!(Arc::ptr_eq(&held.lines().unwrap()[2], &second[0]));
        // characters cannot join subtitles
        registers.set_text(Append(0), WriteKind::Yank, "d", false);
        assert_eq!(read(&registers, Named(0)), ("a\nb\nc\nd\n", true));
        assert!(registers.get(Named(0)).lines().is_none());
        // and subtitles join text as lines of it
        registers.set_lines(Append(0), WriteKind::Yank, &second);
        assert_eq!(read(&registers, Named(0)), ("a\nb\nc\nd\nc\n", true));
    }

    #[test]
    fn a_yank_shares_the_subtitles_and_keeps_the_storage() {
        let mut registers = Registers::default();
        let held = lines(&["a", "b"]);
        registers.set_lines(Unnamed, WriteKind::Yank, &held);
        let register = registers.get(Yank);
        assert!(Arc::ptr_eq(&register.lines().unwrap()[0], &held[0]));
        assert_eq!(Arc::strong_count(&held[1]), 2);
        // a yank with no register is the one copy: `"` and `0` are the
        // same register
        assert!(std::ptr::eq(registers.get(Unnamed), registers.get(Yank)));
        // the list is reused; the joined text is made again when asked for
        let list = register.lines().unwrap().as_ptr();
        registers.set_lines(Unnamed, WriteKind::Yank, &held[..1]);
        let register = registers.get(Yank);
        assert_eq!(register.lines().unwrap().len(), 1);
        assert_eq!(register.text(), "a");
        assert_eq!(register.lines().unwrap().as_ptr(), list);
        assert_eq!(Arc::strong_count(&held[1]), 1);
    }

    #[test]
    fn filled_lists_what_is_held_in_vims_order() {
        let mut registers = Registers::default();
        assert_eq!(registers.filled().count(), 0);
        registers.set_text(Named(1), WriteKind::Yank, "b", false);
        registers.set_text(Unnamed, WriteKind::Yank, "y", false);
        registers.set_text(Named(0), WriteKind::Delete, "a", false);
        let names: Vec<char> = registers.filled().map(|(name, _)| name).collect();
        assert_eq!(names, ['"', '0', 'a', 'b']);
    }
}
