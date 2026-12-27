//! Port of bubblesub2/document/languages.py: multilingual documents, one
//! timeline, a text per language per line.
//!
//! A multilingual line keeps the language being edited in `text` and what
//! the side column shows -- another language, or the note -- in `note`, so
//! all the code that edits text and notes works unchanged; the other
//! texts wait in `texts`. Which is which is the line's `view`. Switching
//! language or side column rearranges every line ([`apply_view`]); since a
//! line says where its texts are, a line from elsewhere (undo, the
//! clipboard) is rearranged too ([`settle`]), and lines compare by
//! content, so rearranging is no edit.
//!
//! A line can also have a language-neutral text (under [`NEUTRAL`],
//! `"all"`): its text in every language that has none of its own, such as
//! the timed romaji of a song. Wherever a language is shown -- the grid
//! while editing it, the preview, its export -- a line shows its own text
//! in that language, else its neutral one. A line showing its neutral text
//! is laid out with `NEUTRAL` as its view's language, so editing it edits
//! the neutral text (the language's own text, if any, waits in `texts`,
//! unseen). Emptied, the neutral text is gone and the line shows the
//! language's own text again.
//!
//! Differences from Python: `merge_into(target, lines)` is split in two,
//! [`merged_contents`] (reads the lines, the target among them) and
//! [`arrange_keeping_text`] (writes the target), so merging a line with
//! its neighbours in place needs no clone; and `tail_fields` returns a
//! struct rather than a dict of overrides.

use crate::document::Document;
use std::sync::Arc;

use crate::document::subtitle::{Contents, SharedView, SubtitleLine, View};

pub const NOTE: &str = "note";
/// A line's text in every language without its own.
pub const NEUTRAL: &str = "all";
/// `Document::columns` for every language, in the document's order.
pub const ALL_COLUMNS: &str = "all";

/// Whether `text` holds the line's language-neutral text.
pub fn shows_neutral(line: &SubtitleLine) -> bool {
    line.view.as_ref().is_some_and(|view| view.0 == NEUTRAL)
}

/// How a line with `contents` is laid out while the document shows
/// `view`: for its neutral text unless the language edited has its own.
pub fn layout(view: &SharedView, contents: &Contents) -> SharedView {
    let (active, side) = &**view;
    let has = |key: &str| contents.get(key).is_some_and(|text| !text.is_empty());
    if has(NEUTRAL) && !has(active) {
        Arc::new((NEUTRAL.to_owned(), side.clone()))
    } else {
        Arc::clone(view)
    }
}

/// Puts `contents` (as [`SubtitleLine::contents`] gives them) into
/// `line`, laid out for `view` -- for its neutral text, if it shows that.
/// Takes the contents by value and moves the strings into the line.
pub fn arrange(line: &mut SubtitleLine, view: &SharedView, mut contents: Contents) {
    let view = layout(view, &contents);
    let (active, side) = &*view;
    line.text = contents.remove(active).unwrap_or_default();
    line.note = contents.remove(side).unwrap_or_default();
    // the map is sorted by key, as `texts` must be
    line.texts = contents
        .into_iter()
        .filter(|(key, value)| !value.is_empty() && !key.is_empty())
        .collect();
    line.view = Some(view);
}

/// `line`'s text in language `key` (or its note, for `"note"`); empty if
/// it has none. Borrows from the line instead of building its contents.
pub fn text_of<'a>(line: &'a SubtitleLine, key: &str) -> &'a str {
    line.text_in(key)
}

/// Whether `line`, laid out as it says, is laid out for `view` already
/// (see [`layout`]). Reads the line in place.
fn is_settled(line: &SubtitleLine, view: &View) -> bool {
    let (active, side) = view;
    let has = |key: &str| !line.text_in(key).is_empty();
    let wanted_active = if has(NEUTRAL) && !has(active) {
        NEUTRAL
    } else {
        active
    };
    line.view
        .as_ref()
        .is_some_and(|now| now.0 == wanted_active && now.1 == *side)
}

/// Moves a line's texts out into [`Contents`], leaving it empty.
fn take_contents(line: &mut SubtitleLine) -> Contents {
    let (active, side) = line
        .view
        .take()
        .map_or_default(|view| view.as_ref().clone());
    let mut found: Contents = line.texts.drain(..).collect();
    found.insert(active, std::mem::take(&mut line.text));
    found.insert(side, std::mem::take(&mut line.note));
    found.retain(|_, value| !value.is_empty());
    found
}

