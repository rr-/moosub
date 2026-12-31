//! Marks (vim's `m`, `'` and `` ` ``): spots in the document by name.
//!
//! A mark is a line's [`LineId`], which edits, undo and the lines moving
//! around keep, so it follows the line rather than its row, and a column
//! of normal mode's field there, in characters. Ids are unique in the
//! process, so a mark finds its line only in the document that holds it;
//! setting the same name in another tab moves it there (vim's uppercase
//! marks, for every name). A deleted line takes its marks with it until
//! undo brings it back.
//!
//! The letters are set with `mark`; the others are set as vim sets them:
//! - `'` (and `` ` ``, the same mark): where the last jump left
//! - `.`: where the last change was
//! - `[` and `]`: the first and last character an operator changed or
//!   yanked
//! - `<` and `>`: the last visual selection's start and end
//! - `^`: where insert mode was last left
//!
//! `mark` can set `'`, `[`, `]`, `<` and `>` too, as vim's `m'` and `m[`.

use std::collections::HashMap;

use crate::document::{LineId, SubsNamespace};
use crate::editor::Editor;
use crate::field_edit::FieldEdit;
use crate::session::Core;
use crate::state::VimMode;

/// Where the last jump left (`''`, ``` `` ```).
pub const PREVIOUS: char = '\'';
/// The last change (`` `. ``).
pub const CHANGE: char = '.';
/// The first character the last operator changed or yanked (`` `[ ``).
pub const CHANGED_START: char = '[';
/// The last character the last operator changed or yanked (`` `] ``).
pub const CHANGED_END: char = ']';
/// The last visual selection's start (`` `< ``).
pub const VISUAL_START: char = '<';
/// The last visual selection's end (`` `> ``).
pub const VISUAL_END: char = '>';
/// Where insert mode was last left (`` `^ ``).
pub const INSERT: char = '^';

/// A spot a mark names: a line, and a column there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkPos {
    pub line: LineId,
    /// In characters of normal mode's field, the text by default.
    pub column: usize,
}

/// How many changes the change list keeps (vim keeps 100).
const CHANGES_KEPT: usize = 100;

/// The change list (vim's `g;` and `g,`): where the changes were, oldest
/// first. A change on the line of the newest one takes its place, so a
/// line typed in is one stop.
#[derive(Debug, Default)]
pub struct ChangeList {
    entries: Vec<MarkPos>,
    /// Where `step` stands: `entries.len()` until it walks the list.
    index: usize,
}

impl ChangeList {
    /// Where the changes were, oldest first.
    pub fn entries(&self) -> &[MarkPos] {
        &self.entries
    }

    /// A change was made at `at`; the walk starts again from the newest.
    pub fn push(&mut self, at: MarkPos) {
        if self.entries.last().is_some_and(|last| last.line == at.line) {
            self.entries.pop();
        }
        self.entries.push(at);
        if self.entries.len() > CHANGES_KEPT {
            self.entries.remove(0);
        }
        self.index = self.entries.len();
    }

    /// The change `count` older (newer without `older`) than the one
    /// last gone to that is still in `subs`, as its row and column; as far
    /// as the list goes when `count` runs past its end, as vim's, and
    /// `None` when there is none at all that way.
    pub fn step(
        &mut self,
        subs: &SubsNamespace,
        older: bool,
        count: usize,
    ) -> Option<(usize, usize)> {
        let mut found = None;
        let mut index = self.index;
        let mut left = count.max(1);
        while left > 0 {
            let next = if older {
                index.checked_sub(1)
            } else {
                Some(index + 1).filter(|&next| next < self.entries.len())
            };
            let Some(next) = next else {
                break;
            };
            index = next;
            let entry = self.entries[index];
            if let Some(row) = subs.iter().position(|line| line.id == entry.line) {
                found = Some((index, row, entry.column));
                left -= 1;
            }
        }
        let (index, row, column) = found?;
        self.index = index;
        Some((row, column))
    }
}

/// The byte offset of character `column` of `text`, its end past the
/// last one.
pub fn column_offset(text: &str, column: usize) -> usize {
    text.char_indices()
        .nth(column)
        .map_or(text.len(), |(at, _)| at)
}

/// The marks by name.
#[derive(Debug, Default)]
pub struct Marks {
    marks: HashMap<char, MarkPos>,
    /// Where the insert mode now running began, for `[` and `]`.
    insert_start: Option<MarkPos>,
}

impl Marks {
    /// The name `name` stands for: `` ` `` is `'`.
    const fn canonical(name: char) -> char {
        if name == '`' { PREVIOUS } else { name }
    }

    /// Whether `name` names a mark that `goto_mark` can go to.
    pub const fn readable(name: char) -> bool {
        name.is_ascii_alphabetic()
            || matches!(
                name,
                '\'' | '`'
                    | CHANGE
                    | CHANGED_START
                    | CHANGED_END
                    | VISUAL_START
                    | VISUAL_END
                    | INSERT
            )
    }

    /// Whether `mark` can set `name`, as vim's `m` takes a letter, `'`,
    /// `` ` ``, `[`, `]`, `<` and `>`.
    pub const fn settable(name: char) -> bool {
        name.is_ascii_alphabetic()
            || matches!(
                name,
                '\'' | '`' | CHANGED_START | CHANGED_END | VISUAL_START | VISUAL_END
            )
    }

