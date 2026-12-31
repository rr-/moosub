//! The commands that treat the field editor as a text editor over the
//! current subtitle, a subtitle being a "line": `switch_field` (`<tab>`)
//! and `focus_field` move the edit between a subtitle's fields;
//! `sub_yank_line`, `sub_delete_line`, `sub_change_line`, `smart_paste`,
//! `sub_paste_text`, `open_sub`, `join_lines` and `delete_line_or_sub`
//! act on whole subtitles from it; `visual_apply` runs a grid operator on
//! the selection. The row and line motions are field motions
//! ([`field_motion`](crate::cmd::field_motion)).
//!
//! Differences from Python: normal mode is the grid, not a text edit of
//! the current line (Python's merged normal mode), so Python's
//! `editor.normal_field` is the field of the edit that is open, and a
//! command that reopens the edit keeps the mode it was in. One that
//! ends in Python's normal mode ends in text normal mode on the current
//! line when an edit was open, else in the grid. Switching the
//! side column is not remembered for the next time the file opens (as
//! `:ref`, see [`language`](crate::cmd::style)).

use std::sync::Arc;

use crate::cmd::field_base::{commit, enter_normal};
use crate::cmd::grid::paste::{before_after, split_follow};
use crate::cmd::{
    ArgError, Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry, Span,
};
use crate::document::languages::{
    apply_view, arrange_keeping_text, column_keys, merged_contents, trim_breaks,
};
use crate::document::{Document, SubsNamespace, SubtitleLine};
use crate::field_edit::{CursorAt, FieldEdit, FieldName};
use crate::registers::{Register, RegisterName, WriteKind};
use crate::state::VimMode;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<SwitchField>()?;
    registry.add::<FocusField>()?;
    registry.add::<SubDeleteLine>()?;
    registry.add::<SubYankLine>()?;
    registry.add::<SubChangeLine>()?;
    registry.add::<SmartPaste>()?;
    registry.add::<SubPasteText>()?;
    registry.add::<OpenSub>()?;
    registry.add::<JoinLines>()?;
    registry.add::<JoinSelection>()?;
    registry.add::<VisualApply>()?;
    registry.add::<DeleteLineOrSub>()?;
    Ok(())
}

/// The fields `switch_field` cycles through (Python's `MERGED_FIELDS`).
const MERGED_FIELDS: [FieldName; 2] = [FieldName::Text, FieldName::Note];

/// Writes what was typed back, then opens the edit on the current line's
/// `field`, now the one normal mode edits, with the cursor at its start
/// (`reopen_merged_edit(keep_cursor=False)`), keeping the mode (insert
/// mode's `<tab>`); in normal mode the edit is the one the sync opens.
fn reopen(cx: &mut Cx<'_>, field: FieldName) -> CommandResult {
    commit(cx)?;
    let (document, editor, _) = cx.parts();
    let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
    editor.modal.normal_field = field;
    if subs.is_empty() {
        return Ok(());
    }
    let at = subs.current_sub().unwrap_or(0);
    subs.set_current(Some(at));
    if let Some(edit) = &mut editor.modal.field_edit {
        edit.reopen(subs, field, at);
        edit.set_cursor(0);
    } else {
        let text = field.get(subs.line(at)).to_owned();
        editor.modal.field_edit = Some(FieldEdit::new(field, at, text, 0));
        editor.set_mode(VimMode::TextNormal);
    }
    Ok(())
}

/// What `--back` asks of `switch_field`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Back(bool);

#[derive(Default)]
struct SwitchField;

command!(
    SwitchField,
    AsEdit,
    "switch_field",
    "move the editing cursor between a subtitle's text and note, or on through every language shown (`:ref all`); from another field (`focus_field`), back to the text"
);

impl ParseArgs for SwitchField {
    type Args<'a> = Back;

    fn parse(&self, argv: Argv<'_>) -> Result<Back, ArgError> {
        let mut back = false;
        for word in argv.iter() {
            match word {
                "--back" => back = true,
                other if other.starts_with('-') => {
                    return Err(ArgError::UnknownFlag(other.to_owned()));
                }
                other => return Err(ArgError::Unexpected(other.to_owned())),
            }
        }
        Ok(Back(back))
    }
}

impl Edit for SwitchField {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, Back(back): Back) -> CommandResult {
        let field = Some(cx.editor().modal.normal_field);
        let merged = field.filter(|field| MERGED_FIELDS.contains(field));
        let next = match merged {
            Some(field) => match cx.document().ok().and_then(|d| next_column(d, field, back)) {
                Some(column) => {
                    commit(cx)?;
                    column.apply(cx.document()?)
                }
                None if field == FieldName::Text => FieldName::Note,
                None => FieldName::Text,
            },
            None => FieldName::Text,
        };
        reopen(cx, next)
    }
}

/// Where `switch_field` goes in a document that shows its languages as
/// columns: back to the language edited (the text), or to another
/// column, which becomes the side column (the note).
enum Column {
    Text,
    Side(String),
}