/// Lays out every line the way the document's view says: a line made
/// since (no view) is taken to be laid out that way already.
pub fn settle(document: &mut Document) {
    let Some(view) = document.view.as_ref() else {
        return;
    };
    let subs = &mut document.subs;
    for index in 0..subs.count() {
        // only lines that change are edited, so shared ones stay shared
        if is_settled(subs.line(index), view) {
            continue;
        }
        let line = subs.line_mut(index);
        if line.view.is_none() {
            line.view = Some(Arc::clone(view));
        }
        if !is_settled(line, view) {
            let contents = take_contents(line);
            arrange(line, view, contents);
        }
    }
}

pub fn apply_view(document: &mut Document, view: SharedView) {
    document.view = Some(view);
    settle(document);
}

/// The grid's columns, left to right, when it shows them all
/// (`Document::columns`): every language and the note (`all`), or what
/// was listed, the note only if it was. The language edited always has one
/// (first, if it wasn't listed); languages the document doesn't have are
/// left out.
pub fn column_keys(document: &Document) -> Option<Vec<&str>> {
    fn push<'a>(keys: &mut Vec<&'a str>, key: &'a str) {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let spec = document.columns.as_ref()?;
    let editing = &document.view.as_ref()?.0;
    let mut keys: Vec<&str> = Vec::new();
    if spec.len() == 1 && spec[0] == ALL_COLUMNS {
        document
            .languages
            .iter()
            .for_each(|language| push(&mut keys, language));
        push(&mut keys, NOTE);
    } else {
        spec.iter()
            .filter(|key| *key == NOTE || document.languages.contains(key))
            .for_each(|key| push(&mut keys, key));
    }
    if !keys.contains(&editing.as_str()) {
        keys.insert(0, editing);
    }
    Some(keys)
}

/// The side column `column_keys` starts on: the first column after the
/// language edited (wrapping around); the note if there's none.
pub fn first_side(document: &Document) -> &str {
    let keys = column_keys(document);
    let (Some(keys), Some(view)) = (keys, document.view.as_ref()) else {
        return NOTE;
    };
    if keys.len() < 2 {
        return NOTE;
    }
    let at = keys.iter().position(|key| *key == view.0).unwrap_or(0);
    keys[(at + 1) % keys.len()]
}

/// What a piece cut from a multilingual line by its karaoke leaves out:
/// only the language being edited goes on in every piece; the other
/// texts and the note stay with the first.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TailFields {
    pub note: String,
    pub texts: Vec<(String, String)>,
}

impl TailFields {
    pub fn apply_to(self, line: &mut SubtitleLine) {
        line.note = self.note;
        line.texts = self.texts;
    }
}

/// `None` for a single-language line: nothing to leave out.
pub fn tail_fields(line: &SubtitleLine) -> Option<TailFields> {
    line.view.as_ref().map(|_| TailFields::default())
}

/// `text` without the line breaks (`\N`) it starts or ends with.
pub fn trim_breaks(text: &str) -> &str {
    text.trim_matches('\n')
}

/// `parts` stacked a row each: their own leading and trailing breaks
/// trimmed, and the empty ones left out, so no row comes out blank.
pub fn join_rows(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|part| trim_breaks(part))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Each text of `lines` joined across them with `join`. Borrows the
/// texts; only the joined results are allocated.
pub fn merged_contents<'a>(
    lines: impl IntoIterator<Item = &'a SubtitleLine>,
    join: impl Fn(&[&str]) -> String,
) -> Contents {
    let mut parts: Vec<(&str, Vec<&str>)> = Vec::new();
    for line in lines {
        for (key, value) in line.entries() {
            match parts.iter_mut().find(|(name, _)| *name == key) {
                Some((_, values)) => values.push(value),
                None => parts.push((key, vec![value])),
            }
        }
    }
    parts
        .into_iter()
        .map(|(key, values)| (key.to_owned(), join(&values)))
        .collect()
}

