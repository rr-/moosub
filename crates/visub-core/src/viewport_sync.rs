//! Keeps the grid's viewport on the current line: port of
//! `bubblesub2/events/viewport_sync.py`.
//!
//! Python subscribes to the active document and the `scrolloff` setting;
//! here the session's subscribers call [`sync`] for the same events, and a
//! frontend calls [`notify_resize`] when its grid's height changes.

use crate::document::languages::{column_keys, text_of};
use crate::document::{Document, SubtitleLine};
use crate::editor::Editor;

/// How many grid rows `line` takes: its text or note, or with `keys`
/// (every language shown) any of them, whichever has more lines.
pub fn line_units(line: &SubtitleLine, keys: Option<&[&str]>) -> usize {
    let rows = |text: &str| 1 + text.matches('\n').count();
    match keys {
        Some(keys) if !keys.is_empty() => keys
            .iter()
            .map(|key| rows(text_of(line, key)))
            .max()
            .unwrap_or(1),
        _ => rows(&line.text).max(rows(&line.note)),
    }
}

/// Scrolls the viewport so the current line, with `scrolloff` lines of
/// context, is shown and no room is wasted below the last line.
pub fn sync(editor: &mut Editor, document: &Document) {
    let subs = &document.subs;
    let Some(cursor) = subs.current_sub().filter(|&cursor| cursor < subs.count()) else {
        return;
    };
    let total = subs.count();
    let height = editor.viewport.height;
    let keys = column_keys(document);
    let units = |index: usize| line_units(subs.line(index), keys.as_deref());

    let scrolloff = usize::try_from(editor.settings.scrolloff).unwrap_or(0);
    let context = scrolloff.min(height.saturating_sub(1) / 2);
    let mut top = editor.viewport.top;
    // measured in grid rows, not lines: a multi-line subtitle takes more
    // room, and the cursor plus `context` lines below it must still fit
    if cursor < top + context {
        top = cursor.saturating_sub(context);
    }
    let last_needed = (total - 1).min(cursor + context);
    let mut used: usize = (top..=last_needed).map(units).sum();
    while top < cursor && used > height {
        used -= units(top);
        top += 1;
    }
    // no empty space below the last line while there is more above
    let mut tail: usize = (top..total).map(units).sum();
    while top > 0 && tail + units(top - 1) <= height {
        top -= 1;
        tail += units(top);
    }
    editor.set_viewport_top(top.min(total - 1));
}

/// The grid is now `height` rows tall. Does nothing when it was already:
/// a frontend reports this on every tick, and a sync each time would undo
/// the user's own scrolling.
pub fn notify_resize(editor: &mut Editor, document: Option<&Document>, height: usize) {
    let height = height.max(1);
    if height == editor.viewport.height {
        return;
    }
    editor.viewport.height = height;
    if let Some(document) = document {
        sync(editor, document);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::SubsNamespace;

    fn document(lines: usize) -> Document {
        let mut document = Document::new();
        document.subs = SubsNamespace::new(
            (0..lines)
                .map(|i| SubtitleLine::with_text(&format!("line {i}")))
                .collect(),
        );
        document
    }

    fn go(editor: &mut Editor, document: &mut Document, to: usize) {
        document.subs.set_current(Some(to));
        sync(editor, document);
    }

    #[test]
    fn the_defaults_are_a_top_of_zero_and_a_height_of_24() {
        let editor = Editor::default();
        assert_eq!((editor.viewport.top, editor.viewport.height), (0, 24));
    }

    #[test]
    fn a_resize_sets_the_height_at_least_one_and_syncs_only_a_change() {
        let document = document(20);
        let mut editor = Editor::default();
        notify_resize(&mut editor, Some(&document), 0);
        assert_eq!(editor.viewport.height, 1);
        notify_resize(&mut editor, Some(&document), 10);
        editor.viewport.top = 3;
        notify_resize(&mut editor, Some(&document), 10);
        assert_eq!(editor.viewport.top, 3, "the same height leaves it alone");
    }

    #[test]
    fn it_scrolls_down_when_the_cursor_leaves_the_bottom() {
        let mut document = document(20);
        let mut editor = Editor::default();
        editor.viewport.height = 5;
        editor.settings.edit(|s| s.scrolloff = 0);
        go(&mut editor, &mut document, 5);
        assert_eq!(editor.viewport.top, 1);
    }

    #[test]
    fn it_scrolls_up_when_the_cursor_leaves_the_top() {
        let mut document = document(20);
        let mut editor = Editor::default();
        editor.viewport.height = 5;
        editor.settings.edit(|s| s.scrolloff = 0);
        editor.viewport.top = 10;
        go(&mut editor, &mut document, 7);
        assert_eq!(editor.viewport.top, 7);
    }

    #[test]
    fn scrolloff_keeps_a_margin_on_both_sides() {
        let mut document = document(20);
        let mut editor = Editor::default();
        editor.viewport.height = 10;
        editor.settings.edit(|s| s.scrolloff = 2);
        go(&mut editor, &mut document, 7);
        assert_eq!(editor.viewport.top, 0);
        go(&mut editor, &mut document, 8);
        assert_eq!(editor.viewport.top, 1);
        editor.viewport.top = 5;
        go(&mut editor, &mut document, 4);
        assert_eq!(editor.viewport.top, 2);
    }

    #[test]
    fn the_margin_is_at_most_half_the_viewport() {
        let mut document = document(20);
        let mut editor = Editor::default();
        editor.viewport.height = 5;
        editor.settings.edit(|s| s.scrolloff = 99);
        go(&mut editor, &mut document, 10);
        assert_eq!(editor.viewport.top, 8, "two lines of context above");
    }

    #[test]
    fn no_room_is_left_empty_below_the_last_line() {
        let mut document = document(8);
        let mut editor = Editor::default();
        editor.viewport.height = 5;
        editor.viewport.top = 6;
        go(&mut editor, &mut document, 7);
        assert_eq!(editor.viewport.top, 3);
    }

    #[test]
    fn a_tall_line_takes_its_rows() {
        let mut document = document(6);
        document.subs.line_mut(1).text = "a\nb\nc".to_owned();
        let mut editor = Editor::default();
        editor.viewport.height = 4;
        editor.settings.edit(|s| s.scrolloff = 0);
        go(&mut editor, &mut document, 2);
        assert_eq!(editor.viewport.top, 1, "3 + 1 rows fit");
        go(&mut editor, &mut document, 3);
        assert_eq!(editor.viewport.top, 2, "line 1 is out of room");
    }

    #[test]
    fn no_current_line_changes_nothing() {
        let mut document = document(3);
        document.subs.set_current(None);
        let mut editor = Editor::default();
        editor.viewport.top = 2;
        sync(&mut editor, &document);
        assert_eq!(editor.viewport.top, 2);
    }
}