impl Column {
    /// Shows the column and names the field that edits it.
    fn apply(self, document: &mut Document) -> FieldName {
        match self {
            Self::Text => FieldName::Text,
            Self::Side(side) => {
                let editing = document.view.as_ref().map(|view| view.0.clone());
                if let Some(editing) = editing {
                    apply_view(document, Arc::new((editing, side)));
                }
                FieldName::Note
            }
        }
    }
}

/// The column after (or before) the one `field` edits, when the document
/// shows its languages as columns (`SwitchFieldCommand._next_column`).
fn next_column(document: &Document, field: FieldName, back: bool) -> Option<Column> {
    let keys = column_keys(document)?;
    let (editing, side) = document.view.as_deref()?;
    let here = if field == FieldName::Text {
        editing
    } else {
        side
    };
    let position = keys.iter().position(|key| key == here).unwrap_or(0);
    let step = if back { keys.len() - 1 } else { 1 };
    let there = keys[(position + step) % keys.len()];
    Some(if there == editing {
        Column::Text
    } else {
        Column::Side(there.to_owned())
    })
}

#[derive(Default)]
struct FocusField;

command!(
    FocusField,
    AsEdit,
    "focus_field",
    "edit another field of the subtitles in normal mode (it sticks across subtitles); <tab> goes back to the text"
);

impl ParseArgs for FocusField {
    type Args<'a> = FieldName;

    fn parse(&self, argv: Argv<'_>) -> Result<FieldName, ArgError> {
        match (argv.get(0), argv.len()) {
            (Some(word), 1) => word.parse().map_err(ArgError::Invalid),
            _ => Err(ArgError::Invalid(
                "expected a field: text, note, actor or style".to_owned(),
            )),
        }
    }
}

impl Edit for FocusField {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, field: FieldName) -> CommandResult {
        reopen(cx, field)
    }
}

/// Python's `enter_normal_mode` after a merged command changed the
/// lines: normal mode's edit of the current line, from its start (any
/// unwritten typing dropped).
fn back_to_normal(cx: &mut Cx<'_>) {
    enter_normal(cx, true);
}

/// The current line and `count - 1` below it, clamped: `(first, last)`.
fn counted_lines(subs: &SubsNamespace, count: Option<u32>) -> Option<(usize, usize)> {
    let start = subs.current_sub()?;
    let count = count.unwrap_or(1).max(1) as usize;
    Some((start, subs.clamp_index(start.saturating_add(count - 1))))
}

#[derive(Default)]
struct SubDeleteLine;

command!(
    SubDeleteLine,
    AsEdit,
    "sub_delete_line",
    "delete the current subtitle (and count-1 below it)"
);

no_args!(SubDeleteLine);

impl Edit for SubDeleteLine {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, (): ()) -> CommandResult {
        let subs = &cx.document()?.subs;
        let Some((start, end)) = counted_lines(subs, count) else {
            return Ok(());
        };
        delete_lines(cx, start, end)
    }
}

/// Deletes subtitles `first..=last` into the register, linewise, and goes
/// on in normal mode on the one now at `first` (`dd`, `dj`).
pub(crate) fn delete_lines(cx: &mut Cx<'_>, first: usize, last: usize) -> CommandResult {
    let (document, editor, _) = cx.parts();
    let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
    let name = editor.register();
    let lines = &subs.lines()[first..=last];
    editor.registers.set_lines(name, WriteKind::Delete, lines);
    subs.delete_range(first, last);
    back_to_normal(cx);
    Ok(())
}

/// Yanks subtitles `first..=last` into the register, linewise; the cursor
/// goes to the first of them, as vim's `yk` (`yy`, `yj`).
pub(crate) fn yank_lines(cx: &mut Cx<'_>, first: usize, last: usize) -> CommandResult {
    let (document, editor, _) = cx.parts();
    let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
    let name = editor.register();
    let lines = &subs.lines()[first..=last];
    editor.registers.set_lines(name, WriteKind::Yank, lines);
    let count = last - first + 1;
    editor.flash(format!(
        "yanked {count} sub{}",
        if count == 1 { "" } else { "s" }
    ));
    if subs.current_sub() != Some(first) {
        subs.set_current(Some(first));
        back_to_normal(cx);
    }
    Ok(())
}

/// Changes subtitles `first..=last`, as vim's `cc` and `cj` change lines:
/// they go into the register linewise, the ones after `first` are
/// deleted, and insert mode starts on `first`'s field, emptied, its
/// timing kept.
pub(crate) fn change_lines(cx: &mut Cx<'_>, first: usize, last: usize) -> CommandResult {
    commit(cx)?;
    let (document, editor, _) = cx.parts();
    let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
    let name = editor.register();
    let lines = &subs.lines()[first..=last];
    editor.registers.set_lines(name, WriteKind::Delete, lines);
    if last > first {
        subs.delete_range(first + 1, last);
    }
    subs.set_current(Some(first));
    let field = editor.modal.normal_field;
    editor.modal.field_edit = FieldEdit::start(subs, field, true, CursorAt::End);
    editor.enter_text_insert_mode();
    Ok(())
}

