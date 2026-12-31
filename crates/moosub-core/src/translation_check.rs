//! Checks across the languages of a multilingual document, and the
//! per-language counts `:stats` shows.
//!
//! [`Translation`] is a line checker the editor always has: in a document
//! with more than one language it reports a line with no text in the
//! language edited while another language has some (untranslated), one
//! whose text is the same as another language's (copied over, not
//! translated yet), and a line that has no text in some other language
//! while the line it was split from still holds all of it (`:split_sub`
//! cuts only the language edited). A line with a language-neutral text
//! counts as translated everywhere; comments are not checked.
//!
//! It reads the lines next to the one checked and the document's language
//! list, which only changes along with the language edited, so it stays
//! within the window [`Problems`](crate::problems::Problems) caches by.

use std::collections::BTreeMap;

use crate::document::languages::NEUTRAL;
use crate::document::{Document, LineKind, SubtitleLine};
use crate::problems::{LineChecker, LineContext, Problem};

/// The line checker; see the module docs.
#[derive(Debug, Default)]
pub struct Translation;

/// Whether a copied text is long enough to be worth reporting: names and
/// one-word exclamations ("Mako!") are often the same in two languages.
fn is_sentence(text: &str) -> bool {
    text.split_whitespace().count() >= 3
}

fn is_checked(line: &SubtitleLine) -> bool {
    line.kind == LineKind::Dialogue && line.text_in(NEUTRAL).is_empty()
}

impl LineChecker for Translation {
    fn check(&self, context: &LineContext<'_>, found: &mut Vec<Problem>) {
        let Some(document) = context.document else {
            return;
        };
        let Some(view) = document.view.as_ref() else {
            return;
        };
        if document.languages.len() < 2 {
            return;
        }
        let line = &context.lines[context.index];
        if !is_checked(line) {
            return;
        }
        let editing = view.0.as_str();
        let text = line.text_in(editing);
        let others = document.languages.iter().filter(|code| *code != editing);
        if text.trim().is_empty() {
            if let Some(source) = others
                .clone()
                .find(|code| !line.text_in(code).trim().is_empty())
            {
                found.push(Problem::new(
                    0,
                    0,
                    format!("untranslated: no {editing} text, {source} has one"),
                ));
            }
            return;
        }
        if is_sentence(text)
            && let Some(source) = others.clone().find(|code| line.text_in(code) == text)
        {
            found.push(Problem::new(
                0,
                text.len(),
                format!("same text as {source}"),
            ));
        }
        let Some(before) = context.index.checked_sub(1).map(|i| &context.lines[i]) else {
            return;
        };
        if !is_checked(before) || before.end_time_ms != line.start_time_ms {
            return;
        }
        for code in others {
            if line.text_in(code).is_empty() && !before.text_in(code).is_empty() {
                found.push(Problem::new(
                    0,
                    0,
                    format!("split: the line before still holds all of its {code} text"),
                ));
            }
        }
    }
}

/// How far one language of a document is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LanguageStats {
    pub language: String,
    /// Dialogue lines with text in this language (a neutral one counts).
    pub lines: usize,
    pub words: usize,
    pub chars: usize,
    /// Characters of its longest line, and which line (0-based).
    pub longest: Option<(usize, usize)>,
}

/// What `:stats` counts: the dialogue lines, their average duration in ms,
/// and each language's progress, in the document's order (the one
/// language of a single-language document is called `text`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentStats {
    pub dialogue: usize,
    pub average_ms: i64,
    pub languages: Vec<LanguageStats>,
}

/// Counts `document`'s dialogue lines and each language's share of them.
pub fn document_stats(document: &Document) -> DocumentStats {
    let languages: Vec<String> = if document.languages.is_empty() {
        vec![String::new()]
    } else {
        document.languages.clone()
    };
    let mut stats: BTreeMap<&str, LanguageStats> = BTreeMap::new();
    let mut dialogue = 0;
    let mut total_ms = 0;
    for (index, line) in document.subs.iter().enumerate() {
        if line.kind != LineKind::Dialogue {
            continue;
        }
        dialogue += 1;
        total_ms += line.end_time_ms - line.start_time_ms;
        for code in &languages {
            let own = if code.is_empty() {
                line.text.as_str()
            } else {
                line.text_in(code)
            };
            let text = if own.is_empty() && !code.is_empty() {
                line.text_in(NEUTRAL)
            } else {
                own
            };
            let entry = stats.entry(code).or_default();
            if text.trim().is_empty() {
                continue;
            }
            let chars = text.chars().filter(|c| !c.is_whitespace()).count();
            entry.lines += 1;
            entry.words += text.split_whitespace().count();
            entry.chars += chars;
            if entry.longest.is_none_or(|(most, _)| chars > most) {
                entry.longest = Some((chars, index));
            }
        }
    }
    DocumentStats {
        dialogue,
        average_ms: i64::try_from(dialogue)
            .ok()
            .and_then(|count| total_ms.checked_div(count))
            .unwrap_or(0),
        languages: languages
            .iter()
            .map(|code| LanguageStats {
                language: if code.is_empty() {
                    "text".to_owned()
                } else {
                    code.clone()
                },
                ..stats.remove(code.as_str()).unwrap_or_default()
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bsub_format::parse_bsub;
    use crate::problems::{Environment, Problems};

    const DOCUMENT: &str = "\
[Script Info]
Languages: ja, en
Editing: en
Side Column: ja

[Events]

0:00:00.000 0:00:02.000 Default
  ja: おはよう。
  en: Good morning.

0:00:02.000 0:00:04.000 Default
  ja: 今日は学校に行かない。

0:00:04.000 0:00:06.000 Default
  ja: Let's go to school.
  en: Let's go to school.

0:00:06.000 0:00:07.000 Default
  ja: 半分と半分。
  en: Half and

0:00:07.000 0:00:08.000 Default
  en: half.

0:00:09.000 0:00:10.000 Default
  ja: マコ！
  en: マコ！
";

    fn messages(document: &Document) -> Vec<(usize, String)> {
        let mut problems = Problems::new();
        let environment = Environment::of(document, "en");
        let lines = document.subs.lines();
        problems
            .line_problems(lines, 0..lines.len(), &environment)
            .into_iter()
            .flat_map(|(index, found)| {
                found
                    .iter()
                    .map(|problem| (index, problem.message.to_string()))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    #[test]
    fn finds_untranslated_copied_and_unsplit_lines() {
        let document = parse_bsub(DOCUMENT, None).unwrap();
        assert_eq!(
            messages(&document),
            [
                (1, "untranslated: no en text, ja has one".to_owned()),
                (2, "same text as ja".to_owned()),
                (
                    4,
                    "split: the line before still holds all of its ja text".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn a_single_language_document_has_none() {
        let mut document = parse_bsub(DOCUMENT, None).unwrap();
        document.languages.truncate(1);
        assert_eq!(messages(&document), []);
    }

    #[test]
    fn stats_count_each_language() {
        let document = parse_bsub(DOCUMENT, None).unwrap();
        let stats = document_stats(&document);
        assert_eq!((stats.dialogue, stats.average_ms), (6, 1500));
        let lines: Vec<(&str, usize)> = stats
            .languages
            .iter()
            .map(|language| (language.language.as_str(), language.lines))
            .collect();
        assert_eq!(lines, [("ja", 5), ("en", 5)]);
        let en = &stats.languages[1];
        assert_eq!((en.words, en.longest), (10, Some((16, 2))));
    }
}