/// Gives `target` (laid out as it is) the `merged` contents (see
/// [`merged_contents`]), except its `text`, which the caller sets. The
/// caller computes `merged` under shared borrows of the lines, target
/// among them, and applies it here under `&mut`: no clone, no aliasing.
pub fn arrange_keeping_text(target: &mut SubtitleLine, merged: Contents) {
    let Some(view) = target.view.clone() else {
        return;
    };
    let text = std::mem::take(&mut target.text);
    arrange(target, &view, merged);
    target.text = text;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(active: &str, side: &str) -> SharedView {
        Arc::new((active.to_owned(), side.to_owned()))
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    fn contents(pairs: &[(&str, &str)]) -> Contents {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn multilingual() -> Document {
        let mut document = Document {
            languages: strings(&["ja", "pl", "en"]),
            view: Some(view("en", "ja")),
            ..Document::default()
        };
        let mut line = SubtitleLine::default();
        arrange(
            &mut line,
            &view("en", "ja"),
            contents(&[
                ("ja", "mako"),
                ("pl", "po polsku"),
                ("en", "english"),
                ("note", "!"),
            ]),
        );
        document.subs.push(line);
        document
    }

    #[test]
    fn arrange_puts_the_view_in_text_and_note() {
        let document = multilingual();
        let line = document.subs.line(0);
        assert_eq!(
            (line.text.as_str(), line.note.as_str()),
            ("english", "mako")
        );
        assert_eq!(
            line.texts,
            [
                ("note".to_owned(), "!".to_owned()),
                ("pl".to_owned(), "po polsku".to_owned())
            ]
        );
        assert_eq!(line.view, Some(view("en", "ja")));
    }

    #[test]
    fn switching_view_rearranges_without_editing() {
        let mut document = multilingual();
        let before = document.subs.line(0).clone();
        apply_view(&mut document, view("pl", "note"));
        let line = document.subs.line(0);
        assert_eq!((line.text.as_str(), line.note.as_str()), ("po polsku", "!"));
        assert_eq!(*line, before);
        assert_eq!(text_of(line, "en"), "english");
        assert_eq!(text_of(line, "ja"), "mako");
        assert_eq!(text_of(line, "note"), "!");
        assert_eq!(text_of(line, "de"), "");
    }

    #[test]
    fn settle_adopts_new_lines_and_rearranges_foreign_ones() {
        let mut document = multilingual();
        document.subs.push(SubtitleLine::with_text("fresh"));
        let mut foreign = SubtitleLine::default();
        arrange(
            &mut foreign,
            &view("ja", "en"),
            contents(&[("ja", "j"), ("en", "e")]),
        );
        document.subs.push(foreign);
        settle(&mut document);
        assert_eq!(document.subs.line(1).view, Some(view("en", "ja")));
        assert_eq!(document.subs.line(1).text, "fresh");
        let line = document.subs.line(2);
        assert_eq!((line.text.as_str(), line.note.as_str()), ("e", "j"));
        assert_eq!(line.view, Some(view("en", "ja")));
    }

    #[test]
    fn settle_does_nothing_in_a_single_language_document() {
        let mut document = Document::default();
        document.subs.push(SubtitleLine::with_text("x"));
        settle(&mut document);
        assert_eq!(document.subs.line(0).view, None);
    }

    #[test]
    fn neutral_text_shows_unless_the_language_has_its_own() {
        let both = contents(&[("all", "romaji"), ("en", "english")]);
        assert_eq!(layout(&view("en", "note"), &both), view("en", "note"));
        let neutral_only = contents(&[("all", "romaji"), ("pl", "polski")]);
        assert_eq!(
            layout(&view("en", "note"), &neutral_only),
            view(NEUTRAL, "note")
        );

        let mut line = SubtitleLine::default();
        arrange(&mut line, &view("en", "note"), neutral_only);
        assert!(shows_neutral(&line));
        assert_eq!(line.text, "romaji");
        assert_eq!(line.texts, [("pl".to_owned(), "polski".to_owned())]);
        // emptying the neutral text brings the language's own back
        line.text.clear();
        let mut document = Document {
            view: Some(view("en", "note")),
            ..Document::default()
        };
        document.subs.push(line);
        settle(&mut document);
        assert!(!shows_neutral(document.subs.line(0)));
    }

    #[test]
    fn column_keys_table() {
        type Case<'a> = (
            Option<&'a [&'a str]>,
            (&'a str, &'a str),
            Option<&'a [&'a str]>,
        );
        let cases: [Case<'_>; 7] = [
            (None, ("en", "ja"), None),
            (
                Some(&["all"]),
                ("en", "note"),
                Some(&["ja", "pl", "en", "note"]),
            ),
            (Some(&["pl", "ja"]), ("en", "pl"), Some(&["en", "pl", "ja"])),
            (
                Some(&["en", "note", "ja"]),
                ("en", "note"),
                Some(&["en", "note", "ja"]),
            ),
            (Some(&["ja", "ja", "xx"]), ("en", "ja"), Some(&["en", "ja"])),
            (Some(&["ja"]), ("pl", "ja"), Some(&["pl", "ja"])),
            (Some(&[]), ("pl", "ja"), Some(&["pl"])),
        ];
        for (spec, (editing, side), expected) in cases {
            let mut document = multilingual();
            document.view = Some(view(editing, side));
            document.columns = spec.map(strings);
            let expected: Option<Vec<&str>> = expected.map(<[&str]>::to_vec);
            assert_eq!(column_keys(&document), expected, "{spec:?}");
        }
        let mut document = multilingual();
        document.columns = Some(strings(&["all"]));
        document.view = None;
        assert_eq!(column_keys(&document), None);
    }

    #[test]
    fn first_side_is_the_next_column_wrapping() {
        let mut document = multilingual();
        assert_eq!(first_side(&document), NOTE); // no columns
        document.columns = Some(strings(&["all"]));
        document.view = Some(view("en", "ja"));
        assert_eq!(first_side(&document), "note");
        document.view = Some(view("ja", "pl"));
        assert_eq!(first_side(&document), "pl");
        document.columns = Some(strings(&["note"]));
        document.view = Some(view("en", "note"));
        assert_eq!(first_side(&document), "note");
    }

    #[test]
    fn tail_fields_only_for_multilingual_lines() {
        assert_eq!(tail_fields(&SubtitleLine::default()), None);
        let document = multilingual();
        let mut piece = document.subs.line(0).clone();
        tail_fields(&piece).unwrap().apply_to(&mut piece);
        assert_eq!(piece.note, "");
        assert!(piece.texts.is_empty());
        assert_eq!(piece.text, "english");
    }

    #[test]
    fn rows_are_trimmed_and_blank_ones_dropped() {
        assert_eq!(trim_breaks("\nab\n\n"), "ab");
        assert_eq!(join_rows(&["\na\n", "", "\n", "b"]), "a\nb");
        assert_eq!(join_rows(&[]), "");
    }

    #[test]
    fn merging_joins_every_language_but_keeps_the_target_text() {
        let mut a = SubtitleLine::default();
        arrange(
            &mut a,
            &view("en", "ja"),
            contents(&[("en", "one"), ("ja", "ichi")]),
        );
        let mut b = SubtitleLine::default();
        arrange(
            &mut b,
            &view("en", "ja"),
            contents(&[("en", "two"), ("pl", "dwa")]),
        );
        let mut target = a.clone();
        target.text = "CALLER".into();
        arrange_keeping_text(&mut target, merged_contents([&a, &b], join_rows));
        assert_eq!(target.text, "CALLER");
        assert_eq!(target.note, "ichi");
        assert_eq!(target.texts, [("pl".to_owned(), "dwa".to_owned())]);

        let mut plain = SubtitleLine::with_text("keep");
        arrange_keeping_text(&mut plain, merged_contents([&a], join_rows));
        assert_eq!(plain, SubtitleLine::with_text("keep"));

        assert_eq!(
            merged_contents([&a, &b], join_rows),
            contents(&[("en", "one\ntwo"), ("ja", "ichi"), ("pl", "dwa")])
        );

        // merging a line with its neighbour in place, as the commands do
        let mut lines = vec![a, b];
        let merged = merged_contents(&lines, join_rows);
        arrange_keeping_text(&mut lines[0], merged);
        assert_eq!(lines[0].text, "one");
        assert_eq!(lines[0].note, "ichi");
        assert_eq!(lines[0].texts, [("pl".to_owned(), "dwa".to_owned())]);
    }
}