#[derive(Default)]
struct SubChangeLine;

command!(
    SubChangeLine,
    AsEdit,
    "sub_change_line",
    "empty the current subtitle's field (and delete count-1 below it) and type into it, keeping its timing (vim's cc)"
);

no_args!(SubChangeLine);

impl Edit for SubChangeLine {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, (): ()) -> CommandResult {
        let subs = &cx.document()?.subs;
        let Some((start, end)) = counted_lines(subs, count) else {
            return Ok(());
        };
        change_lines(cx, start, end)
    }
}

#[derive(Default)]
struct SubYankLine;

command!(
    SubYankLine,
    AsEdit,
    "sub_yank_line",
    "yank the current subtitle (and count-1 below it)"
);

no_args!(SubYankLine);

impl Edit for SubYankLine {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, (): ()) -> CommandResult {
        let subs = &cx.document()?.subs;
        let Some((start, end)) = counted_lines(subs, count) else {
            return Ok(());
        };
        yank_lines(cx, start, end)
    }
}

#[derive(Default)]
struct SmartPaste;

command!(
    SmartPaste,
    AsEdit,
    "smart_paste",
    "put whole subtitles after or before the current one (a linewise register), or text into the field at the cursor (a charwise one)"
);

impl ParseArgs for SmartPaste {
    /// Whether it pastes before, and whether the cursor follows (`gp`).
    type Args<'a> = (bool, bool);

    fn parse(&self, argv: Argv<'_>) -> Result<(bool, bool), ArgError> {
        let (follow, words) = split_follow(argv);
        Ok((before_after(Argv::Strs(&words), true)?, follow))
    }
}

impl Edit for SmartPaste {
    /// A linewise register holds whole subtitles, which go in after (or
    /// before) the current one; a charwise one text, which goes into
    /// the field at the cursor and never makes a subtitle.
    fn run(
        &self,
        cx: &mut Cx<'_>,
        count: Option<u32>,
        (before, follow): (bool, bool),
    ) -> CommandResult {
        if cx.editor().register_content().is_empty() {
            let name = cx.editor().register().as_char();
            cx.editor_mut().flash(format!("register \"{name} is empty"));
            return Ok(());
        }
        if cx.editor().register_content().lines().is_none() || cx.document().is_err() {
            let side = if before { "--before" } else { "--after" };
            let flags: &[&str] = if follow { &[side, "--follow"] } else { &[side] };
            return cx.run("field_paste", count, Argv::Strs(flags));
        }
        commit(cx)?;
        let (document, editor, _) = cx.parts();
        let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
        let lines = editor.register_content().lines().unwrap_or_default();
        let index = subs
            .current_sub()
            .map_or(0, |current| current + usize::from(!before));
        let times = count.unwrap_or(1).max(1) as usize;
        if !lines.is_empty() {
            let pasted = lines.iter().cycle().take(lines.len() * times);
            subs.splice(index..index, pasted.map(|line| Arc::new(line.duplicate())));
            subs.selection = None;
            let landed = if follow {
                index + lines.len() * times
            } else {
                index
            };
            subs.set_current(Some(landed.min(subs.count() - 1)));
        }
        back_to_normal(cx);
        Ok(())
    }
}

/// The text for each of `count` subtitles, or why there isn't any:
/// yanked subtitles give their own texts; plain text goes whole onto one
/// subtitle, and onto several one line each.
fn texts_to_paste(clipboard: &Register, count: usize) -> Result<Vec<String>, String> {
    let texts: Vec<String> = match clipboard.lines() {
        Some(lines) => lines.iter().map(|line| line.text.clone()).collect(),
        None if clipboard.text().is_empty() => return Err("clipboard is empty".to_owned()),
        None if count == 1 => vec![clipboard.text().to_owned()],
        None => clipboard.text().split('\n').map(str::to_owned).collect(),
    };
    if texts.len() != count {
        return Err(format!(
            "clipboard has {} lines, {count} subs selected",
            texts.len()
        ));
    }
    Ok(texts)
}

#[derive(Default)]
struct SubPasteText;

command!(
    SubPasteText,
    AsEdit,
    "sub_paste_text",
    "replace the selected subtitles' text with the clipboard, one line each, keeping their timing; \
     the replaced subtitles go to the unnamed register (the visual_paste_swaps setting) unless --keep"
);

impl ParseArgs for SubPasteText {
    /// Whether the register stays as it was (`--keep`, vim's visual `P`).
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        match (argv.get(0), argv.len()) {
            (None, _) => Ok(false),
            (Some("--keep"), 1) => Ok(true),
            _ => Err(ArgError::Invalid("expected --keep or nothing".to_owned())),
        }
    }
}

