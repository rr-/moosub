//! Port of bubblesub2/burned.py: text that is already in the picture, and
//! so stays out of that language's subtitles.
//!
//! A document's Script Info says which actors' text is on screen in
//! which language (`Burned In ja: [series title], [karaoke]`), and a
//! line's `burned` field overrides it (`ja`, `ja, en`, or `-` for none).
//!
//! Differences from Python: no `lru_cache` of the parsed header. Python
//! parses it once per header because it asks for every visible line;
//! here [`is_burned_in`] reads the few `Burned In` keys in place and
//! allocates nothing, which is cheaper than hashing the header for a
//! cache key. [`header_languages`] and [`burned_languages`] still build
//! the sets, for callers that want to show them.

use std::collections::{BTreeMap, BTreeSet};

use crate::document::Document;
use crate::document::ordered_map::OrderedMap;
use crate::document::subtitle::SubtitleLine;

pub const HEADER_PREFIX: &str = "Burned In ";
pub const NONE: &str = "-";

/// The `Burned In LANGUAGE` keys with the language each names.
fn header_entries(script_info: &OrderedMap<String>) -> impl Iterator<Item = (&str, &str)> {
    script_info.iter().filter_map(|(key, value)| {
        let language = key.strip_prefix(HEADER_PREFIX)?.trim();
        (!language.is_empty()).then_some((language, value.as_str()))
    })
}

/// The languages each actor's text is on screen in.
pub fn header_languages(script_info: &OrderedMap<String>) -> BTreeMap<String, BTreeSet<String>> {
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (language, value) in header_entries(script_info) {
        for actor in value.split(',').map(str::trim).filter(|a| !a.is_empty()) {
            found
                .entry(actor.to_owned())
                .or_default()
                .insert(language.to_owned());
        }
    }
    found
}

/// A line's `burned` field: its languages, none (`-`), or `None` when it
/// is empty and the header decides.
pub fn parse_field(value: &str) -> Option<BTreeSet<&str>> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if value == NONE {
        return Some(BTreeSet::new());
    }
    Some(
        value
            .split(',')
            .map(str::trim)
            .filter(|code| !code.is_empty())
            .collect(),
    )
}

/// The languages `line`'s text is on screen in.
pub fn burned_languages(document: &Document, line: &SubtitleLine) -> BTreeSet<String> {
    if let Some(own) = parse_field(&line.extras().burned) {
        return own.into_iter().map(str::to_owned).collect();
    }
    header_languages(&document.script_info)
        .remove(&line.actor)
        .unwrap_or_default()
}

fn on_screen_in(document: &Document, line: &SubtitleLine, language: &str) -> bool {
    if language.is_empty() {
        return false;
    }
    let field = line.extras().burned.trim();
    if !field.is_empty() {
        return field != NONE && field.split(',').any(|code| code.trim() == language);
    }
    let actor = line.actor.as_str();
    !actor.is_empty()
        && header_entries(&document.script_info).any(|(lang, actors)| {
            lang == language && actors.split(',').any(|name| name.trim() == actor)
        })
}

/// Whether `line` stays out of `language`'s subtitles: it is on screen in
/// that language and has its own text in it.
pub fn is_burned_in(document: &Document, line: &SubtitleLine, language: &str) -> bool {
    on_screen_in(document, line, language) && !line.text_in(language).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn document() -> Document {
        let mut document = Document::new();
        document
            .script_info
            .insert("Burned In ja", "[series title], [karaoke]".to_owned());
        document
            .script_info
            .insert("Burned In en", "[english sign]".to_owned());
        document
            .script_info
            .insert("Burned In ", "[nobody]".to_owned());
        document
    }

    fn line(actor: &str, burned: &str) -> SubtitleLine {
        let mut line = SubtitleLine::with_text("text");
        // the same text in ja, en and as a note's view: any language has it
        line.texts = vec![("en".to_owned(), "text".to_owned())];
        line.view = Some(Arc::new(("ja".to_owned(), "note".to_owned())));
        actor.clone_into(&mut line.actor);
        if !burned.is_empty() {
            burned.clone_into(&mut line.extras_mut().burned);
        }
        line
    }

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_header_names_actors_by_language() {
        let found = header_languages(&document().script_info);
        let expected: BTreeMap<String, BTreeSet<String>> = [
            ("[series title]", &["ja"][..]),
            ("[karaoke]", &["ja"]),
            ("[english sign]", &["en"]),
        ]
        .into_iter()
        .map(|(actor, languages)| (actor.to_owned(), set(languages)))
        .collect();
        assert_eq!(found, expected);
    }

    #[test]
    fn burned_languages_table() {
        let document = document();
        let cases = [
            (line("[series title]", ""), &["ja"][..]),
            (line("[karaoke]", "-"), &[]),
            (line("Mako", ""), &[]),
            (line("Mako", "ja, en"), &["en", "ja"]),
            (line("[karaoke]", " , "), &[]),
        ];
        for (line, expected) in cases {
            assert_eq!(burned_languages(&document, &line), set(expected));
        }
    }

    #[test]
    fn is_burned_in_needs_the_text_in_that_language() {
        let document = document();
        let cases = [
            (line("[series title]", ""), "ja", true),
            (line("[series title]", ""), "en", false),
            (line("[karaoke]", "-"), "ja", false),
            (line("Mako", "ja"), "ja", true),
            (line("Mako", "ja, en"), "en", true),
            (line("", ""), "", false),
            (line("[nobody]", ""), "", false),
        ];
        for (line, language, expected) in cases {
            assert_eq!(
                is_burned_in(&document, &line, language),
                expected,
                "{line:?}"
            );
        }
        let mut empty = line("[series title]", "");
        empty.text.clear();
        assert!(!is_burned_in(&document, &empty, "ja"));
    }

    #[test]
    fn parse_field_table() {
        assert_eq!(parse_field(""), None);
        assert_eq!(parse_field("  "), None);
        assert_eq!(parse_field("-"), Some(BTreeSet::new()));
        assert_eq!(parse_field("ja, en,"), Some(["en", "ja"].into()));
    }
}
