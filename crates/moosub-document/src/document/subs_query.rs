//! Searching lines, and the small questions about "where am I" the commands
//! ask.
//!
//! Differences from Python:
//!
//! - Queries use the `regex` crate (a dependency worth having: writing a
//!   regex engine is not the job). It has no backreferences or
//!   look-around; a query using them is not valid there, so it falls
//!   back to a literal match, exactly as an invalid Python regex does.
//! - Spans are byte offsets into the field, not Python's code-point
//!   offsets, so they slice the `&str` directly. They agree for ASCII.
//! - Python's keyword flags (`text=True, note=False, ...`) are
//!   [`SearchOptions`]; its defaults are `SearchOptions::default()`.

use regex::{Regex, RegexBuilder};

use crate::document::namespace::SubsNamespace;
use crate::document::selection::Selection;
use crate::document::subtitle::SubtitleLine;

/// Compile a search query as a regex, case-insensitive unless it has an
/// upper-case letter (vim's `smartcase`). As in vim, `\c` anywhere in it
/// ignores case, `\C` matches case, `\V` makes all of it literal (but
/// for `\<` and `\>`), `\<` and `\>` are a word's start and end, and
/// `\v` makes a bare `<` and `>` those instead (the rest of the regex
/// syntax is very magic already). The last of `\v` and `\V` wins.
/// Falls back to a literal match if the query isn't valid regex syntax,
/// so a stray unescaped `(` or `[` doesn't just error out the search.
pub fn compile_query(query: &str) -> Regex {
    let parsed = Query::parse(query);
    let build = |pattern: &str| {
        RegexBuilder::new(pattern)
            .case_insensitive(parsed.ignore_case)
            .build()
            .ok()
    };
    if parsed.literal {
        build(&parsed.escaped)
    } else {
        build(&parsed.pattern).or_else(|| build(&parsed.escaped))
    }
    .expect("an escaped literal is always a valid pattern")
}

/// A `:s` pattern as a regex: read as a search query is, smartcase and
/// all, but an error rather than a literal when it isn't valid, and
/// `ignore_case`, when given (the `i` and `I` flags), wins over the case
/// the pattern asks for.
pub fn compile_pattern(pattern: &str, ignore_case: Option<bool>) -> Result<Regex, regex::Error> {
    let parsed = Query::parse(pattern);
    RegexBuilder::new(if parsed.literal {
        &parsed.escaped
    } else {
        &parsed.pattern
    })
    .case_insensitive(ignore_case.unwrap_or(parsed.ignore_case))
    .build()
}

/// A search query with its `\c`, `\C`, `\V` and `\v` taken out and its
/// `\<` and `\>` made the regex crate's: as a regex, and with all but
/// the word boundaries escaped, for `\V` and the fallback.
struct Query {
    pattern: String,
    escaped: String,
    ignore_case: bool,
    literal: bool,
}