impl Edit for SubPasteText {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, keep: bool) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let Some(document) = document else {
            return Ok(());
        };
        let subs = &mut document.subs;
        let indices = subs.target_indices();
        if indices.is_empty() {
            return Ok(());
        }
        let texts = match texts_to_paste(editor.register_content(), indices.len()) {
            Ok(texts) => texts,
            Err(message) => {
                editor.flash(message);
                return Ok(());
            }
        };
        if !keep && editor.settings.visual_paste_swaps {
            let lines = subs.lines();
            editor.registers.set_lines(
                RegisterName::Unnamed,
                WriteKind::Delete,
                indices.iter().map(|&index| &lines[index]),
            );
        }
        for (&index, text) in indices.iter().zip(texts) {
            subs.line_mut(index).text = text;
        }
        subs.selection = None;
        subs.set_current(Some(indices[0]));
        back_to_normal(cx);
        Ok(())
    }
}

#[derive(Default)]
struct OpenSub;

command!(
    OpenSub,
    AsEdit,
    "open_sub",
    "insert a blank subtitle below or above and start typing it"
);

impl ParseArgs for OpenSub {
    /// Whether it opens above.
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        before_after(argv, true)
    }
}

impl Edit for OpenSub {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, before: bool) -> CommandResult {
        commit(cx)?;
        let (document, editor, _) = cx.parts();
        let Some(document) = document else {
            return Ok(());
        };
        let subs = &mut document.subs;
        let mut line = SubtitleLine::default();
        let index = match subs.current_sub() {
            None => 0,
            Some(current) => {
                line.style.clone_from(&subs.line(current).style);
                current + usize::from(!before)
            }
        };
        let index = subs.insert_line(index, Some(line));
        subs.selection = None;
        subs.set_current(Some(index));
        editor.modal.normal_field = FieldName::Text;
        enter_normal(cx, true);
        cx.editor_mut().enter_text_insert_mode();
        Ok(())
    }
}

/// Vim's `J`: `right` without its leading blanks after `left`, one space
/// between unless either side is empty or `left` already ends in a
/// blank. Returns the joined text and the byte offset the cursor goes to
/// (the join point).
fn join(left: &str, right: &str) -> (String, usize) {
    let right = right.trim_start();
    if left.is_empty() || right.is_empty() || left.ends_with(char::is_whitespace) {
        let at = if right.is_empty() {
            left.char_indices().next_back().map_or(0, |(at, _)| at)
        } else {
            left.len()
        };
        return (format!("{left}{right}"), at);
    }
    (format!("{left} {right}"), left.len())
}

/// Every part joined as `J` would, breaks at the seams trimmed.
fn join_all(parts: &[&str]) -> String {
    parts.iter().fold(String::new(), |joined, part| {
        join(trim_breaks(&joined), trim_breaks(part)).0
    })
}

#[derive(Default)]
struct JoinLines;

command!(
    JoinLines,
    AsEdit,
    "join_lines",
    "join the next text line onto this one; on a subtitle's last line, merge the next subtitle into this one; --no-space joins as they are (vim's gJ)",
    usage("join_lines [--no-space]")
);

/// `--no-space` or nothing: whether the parts go together as they are,
/// as vim's `gJ`.
fn no_space(argv: Argv<'_>) -> Result<bool, ArgError> {
    match (argv.get(0), argv.len()) {
        (None, _) => Ok(false),
        (Some("--no-space"), 1) => Ok(true),
        _ => Err(ArgError::Invalid(
            "expected --no-space or nothing".to_owned(),
        )),
    }
}

impl ParseArgs for JoinLines {
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        no_space(argv)
    }
}

/// `gJ`'s join: `right` after `left` as it is, the cursor at the seam.
fn join_exact(left: &str, right: &str) -> (String, usize) {
    (format!("{left}{right}"), left.len())
}

