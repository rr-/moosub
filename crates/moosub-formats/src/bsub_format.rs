//! The .bsub format, a multilingual document, one timeline with a text per
//! language per line, as plain text people and LLMs can read and diff.
//!
//! `[Script Info]` and `[V4+ Styles]` are written as in ASS. Events are
//! blocks, a blank line apart: a header with the timing, style and actor,
//! then one indented line per language (and the note, the effect and the
//! other fields), hand breaks as `\N`. A line's text in every language
//! that has none of its own is its language-neutral text, under `all`. A
//! Comment line's header starts with `# `; a nonzero layer or margins go
//! after the actor (`| layer=1 margin_v=40`).
//!
//! The `[scripts]` section is kept as written (see `scripting`): it is
//! one of `extra_sections`, so it round-trips exactly and keeps its place
//! among the sections. It runs up to the next section header: a line of a
//! script can't be just `[Name]`, unindented (`ass::parse_ass`).
//!
//! Reading makes two passes over the events, the first to find the
//! languages and count the lines (borrowed keys only), the second to
//! build each line arranged for the view as it is read: no per-line map
//! of its texts. Writing streams straight from the document.
//!
//! Python's round trip normalizes: times cut to milliseconds and never
//! negative, `\r\n` to `\n`, a value loses one leading space only, floats
//! in styles are written as Python prints them, and an `[Events (ASS)]`
//! section carries the ASS event lines bsub does not understand.

use std::fmt::{self, Write};
use std::path::Path;
use std::sync::Arc;

use crate::ass::{
    DumpError, DumpOptions, ParseError, StyleInterner, dump_ass, parse_ass_lines, parse_timestamp,
    strip_bom, write_ass_head, write_other_sections,
};
use crate::includes::IncludeCache;
use moosub_document::burned::is_burned_in;
use moosub_document::document::Document;
use moosub_document::document::languages::{ALL_COLUMNS, NEUTRAL, NOTE, apply_view, first_side};
use moosub_document::document::subtitle::{LineKind, SharedView, SubtitleLine};
use moosub_text::lines::split_lines;

pub const SUFFIX: &str = ".bsub";
const LANGUAGES_KEY: &str = "Languages";
const EDITING_KEY: &str = "Editing";
const SIDE_KEY: &str = "Side Column";
/// Where the lines ASS's `[Events]` had but bsub doesn't understand are
/// kept.
const KEPT_EVENTS_SECTION: &str = "Events (ASS)";
const EFFECT: &str = "effect";
const POSTPROCESS: &str = "postprocess";
const BURNED: &str = "burned";
const INCLUDE: &str = "include";
const SNAP: &str = "snap";
const RESERVED: [&str; 6] = [NOTE, NEUTRAL, EFFECT, POSTPROCESS, INCLUDE, SNAP];
const INDENT: &str = "  ";

/// The extension documents are given from now on: the same format as
/// [`SUFFIX`].
pub const MOO_SUFFIX: &str = ".moo";

pub fn is_bsub_path(path: &Path) -> bool {
    let bytes = path.as_os_str().as_encoded_bytes();
    [SUFFIX, MOO_SUFFIX].iter().any(|suffix| {
        bytes.len() >= suffix.len()
            && bytes[bytes.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
    })
}

#[derive(Debug)]
pub enum BsubError {
    /// Only a multilingual document can be written as .bsub.
    NotMultilingual,
    Format(fmt::Error),
}

impl fmt::Display for BsubError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotMultilingual => out.write_str("not a multilingual document"),
            Self::Format(error) => write!(out, "{error}"),
        }
    }
}

impl std::error::Error for BsubError {}

impl From<fmt::Error> for BsubError {
    fn from(error: fmt::Error) -> Self {
        Self::Format(error)
    }
}

// ---- writing ------------------------------------------------------------

/// How a document's lines read as a .bsub: which language `text` is in,
/// what the note is called, and whether the lines' own `texts` and view
/// count (a single-language document written as .bsub has neither: see
/// [`write_bsub_single`]).
struct Shape<'a> {
    editing: &'a str,
    side: &'a str,
    languages: &'a [String],
    columns: Option<&'a [String]>,
    own_texts: bool,
}

/// `document` as .bsub into `out`, line by line, with no intermediate
/// strings but the few of its header.
pub fn write_bsub(out: &mut impl Write, document: &Document) -> Result<(), BsubError> {
    let view = document.view.as_ref().ok_or(BsubError::NotMultilingual)?;
    let shape = Shape {
        editing: &view.0,
        side: &view.1,
        languages: &document.languages,
        columns: document.columns.as_deref(),
        own_texts: true,
    };
    write_bsub_shaped(out, document, &shape)
}