impl Query {
    fn parse(query: &str) -> Self {
        fn text(pattern: &mut String, escaped: &mut String, typed: &str) {
            pattern.push_str(typed);
            escaped.push_str(&regex::escape(typed));
        }
        fn boundary(pattern: &mut String, escaped: &mut String, side: char) {
            let boundary = if side == '<' {
                r"\b{start}"
            } else {
                r"\b{end}"
            };
            pattern.push_str(boundary);
            escaped.push_str(boundary);
        }
        let mut pattern = String::with_capacity(query.len());
        let mut escaped = String::with_capacity(query.len());
        let (mut forced_case, mut upper) = (None, false);
        let (mut literal, mut very_magic) = (false, false);
        let mut chars = query.chars();
        while let Some(character) = chars.next() {
            if character != '\\' {
                upper |= character.is_uppercase();
                if very_magic && matches!(character, '<' | '>') {
                    boundary(&mut pattern, &mut escaped, character);
                } else {
                    text(
                        &mut pattern,
                        &mut escaped,
                        character.encode_utf8(&mut [0; 4]),
                    );
                }
                continue;
            }
            match chars.next() {
                Some('c') => forced_case = Some(true),
                Some('C') => forced_case = Some(false),
                Some('V') => (literal, very_magic) = (true, false),
                Some('v') => (literal, very_magic) = (false, true),
                // after `\v`, `\<` is a plain `<`, as in vim
                Some(side @ ('<' | '>')) if very_magic => {
                    text(&mut pattern, &mut escaped, side.encode_utf8(&mut [0; 4]));
                }
                Some(side @ ('<' | '>')) => boundary(&mut pattern, &mut escaped, side),
                // an escape's letter (`\S`, `\W`) is no upper-case text
                Some(other) => {
                    let mut typed = String::from('\\');
                    typed.push(other);
                    text(&mut pattern, &mut escaped, &typed);
                }
                None => text(&mut pattern, &mut escaped, "\\"),
            }
        }
        Self {
            pattern,
            escaped,
            ignore_case: forced_case.unwrap_or(!upper),
            literal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SearchField {
    Text,
    Note,
    Style,
    Actor,
}

impl SearchField {
    pub const ALL: [Self; 4] = [Self::Text, Self::Note, Self::Style, Self::Actor];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Note => "note",
            Self::Style => "style",
            Self::Actor => "actor",
        }
    }

    /// Where the field's column is on screen, left to right: style,
    /// actor, text, note. A search steps through a line's matches in
    /// this order.
    pub const fn column_rank(self) -> u8 {
        match self {
            Self::Style => 0,
            Self::Actor => 1,
            Self::Text => 2,
            Self::Note => 3,
        }
    }

    /// The field's text in `line`.
    pub fn of(self, line: &SubtitleLine) -> &str {
        match self {
            Self::Text => &line.text,
            Self::Note => &line.note,
            Self::Style => &line.style,
            Self::Actor => &line.actor,
        }
    }
}

/// Byte spans of the non-empty matches in one field.
pub type Spans = Vec<(usize, usize)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldMatch {
    pub field: SearchField,
    pub spans: Spans,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineMatch {
    pub index: usize,
    pub fields: Vec<FieldMatch>,
    /// Matches in the languages the line holds but the editor shows in
    /// neither `text` nor `note`, by language.
    pub languages: Vec<(String, Spans)>,
}

impl LineMatch {
    pub fn spans_for(&self, field: SearchField) -> &[(usize, usize)] {
        self.fields
            .iter()
            .find(|found| found.field == field)
            .map_or(&[], |found| &found.spans)
    }
}

/// Which of a line's languages a search looks in besides its fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Languages {
    #[default]
    None,
    /// Every one, shown or not.
    All,
    /// The one with this key (`ja`); where it is the text or the note,
    /// that field is searched.
    One(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent field toggles, one per search option"
)]
pub struct SearchOptions {
    pub text: bool,
    pub note: bool,
    pub style: bool,
    pub actor: bool,
    /// Search every field, whatever the flags above say.
    pub all_fields: bool,
    /// The languages searched as well.
    pub languages: Languages,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            text: true,
            note: false,
            style: false,
            actor: false,
            all_fields: false,
            languages: Languages::None,
        }
    }
}

impl SearchOptions {
    /// Only `field`.
    pub const fn only(field: SearchField) -> Self {
        Self {
            text: matches!(field, SearchField::Text),
            note: matches!(field, SearchField::Note),
            style: matches!(field, SearchField::Style),
            actor: matches!(field, SearchField::Actor),
            all_fields: false,
            languages: Languages::None,
        }
    }

    /// Only the language `key`.
    pub fn only_language(key: &str) -> Self {
        Self {
            languages: Languages::One(key.to_owned()),
            ..Self::only(SearchField::Style).without_fields()
        }
    }

    fn without_fields(mut self) -> Self {
        (self.text, self.note, self.style, self.actor) = (false, false, false, false);
        self
    }

    /// Every field.
    pub const ALL: Self = Self {
        text: true,
        note: true,
        style: true,
        actor: true,
        all_fields: true,
        languages: Languages::All,
    };