impl Edit for JoinLines {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, exact: bool) -> CommandResult {
        let join = if exact { join_exact } else { join };
        for _ in 0..count.unwrap_or(1).max(1) {
            let current = cx
                .document()
                .ok()
                .and_then(|document| document.subs.current_sub());
            let Some(edit) = cx.editor_mut().modal.field_edit.as_mut() else {
                return Ok(());
            };
            let Some(current) = current else {
                return Ok(());
            };
            let (row, _) = edit.row_col(edit.cursor());
            if row + 1 < edit.line_count() {
                let mut rows = edit.lines().skip(row);
                let (upper, lower) = (
                    rows.next().unwrap_or_default(),
                    rows.next().unwrap_or_default(),
                );
                let (joined, at) = join(upper, lower);
                let start = edit.offset_for_row_col(row, 0);
                let end = edit.offset_for_row_col(row + 1, usize::MAX);
                edit.replace_range(start..end, &joined);
                edit.set_cursor(start + at);
                // written back at once, as each normal mode change is: a
                // move off the line would otherwise reopen it over the
                // join and lose it
                commit(cx)?;
                continue;
            }
            if current + 1 >= cx.document()?.subs.count() {
                return Ok(());
            }
            // merge the next subtitle in, as one undo step with this command
            commit(cx)?;
            let (document, editor, _) = cx.parts();
            let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
            let following = Arc::clone(&subs.lines()[current + 1]);
            let this = subs.line(current);
            let contents = this
                .view
                .is_some()
                .then(|| merged_contents([this, &*following], join_all));
            // no break left dangling at the seam
            let text = trim_breaks(&this.text);
            let offset = text.rfind('\n').map_or(0, |at| at + 1);
            let (joined, at) = join(&text[offset..], trim_breaks(&following.text));
            let text = format!("{}{joined}", &text[..offset]);
            let note = (contents.is_none() && !following.note.is_empty())
                .then(|| join_all(&[&this.note, &following.note]));
            let this = subs.line_mut(current);
            this.text = text;
            if let Some(contents) = contents {
                arrange_keeping_text(this, contents);
            } else if let Some(note) = note {
                this.note = note;
            }
            this.start_time_ms = this.start_time_ms.min(following.start_time_ms);
            this.end_time_ms = this.end_time_ms.max(following.end_time_ms);
            editor.modal.field_edit = None;
            subs.delete_range(current + 1, current + 1);
            subs.set_current(Some(current));
            back_to_normal(cx);
            if cx.editor().modal.normal_field == FieldName::Text
                && let Some(edit) = cx.editor_mut().modal.field_edit.as_mut()
            {
                edit.set_cursor(offset + at);
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct JoinSelection;

command!(
    JoinSelection,
    AsEdit,
    "join_selection",
    "join the selected text rows (text visual) or subtitles (line visual) into one, as vim's visual J; --no-space joins as they are (gJ)",
    usage("join_selection [--no-space]")
);

impl ParseArgs for JoinSelection {
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        no_space(argv)
    }
}

impl Edit for JoinSelection {
    /// As in vim, one row or line selected joins it with the next.
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, exact: bool) -> CommandResult {
        let editor = cx.editor_mut();
        if editor.modal.mode != VimMode::TextVisual {
            return join_selected_subs(cx, exact);
        }
        let Some(edit) = editor.modal.field_edit.as_mut() else {
            return Ok(());
        };
        let Some(range) = edit.selection() else {
            return Ok(());
        };
        let first = edit.row_col(range.start).0;
        let last = edit.row_col(range.end.saturating_sub(1).max(range.start)).0;
        edit.set_visual_anchor(None);
        edit.set_cursor(edit.offset_for_row_col(first, 0));
        editor.set_mode(VimMode::TextNormal);
        let joins = u32::try_from((last - first).max(1)).unwrap_or(u32::MAX);
        let flag: &[&str] = if exact { &["--no-space"] } else { &[] };
        cx.run("join_lines", Some(joins), Argv::Strs(flag))
    }
}

/// Line visual mode's `J`: the selected subtitles (the first to the last
/// selected) become one, their texts joined as `join` does, spanning the
/// first's start to the last's end; the selection is dropped.
fn join_selected_subs(cx: &mut Cx<'_>, exact: bool) -> CommandResult {
    let join = if exact { join_exact } else { join };
    let fold = |parts: &[&str]| {
        parts.iter().fold(String::new(), |joined, part| {
            join(trim_breaks(&joined), trim_breaks(part)).0
        })
    };
    let subs = &mut cx.document()?.subs;
    let Some(selection) = subs.selection.take() else {
        return Ok(());
    };
    let indices = selection.ordered_indices();
    let (first, last) = (indices[0], indices[indices.len() - 1]);
    let last = last.max(first + 1);
    if last < subs.count() {
        let lines = || (first..=last).map(|index| subs.line(index));
        let texts: Vec<&str> = lines().map(|line| line.text.as_str()).collect();
        let text = fold(&texts);
        let contents = merged_contents(lines(), fold);
        let mut merged = subs.line(first).duplicate();
        merged.start_time_ms = lines().map(|line| line.start_time_ms).min().unwrap_or(0);
        merged.end_time_ms = lines().map(|line| line.end_time_ms).max().unwrap_or(0);
        merged.text = text;
        arrange_keeping_text(&mut merged, contents);
        subs.splice(first..=last, [Arc::new(merged)]);
        subs.set_current(Some(first));
    }
    enter_normal(cx, false);
    Ok(())
}

#[derive(Default)]
struct VisualApply;

command!(
    VisualApply,
    AsEdit,
    "visual_apply",
    "apply a subtitle operator (delete, yank, merge) to the selection"
);

impl ParseArgs for VisualApply {
    type Args<'a> = &'a str;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<&'a str, ArgError> {
        match (argv.get(0), argv.len()) {
            (Some(operator @ ("sub_delete" | "sub_yank" | "sub_merge")), 1) => Ok(operator),
            (Some(other), 1) => Err(ArgError::Invalid(format!(
                "invalid choice: {other} (choose from sub_delete, sub_yank, sub_merge)"
            ))),
            _ => Err(ArgError::Invalid("expected one operator".to_owned())),
        }
    }
}