/// A single-language `document` as the multilingual .bsub
/// [`make_multilingual`] would make of it, without making it: its texts
/// become the document's language (`Language` in Script Info, "en" if
/// none or "ja"), its notes the "ja" ones.
pub fn write_bsub_single(out: &mut impl Write, document: &Document) -> Result<(), BsubError> {
    let mut language = language_of(document);
    if language == "ja" {
        "en".clone_into(&mut language);
    }
    let languages = ["ja".to_owned(), language];
    let shape = Shape {
        editing: &languages[1],
        side: "ja",
        languages: &languages,
        columns: None,
        own_texts: false,
    };
    write_bsub_shaped(out, document, &shape)
}

fn write_bsub_shaped(
    out: &mut impl Write,
    document: &Document,
    shape: &Shape<'_>,
) -> Result<(), BsubError> {
    let languages = shape.languages.join(", ");
    let side = shape.columns.map(|columns| {
        let listed = columns.join(", ");
        // a list of one still has its comma, or it reads back as one side
        // column
        if columns.len() == 1 && columns[0] != ALL_COLUMNS {
            listed + ","
        } else {
            listed
        }
    });
    let side = side.as_deref().unwrap_or(shape.side);
    // the three keys keep their place if the document has them, else they
    // come last, as assigning to a dict does
    let overlay = [
        (LANGUAGES_KEY, languages.as_str()),
        (EDITING_KEY, shape.editing),
        (SIDE_KEY, side),
    ];
    let mut info: Vec<(&str, &str)> = Vec::with_capacity(document.script_info.len() + 3);
    for (key, value) in document.script_info.iter() {
        let value = overlay
            .iter()
            .find(|(k, _)| *k == key)
            .map_or(value.as_str(), |(_, v)| v);
        info.push((key, value));
    }
    for (key, value) in overlay {
        if document.script_info.get(key).is_none() {
            info.push((key, value));
        }
    }
    write_ass_head(out, document, info, &document.styles, false)?;
    write_other_sections(out, document, &[])?;
    let kept = document
        .extra_sections
        .get("Events")
        .map_or(&[][..], Vec::as_slice);
    if kept.iter().any(|line| !line.trim().is_empty()) {
        write!(out, "\n[{KEPT_EVENTS_SECTION}]\n")?;
        for line in kept {
            writeln!(out, "{line}")?;
        }
    }
    out.write_str("\n[Events]\n")?;
    for line in document.subs.iter() {
        out.write_char('\n')?;
        write_event(out, line, shape)?;
    }
    Ok(())
}

pub fn dump_bsub(document: &Document) -> Result<String, BsubError> {
    let mut out = String::new();
    write_bsub(&mut out, document)?;
    Ok(out)
}

pub fn write_bsub_time(out: &mut impl Write, total_ms: i64) -> fmt::Result {
    let total = total_ms.max(0);
    let (hours, rest) = (total / 3_600_000, total % 3_600_000);
    let (minutes, rest) = (rest / 60_000, rest % 60_000);
    write!(
        out,
        "{hours}:{minutes:02}:{:02}.{:03}",
        rest / 1000,
        rest % 1000
    )
}

fn write_field(out: &mut impl Write, key: &str, value: &str) -> fmt::Result {
    out.write_str(INDENT)?;
    out.write_str(key)?;
    out.write_str(": ")?;
    let mut parts = value.split('\n');
    out.write_str(parts.next().unwrap_or(""))?;
    for part in parts {
        out.write_str("\\N")?;
        out.write_str(part)?;
    }
    out.write_char('\n')
}