    /// What a search for a query with the column suffix `column` looks
    /// in: that column; else every one, languages included, with
    /// `all_columns` (the `search_all_columns` setting), else only
    /// `active`, the column being edited. A bare `@` flips the setting
    /// for that search.
    pub fn for_columns(column: Option<&Column>, all_columns: bool, active: SearchField) -> Self {
        match column {
            Some(Column::Field(field)) => Self::only(*field),
            Some(Column::Language(key)) => Self::only_language(key),
            Some(Column::Flip) if all_columns => Self::only(active),
            None if all_columns => Self::ALL,
            Some(Column::Flip) => Self::ALL,
            None => Self::only(active),
        }
    }

    /// Whether the search looks in `field`.
    pub const fn includes(&self, field: SearchField) -> bool {
        self.all_fields
            || match field {
                SearchField::Text => self.text,
                SearchField::Note => self.note,
                SearchField::Style => self.style,
                SearchField::Actor => self.actor,
            }
    }

    fn fields(&self) -> impl Iterator<Item = SearchField> {
        SearchField::ALL
            .into_iter()
            .filter(|&field| self.includes(field))
    }
}

/// A column a search is limited to, `@a` in `/foo/@a`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Column {
    Field(SearchField),
    /// A language by its key (`@ja`): the text, the note or another
    /// language, whichever it is in the line.
    Language(String),
    /// A bare `@`: `search_all_columns` flipped for this search, so the
    /// column being edited when it is on, every column when it is off.
    Flip,
}

/// Where the cursor lands from a match, as vim's search offsets: `/foo/e`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offset {
    /// `+N` and `-N`: that many subtitles on.
    Lines(i64),
    /// `sN`, `bN`: N characters from the match's start.
    Start(i64),
    /// `eN`: N characters from the match's last character.
    End(i64),
}

/// What a typed search says: the pattern, and after its closing slash
/// the column and the offset (`/foo/@a/e`, `?foo?@ja`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchSpec {
    pub pattern: String,
    pub column: Option<Column>,
    pub offset: Option<Offset>,
}

/// What a bad `@` names, for the error to say.
pub const COLUMN_HELP: &str = "@s style, @a actor, @t text, @n note, a language (@ja, @en), or @ alone to flip search_all_columns";

fn parse_offset(text: &str) -> Option<Offset> {
    let (kind, number) = match text.chars().next() {
        Some('e') => (Offset::End as fn(i64) -> Offset, &text[1..]),
        Some('s' | 'b') => (Offset::Start as fn(i64) -> Offset, &text[1..]),
        _ => (Offset::Lines as fn(i64) -> Offset, text),
    };
    let amount = match number {
        "" => 0,
        "+" => 1,
        "-" => -1,
        _ => number.parse::<i64>().ok()?,
    };
    Some(kind(amount))
}

/// Reads a typed search: its pattern up to the first `/` (`?` going up)
/// that is not escaped, as vim; then an optional column (`@a`), then an
/// optional offset, after another slash if there was a column. `\/`
/// is a literal slash. An unknown column or offset is an error saying
/// what is valid.
pub fn parse_search(query: &str, backward: bool) -> Result<SearchSpec, String> {
    let delimiter = if backward { '?' } else { '/' };
    let mut pattern = String::with_capacity(query.len());
    let mut chars = query.char_indices();
    let mut rest = "";
    while let Some((at, character)) = chars.next() {
        if character == delimiter {
            rest = &query[at + 1..];
            break;
        }
        if character != '\\' {
            pattern.push(character);
            continue;
        }
        match chars.next() {
            // a slash is no regex syntax; `\?` is a literal `?` there
            Some((_, '/')) if !backward => pattern.push('/'),
            Some((_, other)) => {
                pattern.push('\\');
                pattern.push(other);
            }
            None => pattern.push('\\'),
        }
    }
    let mut column = None;
    if let Some(after) = rest.strip_prefix('@') {
        let end = after
            .find(|character: char| !character.is_alphanumeric())
            .unwrap_or(after.len());
        let name = &after[..end];
        column = Some(match name {
            "s" => Column::Field(SearchField::Style),
            "a" => Column::Field(SearchField::Actor),
            "t" => Column::Field(SearchField::Text),
            "n" => Column::Field(SearchField::Note),
            "" => Column::Flip,
            _ if name.chars().count() >= 2 => Column::Language(name.to_owned()),
            _ => return Err(format!("unknown search column @{name}: use {COLUMN_HELP}")),
        });
        rest = after[end..]
            .strip_prefix(delimiter)
            .unwrap_or(&after[end..]);
    }
    let offset = if rest.is_empty() {
        None
    } else {
        Some(parse_offset(rest).ok_or_else(|| format!("invalid search offset: {rest}"))?)
    };
    Ok(SearchSpec {
        pattern,
        column,
        offset,
    })
}