impl Edit for VisualApply {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, operator: &str) -> CommandResult {
        let selection = cx
            .document()
            .ok()
            .and_then(|document| document.subs.selection.clone());
        match selection {
            Some(selection) if operator == "sub_merge" => {
                // merge's doubled form only joins the next line: give it
                // the selection as a range instead
                let indices = selection.ordered_indices();
                let (low, high) = (indices[0], indices[indices.len() - 1]);
                cx.document()?.subs.set_current(Some(low));
                cx.run_on(operator, Span::To(high), None, Argv::NONE)?;
            }
            _ => cx.run(operator, None, Argv::NONE)?,
        }
        if let Ok(document) = cx.document() {
            document.subs.selection = None;
        }
        enter_normal(cx, false);
        Ok(())
    }
}

#[derive(Default)]
struct DeleteLineOrSub;

command!(
    DeleteLineOrSub,
    AsEdit,
    "delete_line_or_sub",
    "delete the current text line; on a subtitle with no text, delete the subtitle itself"
);

no_args!(DeleteLineOrSub);

impl Edit for DeleteLineOrSub {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, (): ()) -> CommandResult {
        let current = cx
            .document()
            .ok()
            .and_then(|document| document.subs.current_sub());
        let (Some(edit), Some(index)) = (cx.editor().modal.field_edit.as_ref(), current) else {
            return Ok(());
        };
        if !edit.buffer().is_empty() {
            return cx.run("delete_line", count, Argv::NONE);
        }
        // an empty subtitle: drop it, leaving the clipboard alone so a
        // yank survives clearing out blank lines
        let (document, _, _) = cx.parts();
        let subs = &mut document.ok_or(CommandError::NoDocument)?.subs;
        subs.delete_range(index, index);
        back_to_normal(cx);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::join;
    use crate::app_setup::load_bundled_keymap;
    use crate::cmd::Registry;
    use crate::cmd::testing::{ex, setup, texts};
    use crate::document::Selection;
    use crate::field_edit::FieldName;
    use crate::input::dispatch_key;
    use crate::session::Core;
    use crate::state::VimMode;

    fn editing(lines: usize) -> (Core, Registry) {
        let (mut core, registry) = setup(lines);
        let subs = &mut core.documents.active_mut().unwrap().document.subs;
        subs.line_mut(0).note = "a note".into();
        ex(&mut core, &registry, "start_field_edit text");
        (core, registry)
    }

    fn field(core: &Core) -> (FieldName, String, usize) {
        let edit = core.editor.modal.field_edit.as_ref().unwrap();
        (edit.field, edit.buffer().to_owned(), edit.cursor())
    }

    // switch_field
    #[test]
    fn switch_field_goes_between_text_and_note_keeping_the_mode() {
        let (mut core, registry) = editing(2);
        ex(&mut core, &registry, "switch_field");
        assert_eq!(field(&core), (FieldName::Note, "a note".into(), 0));
        assert_eq!(core.editor.modal.mode, VimMode::TextInsert);
        ex(&mut core, &registry, "switch_field --back");
        assert_eq!(field(&core), (FieldName::Text, "0".into(), 0));
        assert_eq!(core.editor.modal.mode, VimMode::TextInsert);
    }

    #[test]
    fn tab_and_shift_tab_switch_the_field_in_both_text_modes() {
        let (mut core, registry) = editing(1);
        core.editor.keymap = Arc::new(load_bundled_keymap(&registry).0);
        dispatch_key(&mut core, &registry, "<tab>").unwrap();
        assert_eq!(field(&core).0, FieldName::Note);
        dispatch_key(&mut core, &registry, "<esc>").unwrap();
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        dispatch_key(&mut core, &registry, "<s-tab>").unwrap();
        assert_eq!(field(&core).0, FieldName::Text);
    }

    #[test]
    fn switch_field_writes_back_what_was_typed() {
        let (mut core, registry) = editing(1);
        core.editor
            .modal
            .field_edit
            .as_mut()
            .unwrap()
            .insert_text("x");
        ex(&mut core, &registry, "switch_field");
        let subs = &core.documents.active().unwrap().document.subs;
        assert_eq!(subs.line(0).text, "0x");
    }