fn write_event(out: &mut impl Write, line: &SubtitleLine, shape: &Shape<'_>) -> fmt::Result {
    let languages = shape.languages;
    if line.kind == LineKind::Comment {
        out.write_str("# ")?;
    }
    write_bsub_time(out, line.start_time_ms)?;
    out.write_char(' ')?;
    write_bsub_time(out, line.end_time_ms)?;
    write!(out, " {}", line.style)?;
    let other_kind = !matches!(line.kind, LineKind::Dialogue | LineKind::Comment);
    let has_extras = line.layer != 0
        || line.margin_l != 0
        || line.margin_r != 0
        || line.margin_v != 0
        || other_kind;
    if !line.actor.is_empty() || has_extras {
        write!(out, " | {}", line.actor)?;
    }
    if has_extras {
        out.write_str(" |")?;
        for (name, value) in [
            ("layer", line.layer),
            ("margin_l", line.margin_l),
            ("margin_r", line.margin_r),
            ("margin_v", line.margin_v),
        ] {
            if value != 0 {
                write!(out, " {name}={value}")?;
            }
        }
        if other_kind {
            write!(out, " kind={}", line.kind.as_str())?;
        }
    }
    out.write_char('\n')?;

    // the neutral text, then the languages in the document's order, then
    // any other sorted; empty keys and the note aside
    let (texts, (active, side)) = if shape.own_texts {
        (line.texts.as_slice(), line.active_and_side())
    } else {
        (&[][..], (shape.editing, shape.side))
    };
    let entries = || {
        texts
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .chain([(active, line.text.as_str()), (side, line.note.as_str())])
            .filter(|(_, value)| !value.is_empty())
    };
    let find = |wanted: &str| entries().find(|(key, _)| *key == wanted).map(|(_, v)| v);
    for key in std::iter::once(NEUTRAL).chain(languages.iter().map(String::as_str)) {
        if let Some(value) = find(key)
            && !key.is_empty()
        {
            write_field(out, key, value)?;
        }
    }
    let listed = |key: &str| key == NEUTRAL || languages.iter().any(|l| l == key);
    let mut last: Option<&str> = None;
    loop {
        let next = entries()
            .filter(|(key, _)| !listed(key) && *key != NOTE && last.is_none_or(|l| *key > l))
            .min_by_key(|(key, _)| *key);
        let Some((key, value)) = next else { break };
        if !key.is_empty() {
            write_field(out, key, value)?;
        }
        last = Some(key);
    }
    if let Some(note) = find(NOTE) {
        write_field(out, NOTE, note)?;
    }
    let extras = line.extras();
    for (key, value) in [
        (EFFECT, &extras.effect),
        (POSTPROCESS, &extras.postprocess),
        (BURNED, &extras.burned),
        (INCLUDE, &extras.include),
        (SNAP, &extras.snap),
    ] {
        if !value.is_empty() {
            write_field(out, key, value)?;
        }
    }
    Ok(())
}

// ---- reading ------------------------------------------------------------

const FIELD_KEYS: [&str; 5] = [EFFECT, POSTPROCESS, BURNED, INCLUDE, SNAP];

/// An event line's key (before the first colon) and value (after it and
/// one optional space), or the whole line as the key.
fn split_field(raw: &str) -> (&str, &str) {
    let (key, value) = raw
        .trim_start()
        .split_once(':')
        .unwrap_or((raw.trim_start(), ""));
    (key, value.strip_prefix(' ').unwrap_or(value))
}

fn is_indented(raw: &str) -> bool {
    raw.chars().next().is_some_and(char::is_whitespace)
}

fn language_of(document: &Document) -> String {
    let code = document
        .script_info
        .get("Language")
        .map_or(String::new(), |c| c.trim().to_lowercase())
        .replace('-', "_");
    let first = code.split('_').next().unwrap_or("");
    if first.is_empty() {
        "en".to_owned()
    } else {
        first.to_owned()
    }
}