/// The byte spans of the non-empty matches of `pattern` in `text`: what a
/// search highlights, for any text a frontend shows, not just a line's
/// own fields.
pub fn spans_in(pattern: &Regex, text: &str) -> Spans {
    let mut spans = Spans::new();
    extend_spans(pattern, text, &mut spans);
    spans
}

/// [`spans_in`] appending to `out`, for callers that reuse a buffer.
pub fn extend_spans(pattern: &Regex, text: &str, out: &mut Spans) {
    out.extend(
        pattern
            .find_iter(text)
            .filter(|found| found.end() > found.start())
            .map(|found| (found.start(), found.end())),
    );
}

/// The lines matching `query`, in order. `lines` is any run of lines: a
/// slice, or a document's [`SubsNamespace::iter`]. A match's index counts
/// from the first line given, not from the start of the document.
pub fn find_matches<'a>(
    lines: impl IntoIterator<Item = &'a SubtitleLine>,
    query: &str,
    options: &SearchOptions,
) -> Vec<LineMatch> {
    if query.is_empty() {
        return Vec::new();
    }
    find_matches_with(lines, &compile_query(query), options)
}

/// [`find_matches`] for a query already compiled with [`compile_query`]:
/// "next match" and incremental search compile once and search often.
pub fn find_matches_with<'a>(
    lines: impl IntoIterator<Item = &'a SubtitleLine>,
    pattern: &Regex,
    options: &SearchOptions,
) -> Vec<LineMatch> {
    let mut results = Vec::new();
    for (index, line) in lines.into_iter().enumerate() {
        let mut found: Vec<FieldMatch> = options
            .fields()
            .filter_map(|field| {
                let spans = spans_in(pattern, field.of(line));
                (!spans.is_empty()).then_some(FieldMatch { field, spans })
            })
            .collect();
        let mut languages = Vec::new();
        let (active, side) = line.active_and_side();
        let others = line
            .texts
            .iter()
            .filter(|(key, _)| key != active && key != side);
        match &options.languages {
            Languages::None => {}
            Languages::All => languages.extend(others.filter_map(|(key, text)| {
                let spans = spans_in(pattern, text);
                (!spans.is_empty()).then(|| (key.clone(), spans))
            })),
            Languages::One(wanted) => {
                let field = if wanted == active {
                    Some(SearchField::Text)
                } else if wanted == side {
                    Some(SearchField::Note)
                } else {
                    None
                };
                if let Some(field) = field {
                    let spans = spans_in(pattern, field.of(line));
                    if !spans.is_empty() && !found.iter().any(|m| m.field == field) {
                        found.push(FieldMatch { field, spans });
                    }
                } else if let Some((key, text)) = others.into_iter().find(|(key, _)| key == wanted)
                {
                    let spans = spans_in(pattern, text);
                    if !spans.is_empty() {
                        languages.push((key.clone(), spans));
                    }
                }
            }
        }
        if !found.is_empty() || !languages.is_empty() {
            results.push(LineMatch {
                index,
                fields: found,
                languages,
            });
        }
    }
    results
}

pub fn current_or_default(subs: &SubsNamespace) -> usize {
    subs.current_sub().unwrap_or(0)
}

pub fn resolved_selection_start(subs: &SubsNamespace) -> Option<usize> {
    subs.effective_range().map(|(start, _)| start)
}