    #[test]
    fn switch_field_goes_on_through_every_language_shown() {
        let (mut core, registry) = setup(1);
        let document = &mut core.documents.active_mut().unwrap().document;
        let view = Arc::new(("en".to_owned(), "ja".to_owned()));
        document.languages = vec!["ja".into(), "pl".into(), "en".into()];
        document.view = Some(Arc::clone(&view));
        document.subs.line_mut(0).view = Some(view);
        ex(&mut core, &registry, "ref all");
        ex(&mut core, &registry, "start_field_edit text");
        let side = |core: &Core| {
            let document = &core.documents.active().unwrap().document;
            (field(core).0, document.view.as_ref().unwrap().1.clone())
        };
        // en is edited: on to note, then round to ja, pl and back to en
        ex(&mut core, &registry, "switch_field");
        assert_eq!(side(&core), (FieldName::Note, "note".into()));
        ex(&mut core, &registry, "switch_field");
        assert_eq!(side(&core), (FieldName::Note, "ja".into()));
        ex(&mut core, &registry, "switch_field");
        assert_eq!(side(&core), (FieldName::Note, "pl".into()));
        ex(&mut core, &registry, "switch_field");
        assert_eq!(side(&core).0, FieldName::Text);
        ex(&mut core, &registry, "switch_field --back");
        assert_eq!(side(&core), (FieldName::Note, "pl".into()));
    }

    #[test]
    fn switch_field_from_another_field_goes_back_to_the_text() {
        let (mut core, registry) = editing(1);
        ex(&mut core, &registry, "focus_field actor");
        assert_eq!(field(&core).0, FieldName::Actor);
        ex(&mut core, &registry, "switch_field");
        assert_eq!(field(&core).0, FieldName::Text);
    }

    #[test]
    fn focus_field_opens_an_edit_from_the_grid() {
        let (mut core, registry) = setup(2);
        ex(&mut core, &registry, "focus_field note");
        assert_eq!(field(&core).0, FieldName::Note);
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        assert!(core.editor.flash.is_none());
        ex(&mut core, &registry, "focus_field colour");
        assert!(core.editor.flash.is_some());
    }

    fn subs(core: &mut Core) -> &mut crate::document::SubsNamespace {
        &mut core.documents.active_mut().unwrap().document.subs
    }

    // yy, dd, p on whole subtitles
    #[test]
    fn line_yank_delete_and_smart_paste_move_whole_subtitles() {
        let (mut core, registry) = editing(4);
        let yank = registry.resolve("sub_yank_line").unwrap();
        crate::cmd::run(&mut core, &registry, yank, Some(2), crate::cmd::Argv::NONE).unwrap();
        assert_eq!(core.editor.flash.as_deref(), Some("yanked 2 subs"));
        ex(&mut core, &registry, "smart_paste --after");
        assert_eq!(texts(&core), ["0", "0", "1", "1", "2", "3"]);
        assert_eq!(subs(&mut core).current_sub(), Some(1));
        assert_eq!(field(&core), (FieldName::Text, "0".into(), 0));
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        ex(&mut core, &registry, "smart_paste");
        assert!(core.editor.flash.as_deref().unwrap().contains("required"));
        subs(&mut core).set_current(Some(5));
        ex(&mut core, &registry, "sub_delete_line");
        assert_eq!(texts(&core), ["0", "0", "1", "1", "2"]);
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        assert_eq!(field(&core).1, "2");
        ex(&mut core, &registry, "smart_paste --before");
        assert_eq!(texts(&core), ["0", "0", "1", "1", "3", "2"]);
    }

    #[test]
    fn smart_paste_of_text_pastes_into_the_field() {
        let (mut core, registry) = editing(2);
        core.editor.registers.set_unnamed("ab", false);
        ex(&mut core, &registry, "smart_paste --after");
        assert_eq!(field(&core).1, "0ab");
        assert_eq!(texts(&core), ["0ab", "1"]);
    }

