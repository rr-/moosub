//! The text being typed into a line's field ([`FieldEdit`], Python's
//! `FieldEditState`) and the state half of `FieldEditController`.
//!
//! Differences from Python:
//!
//! - Offsets (the cursor, the visual anchor, a motion's range) are bytes
//!   of the buffer, always on a character boundary; Python's are code
//!   points. [`FieldEdit::set_cursor`] floors any offset to a boundary,
//!   and [`FieldEdit::next_boundary`], [`FieldEdit::prev_boundary`] and
//!   [`FieldEdit::forward`] stand in for Python's `cursor + 1`. Columns
//!   ([`FieldEdit::row_col`], the preferred column) stay in characters, so
//!   moving up and down keeps the column a reader sees.
//! - The buffer and the cursor are private: every change goes through
//!   [`FieldEdit::replace_range`] or [`FieldEdit::insert_text`], which keep
//!   the cursor on a boundary. Python assigns `state.buffer` directly.
//! - The field is a [`FieldName`], not a string looked up with `getattr`.
//! - `FieldEditController` is split by what it needs. What only reads or
//!   changes the edit and the lines is here ([`FieldEdit::start`],
//!   [`FieldEdit::commit`], [`FieldEdit::reload`], the pending find and
//!   replace). What runs commands or switches modes is in [`crate::cmd`]
//!   (its field motions and field operators): `apply_operator`,
//!   `navigate` and `act` run commands, and committing inside a
//!   command's undo step is a command's job.
//! - The pending find (`f`, `F`, `t`, `T`) is a [`PendingFind`] and the
//!   last one a [`LastFind`], not three loose fields each.

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;
use std::str::FromStr;
use std::sync::Arc;

use crate::disk_merge::{EditField, LineField};
use crate::document::{SearchField, SubsNamespace, SubtitleLine};
use crate::state::SearchState;

/// The field of a line an edit types into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FieldName {
    #[default]
    Text,
    Note,
    Actor,
    Style,
}

impl FieldName {
    pub const ALL: [Self; 4] = [Self::Text, Self::Note, Self::Actor, Self::Style];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Note => "note",
            Self::Actor => "actor",
            Self::Style => "style",
        }
    }

    /// The field a search looks in for it.
    pub const fn search_field(self) -> SearchField {
        match self {
            Self::Text => SearchField::Text,
            Self::Note => SearchField::Note,
            Self::Actor => SearchField::Actor,
            Self::Style => SearchField::Style,
        }
    }

    /// The field a search looked in, as one to edit.
    pub const fn of_search_field(field: SearchField) -> Self {
        match field {
            SearchField::Text => Self::Text,
            SearchField::Note => Self::Note,
            SearchField::Actor => Self::Actor,
            SearchField::Style => Self::Style,
        }
    }

    /// Whether a newline can be typed into it.
    pub const fn is_multiline(self) -> bool {
        matches!(self, Self::Text | Self::Note)
    }

    pub fn get(self, line: &SubtitleLine) -> &str {
        match self {
            Self::Text => &line.text,
            Self::Note => &line.note,
            Self::Actor => &line.actor,
            Self::Style => &line.style,
        }
    }

    pub fn set(self, line: &mut SubtitleLine, value: &str) {
        match self {
            Self::Text => overwrite(&mut line.text, value),
            Self::Note => overwrite(&mut line.note, value),
            Self::Actor => overwrite(&mut line.actor, value),
            Self::Style => line.style = Arc::from(value),
        }
    }

    /// The field as a disk merge compares it on `line`: the text and the
    /// note are the line's active and side texts.
    pub fn merge_field(self, line: &SubtitleLine) -> EditField {
        let (active, side) = line.active_and_side();
        match self {
            Self::Text => EditField::Text(active.to_owned()),
            Self::Note => EditField::Text(side.to_owned()),
            Self::Actor => EditField::Field(LineField::Actor),
            Self::Style => EditField::Field(LineField::Style),
        }
    }
}

impl FromStr for FieldName {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|field| field.name() == name)
            .ok_or_else(|| format!("not a field: {name} (text, note, actor or style)"))
    }
}