#[expect(clippy::too_many_lines, reason = "one pass over the file")]
pub fn parse_bsub(text: &str, source_path: Option<&Path>) -> Result<Document, ParseError> {
    let text = strip_bom(text);
    let mut lines = split_lines(text);
    let mut head = text;
    let mut events = "";
    while let Some(line) = lines.next() {
        if line.trim() == "[Events]" {
            // `line` borrows from `text`: its offset is where the head ends
            let at = line.as_ptr() as usize - text.as_ptr() as usize;
            head = &text[..at];
            events = lines.remainder();
            break;
        }
    }
    let mut document = parse_ass_lines(split_lines(head), source_path)?;
    document.subs.set_lines([]);
    if let Some(kept) = document.extra_sections.remove(KEPT_EVENTS_SECTION)
        && !kept.is_empty()
    {
        document.extra_sections.insert("Events", kept);
    }

    // first pass: the languages found, and how many lines there are
    let mut found: Vec<&str> = Vec::new();
    let mut count = 0;
    for raw in split_lines(events) {
        if raw.trim().is_empty() {
            continue;
        }
        if !is_indented(raw) {
            count += 1;
        } else if count > 0 {
            let (key, _) = split_field(raw);
            let trimmed = key.trim();
            if !FIELD_KEYS.contains(&key)
                && !RESERVED.contains(&trimmed)
                && !found.contains(&trimmed)
            {
                found.push(trimmed);
            }
        }
    }

    let info = &mut document.script_info;
    let listed: Vec<String> = info
        .get(LANGUAGES_KEY)
        .map_or("", String::as_str)
        .split(',')
        .map(str::trim)
        .filter(|l| !l.is_empty() && !RESERVED.contains(l))
        .map(str::to_owned)
        .collect();
    let mut languages = listed;
    for key in &found {
        if !languages.iter().any(|l| l == key) {
            languages.push((*key).to_owned());
        }
    }
    let editing = info
        .remove(EDITING_KEY)
        .unwrap_or_default()
        .trim()
        .to_owned();
    let side = info.remove(SIDE_KEY).unwrap_or_default().trim().to_owned();
    info.remove(LANGUAGES_KEY);
    if languages.is_empty() {
        languages.push(language_of(&document));
    }
    let (editing, mut side) = (editing, side);
    if side == ALL_COLUMNS || side.contains(',') {
        document.columns = Some(
            side.split(',')
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .map(str::to_owned)
                .collect(),
        );
        NOTE.clone_into(&mut side);
    }
    let mut editing = editing;
    if !languages.contains(&editing) {
        editing.clone_from(
            languages
                .iter()
                .find(|key| *key != "ja")
                .unwrap_or(&languages[0]),
        );
    }
    if side == editing || (!languages.contains(&side) && side != NOTE) {
        side = if languages.iter().any(|l| l == "ja") && editing != "ja" {
            "ja".to_owned()
        } else {
            NOTE.to_owned()
        };
    }
    document.languages = languages;
    let mut view: SharedView = Arc::new((editing, side));
    if document.columns.is_some() {
        document.view = Some(Arc::clone(&view));
        view = Arc::new((view.0.clone(), first_side(&document).to_owned()));
    }

    // second pass: the lines, laid out for the view as they are read
    let mut styles = StyleInterner::default();
    let mut neutral: Option<SharedView> = None;
    let mut fields: Vec<(&str, String)> = Vec::new();
    let mut pending: Option<SubtitleLine> = None;
    document.subs.reserve_exact(count);
    for raw in split_lines(events) {
        if raw.trim().is_empty() {
            continue;
        }
        if !is_indented(raw) {
            if let Some(mut line) = pending.take() {
                arrange_fields(&mut line, &view, &mut neutral, &mut fields);
                document.subs.push(line);
            }
            pending = Some(parse_header(raw, &mut styles)?);
            continue;
        }
        let Some(line) = pending.as_mut() else {
            continue;
        };
        let (key, value) = split_field(raw);
        let value = value.replace("\\N", "\n");
        match key {
            // an empty value of a hand-written file needs no extras box
            EFFECT | POSTPROCESS | BURNED | INCLUDE | SNAP
                if value.is_empty() && line.extras.is_none() => {}
            EFFECT => line.extras_mut().effect = value,
            POSTPROCESS => line.extras_mut().postprocess = value,
            BURNED => line.extras_mut().burned = value,
            INCLUDE => line.extras_mut().include = value,
            SNAP => line.extras_mut().snap = value,
            _ => {
                let key = key.trim();
                match fields.iter_mut().find(|(k, _)| *k == key) {
                    Some(slot) => slot.1 = value,
                    None => fields.push((key, value)),
                }
            }
        }
    }
    if let Some(mut line) = pending.take() {
        arrange_fields(&mut line, &view, &mut neutral, &mut fields);
        document.subs.push(line);
    }
    apply_view(&mut document, view);
    if !document.subs.is_empty() {
        document.subs.set_current(Some(0));
    }
    Ok(document)
}

/// Puts the texts in `fields` into `line`, laid out for `view` (for its
/// neutral text, if it has one and the edited language has none), and
/// empties `fields`.
fn arrange_fields(
    line: &mut SubtitleLine,
    view: &SharedView,
    neutral: &mut Option<SharedView>,
    fields: &mut Vec<(&str, String)>,
) {
    let has = |fields: &[(&str, String)], key: &str| {
        fields.iter().any(|(k, v)| *k == key && !v.is_empty())
    };
    let (active, side) = (&view.0, &view.1);
    let laid_out = if has(fields, NEUTRAL) && !has(fields, active) {
        Arc::clone(neutral.get_or_insert_with(|| Arc::new((NEUTRAL.to_owned(), side.clone()))))
    } else {
        Arc::clone(view)
    };
    let mut take = |key: &str| {
        fields
            .iter()
            .position(|(k, _)| *k == key)
            .map_or_default(|at| fields.swap_remove(at).1)
    };
    line.text = take(&laid_out.0);
    line.note = take(&laid_out.1);
    fields.retain(|(key, value)| !key.is_empty() && !value.is_empty());
    if !fields.is_empty() {
        fields.sort_by(|a, b| a.0.cmp(b.0));
        line.texts = fields.drain(..).map(|(k, v)| (k.to_owned(), v)).collect();
    }
    fields.clear();
    line.view = Some(laid_out);
}