    #[test]
    fn sub_paste_text_replaces_the_selected_texts_keeping_the_lines() {
        let (mut core, registry) = setup(3);
        ex(&mut core, &registry, "sub_paste_text");
        assert_eq!(core.editor.flash.as_deref(), Some("clipboard is empty"));
        core.editor.registers.set_unnamed("x\ny", false);
        subs(&mut core).selection = Some(Selection::range(1, 2));
        let id = subs(&mut core).line(1).id;
        ex(&mut core, &registry, "sub_paste_text");
        assert_eq!(texts(&core), ["0", "x", "y"]);
        assert_eq!(subs(&mut core).line(1).id, id);
        assert_eq!(subs(&mut core).current_sub(), Some(1));
        // the replaced subtitles went to the clipboard, as vim's p
        let unnamed = core.editor.registers.unnamed();
        let held: Vec<&str> = unnamed
            .lines()
            .unwrap()
            .iter()
            .map(|line| line.text.as_str())
            .collect();
        assert_eq!(held, ["1", "2"]);
        subs(&mut core).selection = Some(Selection::range(1, 2));
        ex(&mut core, &registry, "sub_paste_text --keep");
        assert_eq!(texts(&core), ["0", "1", "2"]);
        assert_eq!(core.editor.registers.unnamed().lines().unwrap().len(), 2);
        subs(&mut core).selection = Some(Selection::range(0, 2));
        ex(&mut core, &registry, "sub_paste_text");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("clipboard has 2 lines, 3 subs selected")
        );
    }

    #[test]
    fn open_sub_inserts_a_blank_line_and_types_into_it() {
        let (mut core, registry) = setup(2);
        subs(&mut core).line_mut(0).style = "Sign".into();
        ex(&mut core, &registry, "open_sub --after");
        assert_eq!(texts(&core), ["0", "", "1"]);
        assert_eq!(subs(&mut core).line(1).style.as_ref(), "Sign");
        assert_eq!(core.editor.modal.mode, VimMode::TextInsert);
        assert_eq!(field(&core), (FieldName::Text, String::new(), 0));
        assert_eq!(
            core.editor
                .modal
                .field_edit
                .as_ref()
                .unwrap()
                .subtitle_index,
            1
        );
    }

    #[test]
    fn join_lines_joins_rows_then_merges_the_next_subtitle() {
        let (mut core, registry) = setup(3);
        {
            let subs = subs(&mut core);
            subs.line_mut(0).text = "ab\n  cd".into();
            subs.line_mut(0).end_time_ms = 1000;
            subs.line_mut(1).text = "ef".into();
            subs.line_mut(1).note = "n".into();
            subs.line_mut(1).end_time_ms = 2000;
        }
        ex(&mut core, &registry, "start_field_edit text --normal");
        core.editor.modal.field_edit.as_mut().unwrap().set_cursor(0);
        ex(&mut core, &registry, "join_lines");
        assert_eq!(field(&core), (FieldName::Text, "ab cd".into(), 2));
        assert_eq!(texts(&core)[0], "ab cd");
        ex(&mut core, &registry, "join_lines");
        assert_eq!(texts(&core), ["ab cd ef", "2"]);
        assert_eq!(field(&core), (FieldName::Text, "ab cd ef".into(), 5));
        let line = subs(&mut core).line(0).clone();
        assert_eq!((line.note.as_str(), line.end_time_ms), ("n", 2000));
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
    }

    #[test]
    fn join_keeps_one_space_and_none_after_a_blank() {
        assert_eq!(join("ab", "  cd"), ("ab cd".to_owned(), 2));
        assert_eq!(join("ab ", "cd"), ("ab cd".to_owned(), 3));
        assert_eq!(join("ab", "  "), ("ab".to_owned(), 1));
        assert_eq!(join("", "cd"), ("cd".to_owned(), 0));
    }

    #[test]
    fn visual_apply_runs_the_operator_on_the_selection() {
        let (mut core, registry) = setup(5);
        subs(&mut core).selection = Some(Selection::range(1, 2));
        core.editor.set_mode(VimMode::Visual);
        ex(&mut core, &registry, "visual_apply sub_yank");
        assert_eq!(core.editor.flash.as_deref(), Some("yanked 2 subs"));
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        assert!(subs(&mut core).selection.is_none());
        subs(&mut core).selection = Some(Selection::range(0, 1));
        ex(&mut core, &registry, "visual_apply sub_delete");
        assert_eq!(texts(&core), ["2", "3", "4"]);
        ex(&mut core, &registry, "visual_apply sub_paste");
        assert!(
            core.editor
                .flash
                .as_deref()
                .unwrap()
                .contains("invalid choice")
        );
    }

    #[test]
    fn delete_line_or_sub_drops_an_empty_subtitle_keeping_the_clipboard() {
        let (mut core, registry) = setup(3);
        subs(&mut core).line_mut(0).text = "a\nb".into();
        subs(&mut core).line_mut(1).text = String::new();
        ex(&mut core, &registry, "start_field_edit text --normal");
        ex(&mut core, &registry, "delete_line_or_sub");
        assert_eq!(texts(&core), ["a", "", "2"]);
        assert_eq!(core.editor.registers.unnamed().text(), "b\n");
        subs(&mut core).set_current(Some(1));
        ex(&mut core, &registry, "start_field_edit text --normal");
        ex(&mut core, &registry, "delete_line_or_sub");
        assert_eq!(texts(&core), ["a", "2"]);
        assert_eq!(core.editor.registers.unnamed().text(), "b\n");
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        assert_eq!(field(&core), (FieldName::Text, "2".into(), 0));
    }

    #[test]
    fn the_edit_follows_the_line_timing_mode_moves_to() {
        let (mut core, registry) = setup(3);
        core.editor.keymap = Arc::new(load_bundled_keymap(&registry).0);
        ex(&mut core, &registry, "start_field_edit text --normal");
        for key in ["T", "j", "j"] {
            dispatch_key(&mut core, &registry, key).unwrap();
        }
        assert_eq!(core.editor.modal.mode, VimMode::Timing);
        let edit = core.editor.modal.field_edit.as_ref().unwrap();
        assert_eq!((edit.subtitle_index, edit.buffer()), (2, "2"));
        dispatch_key(&mut core, &registry, "<esc>").unwrap();
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
        assert_eq!(field(&core), (FieldName::Text, "2".into(), 0));
    }
}