    pub fn set(&mut self, name: char, at: MarkPos) {
        self.marks.insert(Self::canonical(name), at);
    }

    pub fn get(&self, name: char) -> Option<MarkPos> {
        self.marks.get(&Self::canonical(name)).copied()
    }

    pub fn is_empty(&self) -> bool {
        self.marks.is_empty()
    }

    /// Every mark set, by name.
    pub fn iter(&self) -> impl Iterator<Item = (char, MarkPos)> + '_ {
        self.marks.iter().map(|(&name, &at)| (name, at))
    }
}

/// The text cursor's column in characters, when the field edit is on
/// line `index`; 0 elsewhere.
fn column(edit: Option<&FieldEdit>, index: usize) -> usize {
    edit.filter(|edit| edit.subtitle_index == index)
        .map_or(0, |edit| edit.buffer()[..edit.cursor()].chars().count())
}

/// Where the cursor is: the current line, and the text cursor's column
/// when normal mode's field is open on it.
pub fn cursor_pos(subs: &SubsNamespace, editor: &Editor) -> Option<MarkPos> {
    let index = subs.current_sub().filter(|&index| index < subs.count())?;
    Some(MarkPos {
        line: subs.line(index).id,
        column: column(editor.modal.field_edit.as_ref(), index),
    })
}

/// Spot `column` (in characters) of line `index`.
pub fn pos_at(subs: &SubsNamespace, index: usize, column: usize) -> MarkPos {
    MarkPos {
        line: subs.line(index).id,
        column,
    }
}

/// The row of `subs` that mark `name` names, if it is set and its line
/// is there: for the ex ranges `'a` and `'<,'>`.
pub fn mark_line(editor: &Editor, subs: &SubsNamespace, name: char) -> Option<usize> {
    let mark = editor.marks.get(name)?;
    subs.iter().position(|line| line.id == mark.line)
}

/// A jump went from `from`: `'` names it, and the jump list keeps its
/// line when the jump went to another one.
pub fn note_jump(editor: &mut Editor, from: MarkPos, other_line: bool) {
    editor.marks.set(PREVIOUS, from);
    if other_line {
        editor.jumps.push(from.line);
    }
}

/// What a key found, for the marks it sets as it ends.
#[derive(Debug)]
pub struct BeforeKey {
    mode: VimMode,
    at: Option<MarkPos>,
    edit_count: u64,
    /// The visual selection's ends, in visual mode.
    visual: Option<(MarkPos, MarkPos)>,
}

/// The text visual selection's or the grid's visual lines' two ends.
fn visual_ends(core: &Core) -> Option<(MarkPos, MarkPos)> {
    let subs = &core.documents.active()?.document.subs;
    match core.editor.modal.mode {
        VimMode::TextVisual => {
            let edit = core.editor.modal.field_edit.as_ref()?;
            let anchor = edit.visual_anchor()?;
            let chars = |offset: usize| edit.buffer()[..offset].chars().count();
            let (start, end) = (anchor.min(edit.cursor()), anchor.max(edit.cursor()));
            let index = edit.subtitle_index;
            Some((
                pos_at(subs, index, chars(start)),
                pos_at(subs, index, chars(end)),
            ))
        }
        VimMode::Visual => {
            let (first, last) = subs.effective_range()?;
            let last_column = subs.line(last).text.chars().count().saturating_sub(1);
            Some((pos_at(subs, first, 0), pos_at(subs, last, last_column)))
        }
        _ => None,
    }
}

pub fn before_key(core: &Core) -> BeforeKey {
    BeforeKey {
        mode: core.editor.modal.mode,
        at: core
            .documents
            .active()
            .and_then(|open| cursor_pos(&open.document.subs, &core.editor)),
        edit_count: core.edit_count(),
        visual: visual_ends(core),
    }
}

/// Sets the marks a key leaves: `.` after a change, `^` on leaving
/// insert mode, `<` and `>` on leaving visual mode.
pub fn after_key(core: &mut Core, before: &BeforeKey) {
    let mode = core.editor.modal.mode;
    if before.mode == VimMode::TextInsert
        && mode != VimMode::TextInsert
        && let Some(at) = before.at
    {
        core.editor.marks.set(INSERT, at);
        // what was typed is what the operator changed, as vim's `[ and `]
        if let Some(start) = core.editor.marks.insert_start.take()
            && start.line == at.line
            && at.column > start.column
        {
            core.editor.marks.set(CHANGED_START, start);
            core.editor.marks.set(CHANGED_END, at);
        }
    }
    if before.mode != VimMode::TextInsert && mode == VimMode::TextInsert {
        core.editor.marks.insert_start = core
            .documents
            .active()
            .and_then(|open| cursor_pos(&open.document.subs, &core.editor));
    }
    if let Some((start, end)) = before.visual
        && mode != before.mode
    {
        core.editor.marks.set(VISUAL_START, start);
        core.editor.marks.set(VISUAL_END, end);
    }
    if core.edit_count() != before.edit_count
        && let Some(at) = core
            .documents
            .active()
            .and_then(|open| cursor_pos(&open.document.subs, &core.editor))
    {
        core.editor.marks.set(CHANGE, at);
        core.editor.change_list.push(at);
    }
}