impl fmt::Display for FieldName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Where the cursor starts in a new edit (`--cursor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorAt {
    Start,
    #[default]
    End,
}

/// Vim's `f`, `F`, `t` and `T`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindKind {
    Find,
    FindBackward,
    Till,
    TillBackward,
}

impl FindKind {
    pub const fn backward(self) -> bool {
        matches!(self, Self::FindBackward | Self::TillBackward)
    }

    pub const fn till(self) -> bool {
        matches!(self, Self::Till | Self::TillBackward)
    }

    /// The motion that finds the character, and its direction word.
    pub const fn motion(self) -> (&'static str, &'static str) {
        match self {
            Self::Find => ("find", "1"),
            Self::FindBackward => ("find", "-1"),
            Self::Till => ("till", "1"),
            Self::TillBackward => ("till", "-1"),
        }
    }
}

/// A find waiting for its character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingFind {
    pub kind: FindKind,
    pub count: u32,
}

/// The last character found, for `;` and `,`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastFind {
    pub character: char,
    pub backward: bool,
    pub till: bool,
}

/// What of a buffer fits in `max_lines` rows, around the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisibleFieldEdit<'a> {
    buffer: &'a str,
    pub start_row: usize,
    /// The cursor's row, counted from `start_row`.
    pub cursor_row: usize,
    pub rows: usize,
}

impl<'a> VisibleFieldEdit<'a> {
    pub fn lines(&self) -> impl Iterator<Item = &'a str> + use<'a> {
        self.buffer.split('\n').skip(self.start_row).take(self.rows)
    }
}

/// A text being typed into a line's field: Python's `FieldEditState`.
///
/// The buffer and the cursor change only through methods that keep the
/// cursor on a character boundary of the buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldEdit {
    pub field: FieldName,
    pub subtitle_index: usize,
    /// The lines the edit goes to (all of a selection), in order.
    pub target_indices: Vec<usize>,
    original_buffer: String,
    buffer: String,
    cursor: usize,
    /// The column (in characters) up and down keep to.
    pub preferred_col: Option<usize>,
    pub pending_find: Option<PendingFind>,
    pub last_find: Option<LastFind>,
    /// The editor's last search and its direction, copied in before each
    /// key ([`Self::sync_search`]) for `gn`, which a motion's range
    /// can't otherwise see.
    pub search: SearchState,
    /// `r` waiting for its character, with its count.
    pub pending_replace_count: Option<u32>,
    /// Visual mode's other end, a byte offset like the cursor
    /// ([`Self::set_visual_anchor`], [`Self::selection`]).
    visual_anchor: Option<usize>,
    /// `r` in visual mode waiting for its character.
    pub pending_replace_visual: bool,
    /// The rows (first and last) the running field operator's range
    /// spans, when its motion is linewise (`yj`, `dk`): set by the
    /// motion's [`spanned`](crate::cmd::FieldMotion::spanned) and cleared
    /// after the operator by
    /// [`apply_field_operator`](crate::cmd::apply_field_operator), so `y`
    /// and `d` fill the register linewise.
    pub linewise_rows: Option<(usize, usize)>,
    /// A counted `3i`, `3a`, `3o` waiting for insert mode to end, when it
    /// types the text in again ([`Self::repeat_insert`]).
    pub insert_repeat: Option<InsertRepeat>,
    /// Replace mode (vim's `R`): `Some` while typing overwrites, holding
    /// what each character typed so far took the place of (`None` where
    /// it went past the line's end), so backspace can put it back.
    pub replaced: Option<Vec<Option<char>>>,
    /// The last visual selection's anchor and cursor, from when visual
    /// mode ended, for `gv` (`reselect_visual`).
    pub last_visual: Option<(usize, usize)>,
    /// Visual mode selects a block of columns over rows (vim's `<c-v>`)
    /// rather than the characters between its ends.
    pub visual_block: bool,
    /// A block's typing waiting for insert mode to end.
    pub block_insert: Option<BlockInsert>,
}

/// What a block's `I`, `A` or `c` remembers to type the text in again on
/// the block's other rows when insert mode ends ([`FieldEdit::finish_block_insert`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockInsert {
    /// Where typing began, on the block's first row.
    pub start: usize,
    /// The buffer's length then.
    pub length: usize,
    /// The column the text goes in at, in characters.
    pub column: usize,
    /// The other rows it goes on.
    pub rows: Vec<usize>,
}

/// What a counted insert remembers to repeat the text typed in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InsertRepeat {
    /// How many times the text goes in, the typed one included.
    pub count: u32,
    /// Where typing began.
    pub start: usize,
    /// The buffer's length then.
    pub length: usize,
    /// Each copy goes on a row of its own (`3o`, `3O`).
    pub rows: bool,
}

impl FieldEdit {
    /// An edit of `field` on line `subtitle_index` showing `buffer`, with
    /// nothing typed yet and the cursor at `cursor` (floored to a
    /// boundary).
    pub fn new(field: FieldName, subtitle_index: usize, buffer: String, cursor: usize) -> Self {
        let mut edit = Self {
            field,
            subtitle_index,
            target_indices: vec![subtitle_index],
            original_buffer: buffer.clone(),
            buffer,
            cursor: 0,
            preferred_col: None,
            pending_find: None,
            last_find: None,
            search: SearchState::default(),
            pending_replace_count: None,
            visual_anchor: None,
            pending_replace_visual: false,
            linewise_rows: None,
            insert_repeat: None,
            replaced: None,
            last_visual: None,
            visual_block: false,
            block_insert: None,
        };
        edit.set_cursor(cursor);
        edit
    }

    /// `FieldEditController.start_edit`: an edit of `field` on the current
    /// line (the first one when none is) and on every selected one when
    /// more than one is. It starts from their shared value, or empty when
    /// they differ or `clear`. `None` on an empty document.
    pub fn start(
        subs: &mut SubsNamespace,
        field: FieldName,
        clear: bool,
        at: CursorAt,
    ) -> Option<Self> {
        if subs.is_empty() {
            return None;
        }
        if subs.current_sub().is_none() {
            subs.set_current(Some(0));
        }
        let current = subs.current_sub()?;
        let target_indices = match &subs.selection {
            Some(selection) if selection.len() > 1 => selection.ordered_indices().to_vec(),
            _ => vec![current],
        };
        let mut values = target_indices
            .iter()
            .map(|&index| field.get(subs.line(index)));
        let first = values.next().unwrap_or_default();
        let shared = values.all(|value| value == first);
        let buffer = if clear || !shared { "" } else { first };
        let cursor = match at {
            CursorAt::Start => 0,
            CursorAt::End => buffer.len(),
        };
        let mut edit = Self::new(field, current, buffer.to_owned(), cursor);
        edit.target_indices = target_indices;
        Some(edit)
    }

    pub fn buffer(&self) -> &str {
        &self.buffer
    }

    /// What the field held when the edit began, or at its last commit.
    pub fn original_buffer(&self) -> &str {
        &self.original_buffer
    }

    /// A byte offset into [`FieldEdit::buffer`], on a character boundary.
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    pub const fn multiline(&self) -> bool {
        self.field.is_multiline()
    }

    /// Whether anything was typed.
    pub fn is_dirty(&self) -> bool {
        self.buffer != self.original_buffer
    }

    /// Moves the cursor to `cursor`, clamped to the buffer and floored to
    /// a character boundary; forgets the preferred column.
    pub fn set_cursor(&mut self, cursor: usize) {
        self.place_cursor(cursor);
        self.preferred_col = None;
    }

    /// [`FieldEdit::set_cursor`] keeping the preferred column (Python's
    /// `keep_preferred=True`).
    pub fn place_cursor(&mut self, cursor: usize) {
        self.cursor = self.buffer.floor_char_boundary(cursor);
    }

    /// Types `text` at the cursor (newlines dropped from a one-line
    /// field), the cursor after it.
    pub fn insert_text(&mut self, text: &str) {
        let inserted = self.typeable(text);
        if self.replaced.is_some() {
            inserted.chars().for_each(|typed| self.overwrite(typed));
            return;
        }
        self.buffer.insert_str(self.cursor, &inserted);
        self.set_cursor(self.cursor + inserted.len());
    }

    /// Replace mode's typing: `typed` over the character under the
    /// cursor, or after the line's end where there is none; a newline
    /// breaks the line and replaces nothing, as in vim.
    fn overwrite(&mut self, typed: char) {
        let under = self.buffer[self.cursor..]
            .chars()
            .next()
            .filter(|&under| under != '\n' && typed != '\n');
        if let Some(under) = under {
            self.buffer
                .replace_range(self.cursor..self.cursor + under.len_utf8(), "");
        }
        if let Some(replaced) = self.replaced.as_mut() {
            replaced.push(under);
        }
        self.buffer.insert(self.cursor, typed);
        self.set_cursor(self.cursor + typed.len_utf8());
    }

    /// Replace mode's backspace: the last character typed goes back to
    /// what it replaced (or away, where it replaced nothing); before the
    /// typing began the cursor only moves left. `false` outside replace
    /// mode.
    pub fn unreplace(&mut self) -> bool {
        let Some(replaced) = self.replaced.as_mut() else {
            return false;
        };
        let Some(original) = replaced.pop() else {
            let back = self.prev_boundary(self.cursor);
            self.set_cursor(back);
            return true;
        };
        let back = self.prev_boundary(self.cursor);
        self.buffer.replace_range(back..self.cursor, "");
        if let Some(original) = original {
            self.buffer.insert(back, original);
        }
        self.set_cursor(back);
        true
    }

    /// Ends a counted insert ([`Self::insert_repeat`]): the text typed
    /// since it began goes in `count - 1` more times after it, the cursor
    /// on the end of the last copy. Nothing when the typing was not one
    /// run of text from where it began (the cursor left it, or more was
    /// deleted than typed).
    pub fn repeat_insert(&mut self) {
        let Some(repeat) = self.insert_repeat.take() else {
            return;
        };
        let typed = self.cursor.checked_sub(repeat.start);
        let Some(typed) = typed.filter(|&typed| self.buffer.len() == repeat.length + typed) else {
            return;
        };
        let mut copy = String::with_capacity(typed + 1);
        if repeat.rows {
            copy.push('\n');
        }
        copy.push_str(&self.buffer[repeat.start..self.cursor]);
        let copies = copy.repeat(repeat.count.saturating_sub(1) as usize);
        self.insert_text(&copies);
    }

    /// A newline at the cursor, in a field that takes one.
    pub fn insert_newline(&mut self) {
        if self.multiline() {
            self.insert_text("\n");
        }
    }

    /// `range` made safe to slice the buffer with: ends clamped to it and
    /// floored to character boundaries, the start first.
    pub fn char_range(&self, range: Range<usize>) -> Range<usize> {
        let low = self.buffer.floor_char_boundary(range.start.min(range.end));
        let high = self.buffer.floor_char_boundary(range.start.max(range.end));
        low..high
    }

    /// Visual mode's other end, if visual mode is on.
    pub const fn visual_anchor(&self) -> Option<usize> {
        self.visual_anchor
    }

    /// Takes `search` as the last search, for `gn`.
    pub fn sync_search(&mut self, search: &SearchState) {
        if self.search != *search {
            self.search.clone_from(search);
        }
    }

    /// Sets visual mode's other end, floored to a character boundary.
    /// Clearing it remembers the selection in [`Self::last_visual`].
    pub fn set_visual_anchor(&mut self, anchor: Option<usize>) {
        if anchor.is_none()
            && let Some(old) = self.visual_anchor
        {
            self.last_visual = Some((old, self.cursor));
        }
        self.visual_anchor = anchor.map(|anchor| self.buffer.floor_char_boundary(anchor));
        if anchor.is_none() {
            self.visual_block = false;
        }
    }

    /// What block visual mode selects as rows `first..=last` and columns
    /// `left..=right` (characters), the cursor and the anchor its corners.
    pub fn block_corners(&self) -> Option<(usize, usize, usize, usize)> {
        let anchor = self.visual_anchor.filter(|_| self.visual_block)?;
        let (row_a, col_a) = self.row_col(anchor);
        let (row_b, col_b) = self.row_col(self.cursor);
        Some((
            row_a.min(row_b),
            row_a.max(row_b),
            col_a.min(col_b),
            col_a.max(col_b),
        ))
    }

    /// The byte range of each row's part of the block, rows it does not
    /// reach left out.
    pub fn block_ranges(&self) -> Vec<(usize, Range<usize>)> {
        let Some((first, last, left, right)) = self.block_corners() else {
            return Vec::new();
        };
        (first..=last)
            .filter_map(|row| {
                let start = self.offset_for_row_col(row, left);
                let (_, end) = self.line_bounds(start);
                let from = self.row_col(start).1;
                (from == left && start < end).then(|| {
                    let stop = self.offset_for_row_col(row, right + 1);
                    (row, start..stop.min(end))
                })
            })
            .collect()
    }

    /// What visual mode shows selected: the block's rows or the selection.
    pub fn selections(&self) -> Vec<Range<usize>> {
        if self.visual_block {
            return self.block_ranges().into_iter().map(|(_, r)| r).collect();
        }
        self.selection().into_iter().collect()
    }

    /// Types the text of a block's `I`, `A` or `c` in again on its other
    /// rows (padding short ones with spaces), the cursor back at its
    /// start. Nothing when the typing was not one run of text from where
    /// it began.
    pub fn finish_block_insert(&mut self) {
        let Some(block) = self.block_insert.take() else {
            return;
        };
        let typed = self.cursor.checked_sub(block.start);
        if typed.is_none_or(|typed| self.buffer.len() != block.length + typed) {
            return;
        }
        let text = self.buffer[block.start..self.cursor].to_owned();
        if text.is_empty() || text.contains('\n') {
            return;
        }
        for &row in &block.rows {
            let (start, end) = self.line_bounds(self.offset_for_row_col(row, 0));
            let width = self.buffer[start..end].chars().count();
            let padding = " ".repeat(block.column.saturating_sub(width));
            let at = self.offset_for_row_col(row, block.column);
            self.buffer
                .insert_str(at.min(end), &format!("{padding}{text}"));
        }
        // the insert-mode exit steps back onto the block's first column
        self.set_cursor(self.next_boundary(block.start));
    }

    /// What visual mode selects: the anchor to the cursor, both ends'
    /// characters in; `None` outside visual mode or on an empty buffer.
    pub fn selection(&self) -> Option<Range<usize>> {
        let anchor = self.buffer.floor_char_boundary(self.visual_anchor?);
        let start = anchor.min(self.cursor);
        let end = self.next_boundary(anchor.max(self.cursor));
        (end > start).then_some(start..end)
    }

    /// Replaces `range` (see [`Self::char_range`]) with `text`, the cursor
    /// after it.
    pub fn replace_range(&mut self, range: Range<usize>, text: &str) {
        let Range {
            start: low,
            end: high,
        } = self.char_range(range);
        let inserted = self.typeable(text);
        self.buffer.replace_range(low..high, &inserted);
        self.set_cursor(low + inserted.len());
    }

    /// Puts `text` in the buffer as if typed over the whole field, the
    /// cursor where it was (clamped).
    pub fn set_buffer(&mut self, text: &str) {
        let typed = self.typeable(text);
        overwrite(&mut self.buffer, &typed);
        self.place_cursor(self.cursor);
    }

    /// Drops what was typed (the buffer half of `abort`).
    pub fn revert(&mut self) {
        self.buffer.clone_from(&self.original_buffer);
        self.place_cursor(self.cursor);
    }

    fn typeable<'t>(&self, text: &'t str) -> Cow<'t, str> {
        if self.multiline() || !text.contains('\n') {
            Cow::Borrowed(text)
        } else {
            Cow::Owned(text.replace('\n', ""))
        }
    }

    /// Shows `text` as the field's value with nothing typed (a merge from
    /// disk, an undo).
    pub(crate) fn show(&mut self, text: &str) {
        overwrite(&mut self.original_buffer, text);
        self.buffer.clone_from(&self.original_buffer);
        self.place_cursor(self.cursor);
    }

    // Moving by characters, for Python's `cursor + 1` and `buffer[i]`.

    /// The character at byte `offset`, if any.
    pub fn char_at(&self, offset: usize) -> Option<char> {
        self.buffer.get(offset..)?.chars().next()
    }

    /// The character just before byte `offset`, if any.
    pub fn char_before(&self, offset: usize) -> Option<char> {
        self.buffer.get(..offset)?.chars().next_back()
    }

    /// The boundary after the character at `offset` (`offset` at the end).
    pub fn next_boundary(&self, offset: usize) -> usize {
        offset + self.char_at(offset).map_or(0, char::len_utf8)
    }

    /// The boundary before `offset` (0 at the start).
    pub fn prev_boundary(&self, offset: usize) -> usize {
        offset - self.char_before(offset).map_or(0, char::len_utf8)
    }

    /// `count` characters on from `offset`, stopping at the end.
    pub fn forward(&self, offset: usize, count: usize) -> usize {
        self.buffer
            .get(offset..)
            .and_then(|rest| rest.char_indices().nth(count))
            .map_or(self.buffer.len(), |(at, _)| offset + at)
    }

    /// `count` characters back from `offset`, stopping at the start.
    pub fn backward(&self, offset: usize, count: usize) -> usize {
        if count == 0 {
            return offset;
        }
        self.buffer
            .get(..offset)
            .and_then(|head| head.char_indices().nth_back(count - 1))
            .map_or(0, |(at, _)| at)
    }

    /// How many characters `range` covers.
    pub fn chars_in(&self, range: Range<usize>) -> usize {
        self.buffer
            .get(range)
            .map_or(0, |text| text.chars().count())
    }

    // Rows and columns (Python's `_lines`, `_line_bounds`, `_row_col`,
    // `_cursor_for_row_col`).

    /// The buffer's lines; one empty line for an empty buffer.
    pub fn lines(&self) -> std::str::Split<'_, char> {
        self.buffer.split('\n')
    }

    pub fn line_count(&self) -> usize {
        self.buffer.bytes().filter(|&byte| byte == b'\n').count() + 1
    }

    /// Where `$`, `D`, `C` and `Y` reach: the end of the field, its last
    /// row's end, or with a count above 1 the end of the row `count - 1`
    /// below the cursor's, as vim's `2$` goes a line down.
    pub fn end_for_count(&self, count: usize) -> usize {
        if count <= 1 {
            return self.buffer.len();
        }
        let (row, _) = self.row_col(self.cursor);
        let last = row.saturating_add(count - 1).min(self.line_count() - 1);
        self.line_bounds(self.offset_for_row_col(last, 0)).1
    }

    /// The bytes of the line `offset` is on, its newline left out.
    pub fn line_bounds(&self, offset: usize) -> (usize, usize) {
        let offset = self.buffer.floor_char_boundary(offset);
        let start = self.buffer[..offset].rfind('\n').map_or(0, |at| at + 1);
        let end = self.buffer[offset..]
            .find('\n')
            .map_or(self.buffer.len(), |at| offset + at);
        (start, end)
    }

    /// The row of `offset` and its column in characters.
    pub fn row_col(&self, offset: usize) -> (usize, usize) {
        let offset = self.buffer.floor_char_boundary(offset);
        let row = self.buffer[..offset]
            .bytes()
            .filter(|&byte| byte == b'\n')
            .count();
        let (start, _) = self.line_bounds(offset);
        (row, self.buffer[start..offset].chars().count())
    }

    /// The offset of `column` (in characters, clamped to the line) on
    /// `row` (clamped to the last).
    pub fn offset_for_row_col(&self, row: usize, column: usize) -> usize {
        let row = row.min(self.line_count() - 1);
        let line_start: usize = self.lines().take(row).map(|line| line.len() + 1).sum();
        let line = self.lines().nth(row).unwrap_or_default();
        line_start
            + line
                .char_indices()
                .nth(column)
                .map_or(line.len(), |(at, _)| at)
    }

    /// The rows that fit in `max_lines`, the cursor's row kept in the
    /// middle where it can be.
    pub fn visible_region(&self, max_lines: usize) -> VisibleFieldEdit<'_> {
        let count = self.line_count();
        let (row, _) = self.row_col(self.cursor);
        if count <= max_lines {
            return VisibleFieldEdit {
                buffer: &self.buffer,
                start_row: 0,
                cursor_row: row,
                rows: count,
            };
        }
        let start_row = row.saturating_sub(max_lines / 2).min(count - max_lines);
        VisibleFieldEdit {
            buffer: &self.buffer,
            start_row,
            cursor_row: row - start_row,
            rows: max_lines,
        }
    }

    // Writing back (Python's `commit` and `resync_after_undo`).

    /// Writes what was typed to the edit's lines (clamped to the document;
    /// the current one when it has none). `false` when nothing was typed,
    /// so a stale buffer never lands on whatever line now sits at the
    /// index, or when the document is empty. A line that already holds
    /// the text is left alone, so the undo step keeps only the lines that
    /// change.
    pub fn commit(&mut self, subs: &mut SubsNamespace) -> bool {
        if subs.is_empty() || !self.is_dirty() {
            return false;
        }
        let index = subs.clamp_index(self.subtitle_index);
        self.subtitle_index = index;
        let targets = if self.target_indices.is_empty() {
            std::slice::from_ref(&index)
        } else {
            &self.target_indices
        };
        for &target in targets {
            let target = subs.clamp_index(target);
            if self.field.get(subs.line(target)) != self.buffer {
                self.field.set(subs.line_mut(target), &self.buffer);
            }
        }
        self.original_buffer.clone_from(&self.buffer);
        true
    }

    /// Shows the line's field again after an undo or redo changed the
    /// document behind the edit (Python's `resync_after_undo`).
    pub fn reload(&mut self, subs: &SubsNamespace) {
        if subs.is_empty() {
            return;
        }
        self.subtitle_index = subs.clamp_index(self.subtitle_index);
        self.show(self.field.get(subs.line(self.subtitle_index)));
    }

    /// Points the edit at `field` of line `index` (Python's
    /// `Editor.reopen_merged_edit`, which builds a fresh state): nothing
    /// typed, nothing pending, the cursor kept where it can stay in normal
    /// mode. The buffers' storage is reused, so moving through the lines
    /// allocates nothing once they have grown.
    pub fn reopen(&mut self, subs: &SubsNamespace, field: FieldName, index: usize) {
        if subs.is_empty() {
            return;
        }
        let index = subs.clamp_index(index);
        self.field = field;
        self.subtitle_index = index;
        self.target_indices.clear();
        self.target_indices.push(index);
        self.show(field.get(subs.line(index)));
        self.clamp_cursor_for_normal_mode();
        self.preferred_col = None;
        self.pending_find = None;
        self.last_find = None;
        self.pending_replace_count = None;
        self.visual_anchor = None;
        self.pending_replace_visual = false;
    }

    // Pending finds and replaces.

    pub const fn has_pending_find(&self) -> bool {
        self.pending_find.is_some()
    }

    pub const fn has_pending_replace(&self) -> bool {
        self.pending_replace_count.is_some() || self.pending_replace_visual
    }

    /// The pending find, taken, for an operator to run its motion with
    /// the character (`consume_pending_find`): the motion, its count and
    /// its direction word.
    pub fn take_pending_find(&mut self) -> Option<(&'static str, u32, &'static str)> {
        let pending = self.pending_find.take()?;
        let (motion, direction) = pending.kind.motion();
        Some((motion, pending.count, direction))
    }

    /// Finds `character` for the pending find and moves there; `false`
    /// when none was pending or the character is not on the line.
    pub fn handle_find(&mut self, character: char) -> bool {
        let Some(PendingFind { kind, count }) = self.pending_find.take() else {
            return false;
        };
        let (backward, till) = (kind.backward(), kind.till());
        let Some(target) = self.find_character(character, backward, count) else {
            return false;
        };
        self.last_find = Some(LastFind {
            character,
            backward,
            till,
        });
        let cursor = match (till, backward) {
            (true, true) => self.next_boundary(target),
            (true, false) => self.prev_boundary(target),
            (false, _) => target,
        };
        self.set_cursor(cursor);
        true
    }

    /// Where the `count`th `character` is in the field, after the
    /// cursor or (`backward`) before it (`find_character_index`).
    pub fn find_character(&self, character: char, backward: bool, count: u32) -> Option<usize> {
        // the whole field, across its rows: a subtitle is vim's line
        let (start, end) = (0, self.buffer.len());
        let mut target = self.cursor;
        for _ in 0..count.max(1) {
            target = if backward {
                self.buffer[start..target.max(start)].rfind(character)? + start
            } else {
                let from = self.next_boundary(target).min(end);
                self.buffer[from..end].find(character)? + from
            };
        }
        Some(target)
    }

    /// Fills the pending replace with `character`: the visual selection,
    /// or `count` characters from the cursor. `false` when nothing was
    /// pending or nothing changed; the visual anchor goes either way. The
    /// caller writes the edit back and leaves for text normal mode.
    pub fn replace_pending(&mut self, character: char) -> bool {
        if self.pending_replace_visual {
            self.pending_replace_visual = false;
            let replaced = self.replace_visual_selection(character);
            self.visual_anchor = None;
            return replaced;
        }
        match self.pending_replace_count.take() {
            Some(count) => self.replace_characters(character, count),
            None => false,
        }
    }

    /// Vim's `r`: `count` characters from the cursor, up to the end of its
    /// line, become `character`.
    pub fn replace_characters(&mut self, character: char, count: u32) -> bool {
        if self.cursor >= self.buffer.len() {
            return false;
        }
        let (_, end) = self.line_bounds(self.cursor);
        let wanted = usize::try_from(count.max(1)).unwrap_or(usize::MAX);
        let replace_end = self.forward(self.cursor, wanted).min(end);
        if replace_end == self.cursor {
            return false;
        }
        let range = self.cursor..replace_end;
        // as vim's `3r<cr>`: one row break for however many characters
        let replacement = if character == '\n' {
            "\n".to_owned()
        } else {
            repeated(character, self.chars_in(range.clone()))
        };
        self.replace_range(range, &replacement);
        self.clamp_cursor_for_normal_mode();
        true
    }

    /// Visual `r`: the selection, both ends in, becomes `character`.
    pub fn replace_visual_selection(&mut self, character: char) -> bool {
        let Some(Range { start, end }) = self.selection() else {
            return false;
        };
        let replacement = repeated(character, self.chars_in(start..end));
        self.replace_range(start..end, &replacement);
        self.set_cursor(start);
        true
    }

    /// Normal mode's cursor sits on a character: off the end of a
    /// non-empty line it steps back onto the last one.
    pub fn clamp_cursor_for_normal_mode(&mut self) {
        let (start, end) = self.line_bounds(self.cursor);
        if self.cursor == end && end > start {
            self.set_cursor(self.prev_boundary(end));
        }
    }

    /// Drops a pending find or replace before an operator starts
    /// (`start_operator`).
    pub const fn clear_pending_for_operator(&mut self) {
        self.pending_find = None;
        self.pending_replace_count = None;
    }

    /// `<esc>` drops one pending find or replace; whether there was one.
    pub const fn cancel_pending(&mut self) -> bool {
        if self.pending_find.take().is_some() || self.pending_replace_count.take().is_some() {
            return true;
        }
        if self.pending_replace_visual {
            self.pending_replace_visual = false;
            return true;
        }
        false
    }
}

/// `text` in `target`, its capacity kept.
fn overwrite(target: &mut String, text: &str) {
    target.clear();
    target.push_str(text);
}

fn repeated(character: char, count: usize) -> String {
    std::iter::repeat_n(character, count).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Selection, SubtitleLine};

    fn edit(text: &str, cursor: usize) -> FieldEdit {
        FieldEdit::new(FieldName::Text, 0, text.to_owned(), cursor)
    }

    fn subs(lines: usize) -> SubsNamespace {
        SubsNamespace::new(
            (0..lines)
                .map(|i| SubtitleLine::with_text(&i.to_string()))
                .collect(),
        )
    }

    fn actors(subs: &SubsNamespace) -> Vec<&str> {
        subs.iter().map(|line| line.actor.as_str()).collect()
    }

    fn select(subs: &mut SubsNamespace, indices: &[usize]) {
        let mut selection = Selection::range(indices[0], indices[0]);
        for &index in &indices[1..] {
            selection = selection.toggled(index).unwrap();
        }
        subs.selection = Some(selection);
    }

    #[test]
    fn start_prefills_a_value_the_selection_shares() {
        let mut subs = subs(3);
        for index in 0..3 {
            subs.line_mut(index).actor = "Alice".into();
        }
        select(&mut subs, &[0, 2]);
        let edit = FieldEdit::start(&mut subs, FieldName::Actor, false, CursorAt::End).unwrap();
        assert_eq!((edit.buffer(), edit.cursor()), ("Alice", 5));
    }

    #[test]
    fn start_leaves_the_buffer_empty_when_the_selection_differs() {
        let mut subs = subs(3);
        subs.line_mut(0).actor = "Alice".into();
        subs.line_mut(1).actor = "Bob".into();
        select(&mut subs, &[0, 1]);
        let edit = FieldEdit::start(&mut subs, FieldName::Actor, false, CursorAt::End).unwrap();
        assert_eq!(edit.buffer(), "");
    }

    #[test]
    fn a_commit_goes_to_the_whole_selection() {
        let mut subs = subs(3);
        select(&mut subs, &[0, 2]);
        let mut edit = FieldEdit::start(&mut subs, FieldName::Actor, false, CursorAt::End).unwrap();
        edit.set_buffer("Narrator");
        assert!(edit.commit(&mut subs));
        assert_eq!(actors(&subs), ["Narrator", "", "Narrator"]);
        assert!(!edit.is_dirty());
    }

    #[test]
    fn without_a_selection_only_the_current_line_is_edited() {
        let mut subs = subs(3);
        subs.set_current(Some(1));
        let mut edit = FieldEdit::start(&mut subs, FieldName::Actor, false, CursorAt::End).unwrap();
        edit.set_buffer("Solo");
        edit.commit(&mut subs);
        assert_eq!(actors(&subs), ["", "Solo", ""]);
    }

    #[test]
    fn start_makes_the_first_line_current_and_honours_clear_and_cursor() {
        let mut subs = subs(2);
        let edit = FieldEdit::start(&mut subs, FieldName::Text, false, CursorAt::Start).unwrap();
        assert_eq!((edit.buffer(), edit.cursor()), ("0", 0));
        assert_eq!(subs.current_sub(), Some(0));
        let edit = FieldEdit::start(&mut subs, FieldName::Text, true, CursorAt::End).unwrap();
        assert_eq!(edit.buffer(), "");
        assert!(
            FieldEdit::start(
                &mut SubsNamespace::default(),
                FieldName::Text,
                false,
                CursorAt::End
            )
            .is_none()
        );
    }

    #[test]
    fn a_commit_with_nothing_typed_writes_nothing() {
        // normal mode keeps an edit open always: a stale one must not land
        // on whatever line now sits at its index
        let mut subs = subs(2);
        let mut edit = FieldEdit::new(FieldName::Text, 1, "stale".into(), 0);
        assert!(!edit.commit(&mut subs));
        assert_eq!(subs.line(1).text, "1");
    }

    #[test]
    fn a_commit_clamps_its_lines_to_the_document() {
        let mut subs = subs(2);
        let mut edit = FieldEdit::new(FieldName::Note, 5, "n".into(), 0);
        edit.set_buffer("typed");
        assert!(edit.commit(&mut subs));
        assert_eq!(edit.subtitle_index, 1);
        assert_eq!(subs.line(1).note, "typed");
    }

    #[test]
    fn reload_shows_the_line_after_an_undo() {
        let subs = subs(2);
        let mut edit = FieldEdit::new(FieldName::Text, 1, "typed long".into(), 10);
        edit.reload(&subs);
        assert_eq!(
            (edit.buffer(), edit.original_buffer(), edit.cursor()),
            ("1", "1", 1)
        );
    }

    #[test]
    fn reopen_moves_the_edit_to_another_line_and_field() {
        let mut subs = subs(3);
        subs.line_mut(2).note = "other".into();
        let mut edit = FieldEdit::new(FieldName::Text, 0, "typed long".into(), 10);
        edit.set_visual_anchor(Some(2));
        edit.pending_replace_visual = true;
        edit.reopen(&subs, FieldName::Note, 2);
        assert_eq!(
            (edit.field, edit.subtitle_index, &edit.target_indices[..]),
            (FieldName::Note, 2, &[2][..])
        );
        assert_eq!(
            (edit.buffer(), edit.original_buffer(), edit.cursor()),
            ("other", "other", 4)
        );
        assert_eq!(
            (edit.visual_anchor(), edit.pending_replace_visual),
            (None, false)
        );
        edit.reopen(&subs, FieldName::Text, 9);
        assert_eq!((edit.subtitle_index, edit.buffer()), (2, "2"));
    }

    #[test]
    fn typing_into_a_one_line_field_drops_newlines() {
        let mut actor = FieldEdit::new(FieldName::Actor, 0, String::new(), 0);
        actor.insert_text("a\nb");
        actor.insert_newline();
        assert_eq!((actor.buffer(), actor.cursor()), ("ab", 2));
        let mut text = edit("ab", 1);
        text.insert_newline();
        assert_eq!((text.buffer(), text.cursor()), ("a\nb", 2));
    }

    #[test]
    fn replace_range_clamps_and_moves_the_cursor_after_the_text() {
        // (range, text, expected buffer, expected cursor)
        let cases = [
            (1..3, "XY", "aXYd", 3),
            (Range { start: 3, end: 1 }, "X", "aXd", 2),
            (2..99, "", "ab", 2),
        ];
        for (range, text, buffer, cursor) in cases {
            let mut edit = edit("abcd", 0);
            edit.replace_range(range.clone(), text);
            assert_eq!(
                (edit.buffer(), edit.cursor()),
                (buffer, cursor),
                "{range:?}"
            );
        }
    }

    #[test]
    fn the_cursor_stays_on_a_character_boundary() {
        let mut edit = edit("añb", 0);
        edit.set_cursor(2);
        assert_eq!(edit.cursor(), 1);
        assert_eq!(edit.next_boundary(1), 3);
        assert_eq!(edit.prev_boundary(3), 1);
        assert_eq!((edit.forward(0, 2), edit.forward(0, 9)), (3, 4));
        assert_eq!((edit.backward(4, 2), edit.backward(4, 9)), (1, 0));
        assert_eq!(
            (edit.char_at(1), edit.char_before(1)),
            (Some('ñ'), Some('a'))
        );
    }

    #[test]
    fn rows_and_columns_count_characters() {
        let edit = edit("ab\nñño\n", 0);
        assert_eq!(edit.line_count(), 3);
        assert_eq!(edit.line_bounds(4), (3, 8));
        assert_eq!(edit.line_bounds(9), (9, 9));
        assert_eq!(edit.row_col(7), (1, 2));
        assert_eq!(edit.offset_for_row_col(1, 2), 7);
        assert_eq!(edit.offset_for_row_col(0, 9), 2);
        assert_eq!(edit.offset_for_row_col(7, 0), 9);
    }

    #[test]
    fn the_visible_region_keeps_the_cursor_in_the_middle() {
        let text = "0\n1\n2\n3\n4\n5";
        // (cursor row, expected start row, expected cursor row)
        for (row, start_row, cursor_row) in [(0, 0, 0), (3, 2, 1), (5, 3, 2)] {
            let edit = edit(text, row * 2);
            let region = edit.visible_region(3);
            assert_eq!(
                (region.start_row, region.cursor_row),
                (start_row, cursor_row)
            );
            let lines: Vec<&str> = region.lines().collect();
            assert_eq!(lines.len(), 3);
            assert_eq!(lines[0], start_row.to_string());
        }
        let short = edit("a\nb", 2);
        let region = short.visible_region(5);
        assert_eq!((region.rows, region.cursor_row), (2, 1));
    }

    #[test]
    fn a_find_moves_onto_or_next_to_the_character() {
        // (kind, count, expected cursor); the cursor starts on the `c`
        let cases = [
            (FindKind::Find, 1, Some(5)),
            (FindKind::Find, 2, Some(7)),
            // on into the next row: the field is one line
            (FindKind::Find, 3, Some(9)),
            (FindKind::Find, 4, None),
            (FindKind::Till, 1, Some(4)),
            (FindKind::FindBackward, 1, Some(1)),
            (FindKind::TillBackward, 1, Some(2)),
        ];
        for (kind, count, expected) in cases {
            let mut edit = edit("ax-c-x-x\nx", 3);
            edit.pending_find = Some(PendingFind { kind, count });
            let found = edit.handle_find('x');
            assert_eq!(found.then_some(edit.cursor()), expected, "{kind:?} {count}");
            assert!(!edit.has_pending_find());
            if found {
                let last = edit.last_find.unwrap();
                assert_eq!((last.backward, last.till), (kind.backward(), kind.till()));
            }
        }
        assert!(!edit("x", 0).handle_find('x'));
    }

    #[test]
    fn a_pending_find_hands_its_motion_to_an_operator() {
        let mut edit = edit("abc", 0);
        edit.pending_find = Some(PendingFind {
            kind: FindKind::TillBackward,
            count: 3,
        });
        assert_eq!(edit.take_pending_find(), Some(("till", 3, "-1")));
        assert_eq!(edit.take_pending_find(), None);
    }

    #[test]
    fn replace_fills_count_characters_up_to_the_line_end() {
        // (cursor, count, expected buffer, expected cursor, replaced)
        let cases = [
            (1, 2, "a**d\nef", 3, true),
            (2, 9, "ab**\nef", 3, true),
            (4, 1, "abcd\nef", 4, false),
        ];
        for (cursor, count, buffer, expected_cursor, replaced) in cases {
            let mut edit = edit("abcd\nef", cursor);
            edit.pending_replace_count = Some(count);
            assert_eq!(edit.replace_pending('*'), replaced, "{cursor} {count}");
            assert_eq!((edit.buffer(), edit.cursor()), (buffer, expected_cursor));
            assert!(!edit.has_pending_replace());
        }
    }

    #[test]
    fn visual_replace_fills_the_selection_both_ends_in() {
        let mut edit = edit("añcd", 3);
        edit.set_visual_anchor(Some(1));
        edit.pending_replace_visual = true;
        assert!(edit.replace_pending('x'));
        assert_eq!((edit.buffer(), edit.cursor()), ("axxd", 1));
        assert_eq!(edit.visual_anchor(), None);
    }

    #[test]
    fn the_anchor_and_ranges_stay_on_character_boundaries() {
        let mut edit = edit("añcd", 0);
        edit.set_visual_anchor(Some(2));
        assert_eq!(edit.visual_anchor(), Some(1));
        assert_eq!(edit.selection(), Some(0..3));
        edit.set_buffer("a");
        assert!(edit.selection().is_none_or(|range| range.end <= 1));
        let fresh = FieldEdit::new(FieldName::Text, 0, "añcd".into(), 0);
        assert_eq!(fresh.char_range(Range { start: 99, end: 2 }), 1..5);
        assert_eq!(&fresh.buffer()[fresh.char_range(2..99)], "ñcd");
    }

    #[test]
    fn escape_cancels_one_pending_thing_at_a_time() {
        let mut edit = edit("abc", 0);
        edit.pending_replace_count = Some(1);
        edit.pending_replace_visual = true;
        assert!(edit.cancel_pending());
        assert!(edit.has_pending_replace());
        assert!(edit.cancel_pending());
        assert!(!edit.cancel_pending());
    }

    #[test]
    fn revert_drops_what_was_typed() {
        let mut edit = edit("abc", 3);
        edit.insert_text("def");
        edit.revert();
        assert_eq!(
            (edit.buffer(), edit.cursor(), edit.is_dirty()),
            ("abc", 3, false)
        );
    }

    #[test]
    fn field_names_parse_and_map_to_the_merge() {
        assert_eq!("note".parse(), Ok(FieldName::Note));
        assert!("margin".parse::<FieldName>().is_err());
        let line = SubtitleLine::with_text("t");
        assert_eq!(
            FieldName::Text.merge_field(&line),
            EditField::Text(String::new())
        );
        assert_eq!(
            FieldName::Note.merge_field(&line),
            EditField::Text("note".into())
        );
        assert_eq!(
            FieldName::Style.merge_field(&line),
            EditField::Field(LineField::Style)
        );
    }
}