/// Makes the current line a one-line selection if nothing is selected.
pub fn ensure_visual_selection(subs: &mut SubsNamespace) {
    let Some(current) = subs.current_sub() else {
        return;
    };
    if subs.is_empty() || subs.selection.is_some() {
        return;
    }
    subs.selection = Some(Selection::range(current, current));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, style: &str, actor: &str, note: &str) -> SubtitleLine {
        SubtitleLine {
            text: text.into(),
            style: style.into(),
            actor: actor.into(),
            note: note.into(),
            ..SubtitleLine::default()
        }
    }

    fn lines() -> Vec<SubtitleLine> {
        vec![
            line("hello world", "Default", "Alice", ""),
            line("foo bar", "Sign", "Bob", "hello note"),
            line("baz", "Default", "hello actor", ""),
        ]
    }

    fn indices(results: &[LineMatch]) -> Vec<usize> {
        results.iter().map(|found| found.index).collect()
    }

    #[test]
    fn defaults_to_text_only() {
        let results = find_matches(&lines(), "hello", &SearchOptions::default());
        assert_eq!(indices(&results), [0]);
    }

    #[test]
    fn respects_field_flags() {
        let on = SearchOptions::default();
        let cases = [
            (
                SearchOptions {
                    note: true,
                    ..on.clone()
                },
                vec![0, 1],
            ),
            (
                SearchOptions {
                    style: true,
                    ..on.clone()
                },
                vec![0],
            ),
            (
                SearchOptions {
                    actor: true,
                    ..on.clone()
                },
                vec![0, 2],
            ),
            (
                SearchOptions {
                    all_fields: true,
                    ..on
                },
                vec![0, 1, 2],
            ),
        ];
        for (options, expected) in cases {
            let results = find_matches(&lines(), "hello", &options);
            assert_eq!(indices(&results), expected, "{options:?}");
        }
    }

    #[test]
    fn no_fields_enabled_returns_nothing() {
        let options = SearchOptions {
            text: false,
            ..SearchOptions::default()
        };
        assert!(find_matches(&lines(), "hello", &options).is_empty());
    }

    #[test]
    fn reports_which_field_and_spans_matched() {
        let all = SearchOptions {
            all_fields: true,
            ..SearchOptions::default()
        };
        let results = find_matches(&lines(), "hello", &all);
        let by_index = |index: usize| results.iter().find(|found| found.index == index).unwrap();
        assert_eq!(by_index(0).spans_for(SearchField::Text), [(0, 5)]);
        assert!(by_index(0).spans_for(SearchField::Note).is_empty());
        assert_eq!(by_index(1).spans_for(SearchField::Note), [(0, 5)]);
        assert_eq!(by_index(2).spans_for(SearchField::Actor), [(0, 5)]);
    }

    #[test]
    fn collects_multiple_spans_in_one_field() {
        let lines = [SubtitleLine::with_text("line 2 and line 4")];
        let results = find_matches(&lines, r"line \d", &SearchOptions::default());
        assert_eq!(results[0].spans_for(SearchField::Text), [(0, 6), (11, 17)]);
    }

    #[test]
    fn a_compiled_query_is_searched_again_without_recompiling() {
        let pattern = compile_query("hello");
        let first = find_matches_with(&lines(), &pattern, &SearchOptions::default());
        let again = find_matches_with(&lines(), &pattern, &SearchOptions::default());
        assert!(!first.is_empty());
        assert_eq!(first, again);
        assert_eq!(
            first,
            find_matches(&lines(), "hello", &SearchOptions::default())
        );
    }

    #[test]
    fn empty_query_returns_nothing() {
        let all = SearchOptions {
            all_fields: true,
            ..SearchOptions::default()
        };
        assert!(find_matches(&lines(), "", &all).is_empty());
    }

    #[test]
    fn matching_ignores_case_and_skips_empty_matches() {
        let lines = [SubtitleLine::with_text("HeLLo")];
        let results = find_matches(&lines, "hello", &SearchOptions::default());
        assert_eq!(results.len(), 1);
        // `x*` matches the empty string everywhere: no span, no match
        assert!(find_matches(&lines, "x*", &SearchOptions::default()).is_empty());
    }

    fn spec(query: &str) -> (String, Option<Column>, Option<Offset>) {
        let found = parse_search(query, false).unwrap();
        (found.pattern, found.column, found.offset)
    }

    #[test]
    fn a_search_has_a_column_and_an_offset_after_its_slash() {
        let actor = Some(Column::Field(SearchField::Actor));
        assert_eq!(spec("foo"), ("foo".to_owned(), None, None));
        assert_eq!(spec("foo/"), ("foo".to_owned(), None, None));
        assert_eq!(spec("foo/@a"), ("foo".to_owned(), actor.clone(), None));
        assert_eq!(
            spec("foo/@a/e"),
            ("foo".to_owned(), actor, Some(Offset::End(0)))
        );
        assert_eq!(
            spec("foo/@ja/s-1"),
            (
                "foo".to_owned(),
                Some(Column::Language("ja".to_owned())),
                Some(Offset::Start(-1))
            )
        );
        assert_eq!(spec("foo/e+1").2, Some(Offset::End(1)));
        assert_eq!(spec("foo/b").2, Some(Offset::Start(0)));
        assert_eq!(spec("foo/+").2, Some(Offset::Lines(1)));
        assert_eq!(spec("foo/-2").2, Some(Offset::Lines(-2)));
        for (query, column) in [
            ("@s", SearchField::Style),
            ("@t", SearchField::Text),
            ("@n", SearchField::Note),
        ] {
            assert_eq!(spec(&format!("x/{query}")).1, Some(Column::Field(column)));
        }
    }

    #[test]
    fn a_bare_at_flips_search_all_columns() {
        assert_eq!(spec("foo/@").1, Some(Column::Flip));
        assert_eq!(
            spec("foo/@/e"),
            ("foo".to_owned(), Some(Column::Flip), Some(Offset::End(0)))
        );
        let flipped = |all_columns| {
            SearchOptions::for_columns(Some(&Column::Flip), all_columns, SearchField::Actor)
        };
        assert!(flipped(true).includes(SearchField::Actor));
        assert!(!flipped(true).includes(SearchField::Text));
        assert!(flipped(false).includes(SearchField::Actor));
        assert!(flipped(false).includes(SearchField::Text));
        assert!(flipped(false).includes(SearchField::Style));
    }

    #[test]
    fn an_escaped_slash_is_a_literal_one_and_going_up_the_delimiter_is_a_question_mark() {
        assert_eq!(spec(r"a\/b/e").0, "a/b");
        assert_eq!(spec("actor:mako").0, "actor:mako");
        let up = parse_search("a/b?@a", true).unwrap();
        assert_eq!(up.pattern, "a/b");
        assert_eq!(up.column, Some(Column::Field(SearchField::Actor)));
        assert_eq!(parse_search(r"a\?b?", true).unwrap().pattern, r"a\?b");
    }

    #[test]
    fn a_bad_column_or_offset_is_an_error_naming_what_is_valid() {
        let error = parse_search("foo/@x", false).unwrap_err();
        assert!(
            error.contains("@x") && error.contains("@a actor"),
            "{error}"
        );
        assert!(
            parse_search("foo/q", false)
                .unwrap_err()
                .contains("invalid search offset")
        );
    }

    #[test]
    fn a_language_column_searches_the_text_the_note_or_a_hidden_language() {
        let line = SubtitleLine {
            text: "ja hello".to_owned(),
            note: "en hello".to_owned(),
            texts: vec![("pl".to_owned(), "pl hello".to_owned())],
            view: Some(std::sync::Arc::new(("ja".to_owned(), "en".to_owned()))),
            ..SubtitleLine::default()
        };
        let lines = [line];
        let find = |options: SearchOptions| find_matches(&lines, "hello", &options);
        let ja = find(SearchOptions::only_language("ja"));
        assert_eq!(ja[0].spans_for(SearchField::Text), [(3, 8)]);
        assert!(ja[0].languages.is_empty());
        let en = find(SearchOptions::only_language("en"));
        assert_eq!(en[0].spans_for(SearchField::Note), [(3, 8)]);
        let pl = find(SearchOptions::only_language("pl"));
        assert_eq!(pl[0].languages, [("pl".to_owned(), vec![(3, 8)])]);
        assert!(pl[0].fields.is_empty());
        assert!(find(SearchOptions::only_language("de")).is_empty());
        let all = find(SearchOptions::ALL);
        assert_eq!((all[0].fields.len(), all[0].languages.len()), (2, 1));
        let shown = find(SearchOptions::only(SearchField::Text));
        assert!(shown[0].languages.is_empty());
    }

    #[test]
    fn case_is_ignored_unless_the_query_has_upper_case() {
        let lines = [
            SubtitleLine::with_text("Ashita"),
            SubtitleLine::with_text("ashita"),
        ];
        let cases: [(&str, &[usize]); 6] = [
            ("ashita", &[0, 1]),
            ("Ashita", &[0]),
            (r"Ashita\c", &[0, 1]),
            (r"\Cashita", &[1]),
            (r"\Sshita", &[0, 1]),
            (r"\VA.hita", &[]),
        ];
        for (query, expected) in cases {
            let results = find_matches(&lines, query, &SearchOptions::default());
            assert_eq!(indices(&results), expected, "{query}");
        }
    }

    #[test]
    fn word_boundaries_and_very_magic_are_vims() {
        let lines = [
            SubtitleLine::with_text("the other"),
            SubtitleLine::with_text("bathe"),
            SubtitleLine::with_text("a <b>"),
        ];
        let cases: [(&str, &[usize]); 7] = [
            (r"\<the\>", &[0]),
            (r"\<the", &[0]),
            (r"the\>", &[0, 1]),
            (r"\v<the>", &[0]),
            (r"\v\<b\>", &[2]),
            (r"\vthe|<b>", &[0, 1, 2]),
            (r"\V\<a\> <b>", &[2]),
        ];
        for (query, expected) in cases {
            let results = find_matches(&lines, query, &SearchOptions::default());
            assert_eq!(indices(&results), expected, "{query}");
        }
    }

    #[test]
    fn a_very_nomagic_query_is_literal() {
        let lines = [
            SubtitleLine::with_text("Wait... what"),
            SubtitleLine::with_text("Waits"),
        ];
        let results = find_matches(&lines, r"\V...", &SearchOptions::default());
        assert_eq!(indices(&results), [0]);
        assert_eq!(results[0].spans_for(SearchField::Text), [(4, 7)]);
    }

    #[test]
    fn invalid_regex_falls_back_to_a_literal() {
        let lines = [
            SubtitleLine::with_text("a (b c"),
            SubtitleLine::with_text("a b c"),
        ];
        let results = find_matches(&lines, "(b", &SearchOptions::default());
        assert_eq!(indices(&results), [0]);
        assert_eq!(results[0].spans_for(SearchField::Text), [(2, 4)]);
    }

    #[test]
    fn spans_are_byte_offsets() {
        let lines = [SubtitleLine::with_text("マコ mako")];
        let results = find_matches(&lines, "mako", &SearchOptions::default());
        assert_eq!(results[0].spans_for(SearchField::Text), [(7, 11)]);
    }

    #[test]
    fn field_names() {
        let names: Vec<_> = SearchField::ALL.iter().map(|field| field.name()).collect();
        assert_eq!(names, ["text", "note", "style", "actor"]);
    }

    fn subs(count: usize) -> SubsNamespace {
        SubsNamespace::new((0..count).map(|_| SubtitleLine::default()).collect())
    }

    #[test]
    fn position_helpers() {
        let mut empty = subs(0);
        assert_eq!(current_or_default(&empty), 0);
        assert_eq!(resolved_selection_start(&empty), None);
        ensure_visual_selection(&mut empty);
        assert!(empty.selection.is_none());

        let mut three = subs(3);
        three.goto(2);
        assert_eq!(current_or_default(&three), 2);
        assert_eq!(resolved_selection_start(&three), Some(2));
        ensure_visual_selection(&mut three);
        assert_eq!(three.selection.as_ref().unwrap().ordered_indices(), [2]);
        three.selection = Some(Selection::range(0, 1));
        ensure_visual_selection(&mut three); // an existing one stays
        assert_eq!(resolved_selection_start(&three), Some(0));
    }
}