fn parse_header<'a>(
    raw: &'a str,
    styles: &mut StyleInterner<'a>,
) -> Result<SubtitleLine, ParseError> {
    let mut kind = LineKind::Dialogue;
    let mut header = raw.trim();
    if let Some(rest) = header.strip_prefix('#') {
        kind = LineKind::Comment;
        header = rest.trim();
    }
    let mut parts = header.splitn(3, ' ');
    let (start, end, rest) = (
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
    );
    let (style, rest) = rest.split_once(" | ").unwrap_or((rest, ""));
    let (actor, extras) = rest.split_once(" | ").unwrap_or((rest, ""));
    let time = |value: &str| {
        parse_timestamp(value).ok_or_else(|| ParseError(format!("not a time: {value:?}")))
    };
    let style = style.trim();
    let mut line = SubtitleLine {
        kind,
        style: styles.intern(if style.is_empty() { "Default" } else { style }),
        actor: actor.to_owned(),
        start_time_ms: time(start)?,
        end_time_ms: time(end)?,
        ..SubtitleLine::default()
    };
    for extra in extras.split_whitespace() {
        let (name, value) = extra.split_once('=').unwrap_or((extra, ""));
        let number = |value: &str| -> Result<i32, ParseError> {
            if value.is_empty() {
                return Ok(0);
            }
            value
                .parse()
                .map_err(|_| ParseError(format!("not a number: {value:?}")))
        };
        match name {
            "kind" => line.kind = LineKind::from(value),
            "layer" => line.layer = number(value)?,
            "margin_l" => line.margin_l = number(value)?,
            "margin_r" => line.margin_r = number(value)?,
            "margin_v" => line.margin_v = number(value)?,
            _ => {}
        }
    }
    Ok(line)
}

// ---- conversions --------------------------------------------------------

/// Turns a single-language document into a multilingual one, in place:
/// its text becomes its language (Script Info's Language), and its notes,
/// where bsub has kept the Japanese, become Japanese; notes start empty.
pub fn make_multilingual(document: &mut Document) {
    if document.view.is_some() {
        return;
    }
    let mut language = language_of(document);
    if language == "ja" {
        "en".clone_into(&mut language);
    }
    let view: SharedView = Arc::new((language.clone(), "ja".to_owned()));
    document.languages = vec!["ja".to_owned(), language];
    for line in document.subs.iter_mut() {
        line.view = Some(Arc::clone(&view));
        line.texts.clear();
    }
    document.view = Some(view);
}

/// One language of a multilingual document as ASS: only its text (a line
/// without one: its language-neutral text), no notes, its own Language;
/// lines whose text the video already shows in it are left out. With
/// `options.scripts`, lines with a postprocess become their script's
/// events and the scripts themselves are left out.
pub fn export_ass(
    document: &Document,
    language: &str,
    includes: &mut IncludeCache,
    mut options: DumpOptions<'_>,
) -> Result<String, DumpError> {
    let plain = export_document(document, language);
    options.export = true;
    dump_ass(&plain, includes, options)
}

/// `document` as [`export_ass`] dumps it: a single-language copy, for
/// whoever dumps it with the scripts of their own.
pub fn export_document(document: &Document, language: &str) -> Document {
    let mut plain = Document {
        source_path: document.source_path.clone(),
        script_info: document.script_info.clone(),
        script_info_comments: document.script_info_comments.clone(),
        style_format: document.style_format.clone(),
        styles: document.styles.clone(),
        event_format: document.event_format.clone(),
        extra_sections: document.extra_sections.clone(),
        ..Document::default()
    };
    plain.script_info.insert("Language", language.to_owned());
    for line in document.subs.iter() {
        if is_burned_in(document, line, language) {
            continue;
        }
        let own = line.text_in(language);
        plain.subs.push(SubtitleLine {
            kind: line.kind.clone(),
            layer: line.layer,
            style: Arc::clone(&line.style),
            actor: line.actor.clone(),
            margin_l: line.margin_l,
            margin_r: line.margin_r,
            margin_v: line.margin_v,
            extras: line.extras.clone(),
            text: (if own.is_empty() {
                line.text_in(NEUTRAL)
            } else {
                own
            })
            .to_owned(),
            start_time_ms: line.start_time_ms,
            end_time_ms: line.end_time_ms,
            ..SubtitleLine::default()
        });
    }
    plain
}

pub fn valid_language(code: &str) -> bool {
    !code.is_empty()
        && !RESERVED.contains(&code)
        && code
            .chars()
            .filter(|c| *c != '_')
            .all(char::is_alphanumeric)
}
