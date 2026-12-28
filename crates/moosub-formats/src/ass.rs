//! Reading and writing ASS.
//!
//! Reading borrows from the input: lines, section names and values are
//! `&str` slices until the one string the document keeps is made, and a
//! scratch `Vec` of columns is reused for every event. Writing streams
//! into a [`fmt::Write`]; the general path ([`write_ass`]) only holds one
//! small record per shown line, and a document with no includes, scripts,
//! autobreak or export writes each line straight from the document.
//!
//! Round trip, as Python's: numbers are written the way Python prints
//! them (`Fontsize: 20` comes back as `20.0`, see `numbers::FloatText`),
//! times are cut to centiseconds, values lose surrounding blanks, soft
//! breaks (`\n`) become spaces, and `\r\n` or any other Python line
//! break ends a line.
//!
//! Hooks instead of what is not ported yet: the script runner is a
//! [`ScriptHost`], autobreak (libass) is an [`AutoBreaker`]. The
//! `[scripts]` section is kept verbatim in `extra_sections`.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::includes::{INCLUDE_KEY, IncludeCache, IncludeError};
use crate::scripts::{SECTION as SCRIPTS_SECTION, ScriptHost};
use moosub_document::burned::is_burned_in;
use moosub_document::document::ordered_map::OrderedMap;
use moosub_document::document::subtitle::{LineKind, SubtitleLine};
use moosub_document::document::{AssStyle, Document};
use moosub_text::lines::split_lines;
use moosub_text::numbers::{FloatText, parse_float_or_zero, parse_int_or_zero};

pub const DEFAULT_STYLE_FORMAT: [&str; 23] = [
    "Name",
    "Fontname",
    "Fontsize",
    "PrimaryColour",
    "SecondaryColour",
    "OutlineColour",
    "BackColour",
    "Bold",
    "Italic",
    "Underline",
    "StrikeOut",
    "ScaleX",
    "ScaleY",
    "Spacing",
    "Angle",
    "BorderStyle",
    "Outline",
    "Shadow",
    "Alignment",
    "MarginL",
    "MarginR",
    "MarginV",
    "Encoding",
];

pub const DEFAULT_EVENT_FORMAT: [&str; 10] = [
    "Layer", "Start", "End", "Style", "Name", "MarginL", "MarginR", "MarginV", "Effect", "Text",
];

/// A file that isn't ASS (or .bsub) at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub String);

impl fmt::Display for ParseError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.0)
    }
}

impl std::error::Error for ParseError {}

/// Autobreak, as `dump_ass` needs it, a group of lines at a time: the
/// writer says which lines it will ask about ([`Self::plan`]: the
/// document's own, or those an included file stands for, with the
/// document they are shown in), then asks about each.
pub trait AutoBreaker {
    /// Starts a group: `lines` are shown in `context` (its styles, `PlayRes`
    /// and language), and what is hand broken among them says how wide
    /// the group's lines may run. Includes are read through `includes`,
    /// the caller's cache.
    fn plan(
        &mut self,
        context: &Document,
        includes: &mut IncludeCache,
        lines: &mut dyn Iterator<Item = &SubtitleLine>,
    );

    /// `line`'s text with soft breaks put in, for a line of the group
    /// planned last; `None` when it stays as it is.
    fn soft_break(&mut self, context: &Document, line: &SubtitleLine) -> Option<String>;
}

#[derive(Debug)]
pub enum DumpError {
    Include(IncludeError),
    Format(fmt::Error),
}

impl fmt::Display for DumpError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Include(error) => write!(out, "{error}"),
            Self::Format(error) => write!(out, "{error}"),
        }
    }
}

impl std::error::Error for DumpError {}

impl From<fmt::Error> for DumpError {
    fn from(error: fmt::Error) -> Self {
        Self::Format(error)
    }
}

impl From<IncludeError> for DumpError {
    fn from(error: IncludeError) -> Self {
        Self::Include(error)
    }
}

// ---- colors -------------------------------------------------------------

/// `&HAABBGGRR` (or a truncated/short variant) as the 8 hex digits
/// `AABBGGRR`, zero-padded.
pub fn ass_color_digits(value: &str) -> String {
    let digits = value.strip_prefix("&H").unwrap_or(value);
    let digits = digits.strip_suffix('&').unwrap_or(digits);
    let padded = format!("{digits:0>8}");
    let chars: Vec<char> = padded.chars().collect();
    chars[chars.len() - 8..].iter().collect()
}

/// `&HAABBGGRR` as plain upper-case `RRGGBB`.
pub fn ass_color_to_rgb_hex(value: &str) -> String {
    let d = ass_color_digits(value);
    format!("{}{}{}", &d[6..8], &d[4..6], &d[2..4]).to_uppercase()
}

/// An alpha byte (0 is opaque) as opacity from 0.0 to 1.0.
pub fn ass_alpha_byte_to_opacity(alpha: u8) -> f64 {
    1.0 - f64::from(alpha) / 255.0
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 0..=255 before the cast"
)]
pub fn ass_opacity_to_alpha_byte(opacity: f64) -> u8 {
    // Python's round() is half to even
    ((1.0 - opacity) * 255.0)
        .round_ties_even()
        .clamp(0.0, 255.0) as u8
}

/// `&HAABBGGRR` as an opacity percentage, 0 to 100.
#[expect(
    clippy::cast_possible_truncation,
    reason = "an opacity percentage is within 0..=100"
)]
pub fn ass_color_opacity_percent(value: &str) -> i32 {
    let alpha = u8::from_str_radix(&ass_color_digits(value)[0..2], 16).unwrap_or(0);
    (ass_alpha_byte_to_opacity(alpha) * 100.0).round_ties_even() as i32
}

/// Plain `RRGGBB` (`#` allowed) or `RGB` shorthand and the colour's
/// previous `&HAABBGGRR` (for its alpha) as a new `&HAABBGGRR`.
pub fn rgb_hex_to_ass_color(rgb_hex: &str, previous: &str) -> Result<String, String> {
    let trimmed = rgb_hex.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    let hex: String = if hex.chars().count() == 3 {
        hex.chars().flat_map(|c| [c, c]).collect()
    } else {
        hex.to_owned()
    };
    if hex.chars().count() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("expected 3 or 6 hex digits, got {hex:?}"));
    }
    let alpha = &ass_color_digits(previous)[0..2];
    Ok(format!("&H{alpha}{}{}{}", &hex[4..6], &hex[2..4], &hex[0..2]).to_uppercase())
}

// ---- reading ------------------------------------------------------------

/// `H:MM:SS[.fff]` in milliseconds, with Python's `int()` leniency for
/// blanks; `None` where Python raises.
pub fn parse_timestamp(value: &str) -> Option<i64> {
    let mut parts = value.splitn(3, ':');
    let (hours, minutes, seconds) = (parts.next()?, parts.next()?, parts.next()?);
    let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    let mut total = (hours.trim().parse::<i64>().ok()? * 3600
        + minutes.trim().parse::<i64>().ok()? * 60
        + whole.trim().parse::<i64>().ok()?)
        * 1000;
    if !fraction.is_empty() {
        // the first three digits, right-padded with zeros
        let mut millis = 0;
        let mut digits = fraction.chars();
        for _ in 0..3 {
            let digit = digits.next().map_or(Some(0), |c| c.to_digit(10))?;
            millis = millis * 10 + i64::from(digit);
        }
        total += millis;
    }
    Some(total)
}

fn split_key_value(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once(':')?;
    Some((key.trim(), value.trim()))
}

/// `value` split at commas into exactly `expected` trimmed fields (the
/// last one keeps its commas), into `into`.
fn split_ass_values<'a>(value: &'a str, expected: usize, into: &mut Vec<&'a str>) {
    into.clear();
    if expected <= 1 {
        into.push(value.trim());
        return;
    }
    into.extend(value.splitn(expected, ',').map(str::trim));
    while into.len() < expected {
        into.push("");
    }
}

/// Where each event column is in the format, the last one when it is
/// named twice (Python builds a dict).
#[derive(Debug, Default, Clone, Copy)]
struct EventColumns {
    count: usize,
    layer: Option<usize>,
    start: Option<usize>,
    end: Option<usize>,
    style: Option<usize>,
    name: Option<usize>,
    margin_l: Option<usize>,
    margin_r: Option<usize>,
    margin_v: Option<usize>,
    effect: Option<usize>,
    text: Option<usize>,
}

impl EventColumns {
    fn of(format: &[String]) -> Self {
        let mut columns = Self {
            count: format.len(),
            ..Self::default()
        };
        for (at, name) in format.iter().enumerate() {
            let slot = match name.as_str() {
                "Layer" => &mut columns.layer,
                "Start" => &mut columns.start,
                "End" => &mut columns.end,
                "Style" => &mut columns.style,
                "Name" => &mut columns.name,
                "MarginL" => &mut columns.margin_l,
                "MarginR" => &mut columns.margin_r,
                "MarginV" => &mut columns.margin_v,
                "Effect" => &mut columns.effect,
                "Text" => &mut columns.text,
                _ => continue,
            };
            *slot = Some(at);
        }
        columns
    }
}

/// Style names are said once per line: one `Arc` per distinct name.
#[derive(Debug, Default)]
pub struct StyleInterner<'a> {
    known: HashMap<&'a str, Arc<str>>,
}

impl<'a> StyleInterner<'a> {
    pub fn intern(&mut self, name: &'a str) -> Arc<str> {
        if let Some(found) = self.known.get(name) {
            return Arc::clone(found);
        }
        let made: Arc<str> = Arc::from(name);
        self.known.insert(name, Arc::clone(&made));
        made
    }
}

struct Parser<'a> {
    document: Document,
    section: Option<&'a str>,
    columns: EventColumns,
    scratch: Vec<&'a str>,
    styles: StyleInterner<'a>,
}

pub fn parse_ass(text: &str, source_path: Option<&Path>) -> Result<Document, ParseError> {
    parse_ass_lines(split_lines(strip_bom(text)), source_path)
}

/// `text` without a leading byte order mark. Python's reader keeps it, so
/// a file saved with one (Aegisub on Windows does) loses its
/// `[Script Info]` to a nameless section; here it is dropped instead, and
/// saving never writes one.
pub fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// [`parse_ass`] over lines already split (what .bsub does with the part
/// of the file before `[Events]`).
pub fn parse_ass_lines<'a>(
    lines: impl Iterator<Item = &'a str>,
    source_path: Option<&Path>,
) -> Result<Document, ParseError> {
    let mut parser = Parser {
        document: Document {
            source_path: source_path.map(Path::to_path_buf),
            ..Document::default()
        },
        section: None,
        columns: EventColumns::default(),
        scratch: Vec::new(),
        styles: StyleInterner::default(),
    };
    for raw in lines {
        parser.line(raw)?;
    }
    let mut document = parser.document;
    trim_blank_edges(&mut document);
    if document.subs.current_sub().is_none() && !document.subs.is_empty() {
        document.subs.set_current(Some(0));
    }
    document.refresh_video_entries();
    Ok(document)
}

fn is_section_header(line: &str, raw: &str, section: Option<&str>) -> bool {
    if !(line.starts_with('[') && line.ends_with(']')) {
        return false;
    }
    if section != Some(SCRIPTS_SECTION) {
        return true;
    }
    // in the scripts, where Python could have a line like it, only an
    // unindented `[Name]` does
    raw.starts_with('[') && is_plain_section_name(line)
}

/// `\[[A-Za-z][\w +.-]*\]`, whole.
fn is_plain_section_name(line: &str) -> bool {
    let Some(inner) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) else {
        return false;
    };
    let mut chars = inner.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | ' ' | '+' | '.' | '-'))
}

impl<'a> Parser<'a> {
    fn push_extra(&mut self, raw: &str) {
        let key = self.section.unwrap_or("");
        self.document
            .extra_sections
            .get_or_insert_with(key, Vec::new)
            .push(raw.to_owned());
    }

    fn line(&mut self, raw: &'a str) -> Result<(), ParseError> {
        let line = raw.trim();
        if line.is_empty() {
            self.push_extra(raw);
            return Ok(());
        }
        if is_section_header(line, raw, self.section) {
            let name = &line[1..line.len() - 1];
            self.section = Some(name);
            self.document
                .extra_sections
                .get_or_insert_with(name, Vec::new);
            return Ok(());
        }
        match self.section {
            Some("Script Info") => self.script_info_line(raw),
            Some("V4+ Styles") => self.style_line(raw),
            Some("Events") => self.event_line(raw)?,
            _ => self.push_extra(raw),
        }
        Ok(())
    }

    fn script_info_line(&mut self, raw: &str) {
        let stripped = raw.trim();
        if stripped.starts_with(';') {
            self.document.script_info_comments.push(stripped.to_owned());
            return;
        }
        match split_key_value(stripped) {
            Some((key, value)) => {
                self.document.script_info.insert(key, value.to_owned());
            }
            None => self.push_extra(raw),
        }
    }

    fn style_line(&mut self, raw: &str) {
        let Some((key, value)) = split_key_value(raw.trim()) else {
            return self.push_extra(raw);
        };
        if key == "Format" {
            self.document.style_format = value.split(',').map(|p| p.trim().to_owned()).collect();
        } else if key != "Style" || self.document.style_format.is_empty() {
            self.push_extra(raw);
        } else {
            let style = style_from_values(&self.document.style_format, value);
            self.document.styles.push(style);
        }
    }

    fn event_line(&mut self, raw: &'a str) -> Result<(), ParseError> {
        let Some((key, value)) = split_key_value(raw.trim()) else {
            self.push_extra(raw);
            return Ok(());
        };
        if key == "Format" {
            self.document.event_format = value.split(',').map(|p| p.trim().to_owned()).collect();
            self.columns = EventColumns::of(&self.document.event_format);
            return Ok(());
        }
        if !matches!(key, "Dialogue" | "Comment") || self.document.event_format.is_empty() {
            self.push_extra(raw);
            return Ok(());
        }
        let columns = self.columns;
        split_ass_values(value, columns.count, &mut self.scratch);
        let field = |at: Option<usize>, default: &'a str| -> &'a str {
            at.and_then(|at| self.scratch.get(at).copied())
                .unwrap_or(default)
        };
        let raw_text = field(columns.text, "");
        let (time_start, time_end, text) = parse_time_tag(raw_text);
        let (text, note) = parse_note_tag(text);
        let timestamp = |tag: Option<i64>, at: Option<usize>| -> Result<i64, ParseError> {
            if let Some(ms) = tag {
                Ok(ms)
            } else {
                let value = field(at, "0:00:00.00");
                parse_timestamp(value).ok_or_else(|| ParseError(format!("not a time: {value:?}")))
            }
        };
        let start = timestamp(time_start, columns.start)?;
        let end = timestamp(time_end, columns.end)?;
        let mut line = SubtitleLine {
            kind: LineKind::from(key),
            layer: parse_int_or_zero(field(columns.layer, "0")),
            style: self.styles.intern(field(columns.style, "Default")),
            actor: field(columns.name, "").to_owned(),
            margin_l: parse_int_or_zero(field(columns.margin_l, "0")),
            margin_r: parse_int_or_zero(field(columns.margin_r, "0")),
            margin_v: parse_int_or_zero(field(columns.margin_v, "0")),
            note: note.map_or_default(unescape_note),
            text: unescape_text(text),
            start_time_ms: start,
            end_time_ms: end,
            ..SubtitleLine::default()
        };
        let effect = field(columns.effect, "");
        if !effect.is_empty() {
            effect.clone_into(&mut line.extras_mut().effect);
        }
        self.document.subs.push(line);
        Ok(())
    }
}

/// Drops the blank lines at either end of each section's kept lines: they
/// only separate sections, and the writer adds its own.
fn trim_blank_edges(document: &mut Document) {
    for kept in document.extra_sections.values_mut() {
        while kept.last().is_some_and(|l| l.trim().is_empty()) {
            kept.pop();
        }
        let blanks = kept.iter().take_while(|l| l.trim().is_empty()).count();
        kept.drain(..blanks);
    }
    if document.extra_sections.get("").is_some_and(Vec::is_empty) {
        document.extra_sections.remove("");
    }
}

/// The style in the first `Style:` line of `text`, as [`style_line`]
/// writes it or copied out of any ASS file.
pub fn parse_style_line(text: &str) -> Option<AssStyle> {
    split_lines(text).find_map(|raw| {
        let (key, value) = split_key_value(raw.trim())?;
        (key == "Style").then(|| {
            let format: Vec<String> = DEFAULT_STYLE_FORMAT
                .iter()
                .map(|c| (*c).to_owned())
                .collect();
            style_from_values(&format, value)
        })
    })
}

fn style_from_values(format: &[String], value: &str) -> AssStyle {
    let mut values = Vec::new();
    split_ass_values(value, format.len(), &mut values);
    let get = |column: &str, default: &'static str| -> String {
        format
            .iter()
            .rposition(|name| name == column)
            .and_then(|at| values.get(at))
            .map_or(default, |v| *v)
            .to_owned()
    };
    let int = |column: &str, default: &'static str| parse_int_or_zero(&get(column, default));
    let float = |column: &str, default: &'static str| parse_float_or_zero(&get(column, default));
    AssStyle {
        name: get("Name", "Default"),
        font_name: get("Fontname", "Arial"),
        font_size: float("Fontsize", "20"),
        primary_colour: get("PrimaryColour", "&H00FFFFFF"),
        secondary_colour: get("SecondaryColour", "&H000000FF"),
        outline_colour: get("OutlineColour", "&H00000000"),
        back_colour: get("BackColour", "&H00000000"),
        bold: int("Bold", "0"),
        italic: int("Italic", "0"),
        underline: int("Underline", "0"),
        strike_out: int("StrikeOut", "0"),
        scale_x: float("ScaleX", "100"),
        scale_y: float("ScaleY", "100"),
        spacing: float("Spacing", "0"),
        angle: float("Angle", "0"),
        border_style: int("BorderStyle", "1"),
        outline: float("Outline", "2"),
        shadow: float("Shadow", "2"),
        alignment: int("Alignment", "2"),
        margin_l: int("MarginL", "10"),
        margin_r: int("MarginR", "10"),
        margin_v: int("MarginV", "10"),
        encoding: int("Encoding", "1"),
    }
}

/// `{TIME:start,end}` at the start of `text`: its two numbers and the
/// rest.
fn parse_time_tag(text: &str) -> (Option<i64>, Option<i64>, &str) {
    let tagged = || -> Option<(i64, i64, &str)> {
        let inner = text.strip_prefix("{TIME:")?;
        let (start, rest) = inner.split_once(',')?;
        let (end, rest) = rest.split_once('}')?;
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        (digits(start) && digits(end)).then_some(())?;
        Some((start.parse().ok()?, end.parse().ok()?, rest))
    };
    tagged().map_or((None, None, text), |(s, e, rest)| (Some(s), Some(e), rest))
}

/// `{NOTE:...}` at the very end of `text`: the text before it and the
/// note's raw text.
fn parse_note_tag(text: &str) -> (&str, Option<&str>) {
    let Some(body) = text.strip_suffix('}') else {
        return (text, None);
    };
    // no `}` may sit inside the note, so it starts after the last one
    let from = body.rfind('}').map_or(0, |at| at + 1);
    match body[from..].find("{NOTE:") {
        Some(at) => {
            let start = from + at;
            (&text[..start], Some(&body[start + "{NOTE:".len()..]))
        }
        None => (text, None),
    }
}

/// `\N` is a hand break (a newline); `\n` is a soft one, which bsub
/// writes where it broke a line itself, and so takes back out.
fn unescape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        match rest.as_bytes().get(at + 1) {
            Some(b'N') => out.push('\n'),
            Some(b'n') => out.push(' '),
            _ => {
                out.push('\\');
                rest = &rest[at + 1..];
                continue;
            }
        }
        rest = &rest[at + 2..];
    }
    out.push_str(rest);
    out
}

/// libass ends a comment at the first `}` and runs any `\tag` inside
/// one, so a note keeps these characters percent-encoded.
fn write_escaped_note(out: &mut impl Write, note: &str) -> fmt::Result {
    for c in note.chars() {
        match c {
            '%' => out.write_str("%25")?,
            '\\' => out.write_str("%5C")?,
            '{' => out.write_str("%7B")?,
            '}' => out.write_str("%7D")?,
            '\n' => out.write_str("\\N")?,
            other => out.write_char(other)?,
        }
    }
    Ok(())
}

fn unescape_note(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text.replace("\\N", "\n");
    for (raw, escaped) in [("}", "%7D"), ("{", "%7B"), ("\\", "%5C"), ("%", "%25")] {
        rest = rest.replace(escaped, raw);
    }
    out.push_str(&rest);
    out
}

// ---- writing ------------------------------------------------------------

/// `text` with its newlines written as `\N`.
pub fn write_hand_breaks(out: &mut impl Write, text: &str) -> fmt::Result {
    let mut parts = text.split('\n');
    if let Some(first) = parts.next() {
        out.write_str(first)?;
    }
    for part in parts {
        out.write_str("\\N")?;
        out.write_str(part)?;
    }
    Ok(())
}

pub fn write_timestamp(out: &mut impl Write, total_ms: i64) -> fmt::Result {
    let total = total_ms.max(0);
    let (hours, rest) = (total / 3_600_000, total % 3_600_000);
    let (minutes, rest) = (rest / 60_000, rest % 60_000);
    write!(
        out,
        "{hours}:{minutes:02}:{:02}.{:02}",
        rest / 1000,
        (rest % 1000) / 10
    )
}

fn write_style_value(out: &mut impl Write, column: &str, style: &AssStyle) -> fmt::Result {
    match column {
        "Name" => out.write_str(&style.name),
        "Fontname" => out.write_str(&style.font_name),
        "Fontsize" => write!(out, "{}", FloatText(style.font_size)),
        "PrimaryColour" => out.write_str(&style.primary_colour),
        "SecondaryColour" => out.write_str(&style.secondary_colour),
        "OutlineColour" => out.write_str(&style.outline_colour),
        "BackColour" => out.write_str(&style.back_colour),
        "Bold" => write!(out, "{}", style.bold),
        "Italic" => write!(out, "{}", style.italic),
        "Underline" => write!(out, "{}", style.underline),
        "StrikeOut" => write!(out, "{}", style.strike_out),
        "ScaleX" => write!(out, "{}", FloatText(style.scale_x)),
        "ScaleY" => write!(out, "{}", FloatText(style.scale_y)),
        "Spacing" => write!(out, "{}", FloatText(style.spacing)),
        "Angle" => write!(out, "{}", FloatText(style.angle)),
        "BorderStyle" => write!(out, "{}", style.border_style),
        "Outline" => write!(out, "{}", FloatText(style.outline)),
        "Shadow" => write!(out, "{}", FloatText(style.shadow)),
        "Alignment" => write!(out, "{}", style.alignment),
        "MarginL" => write!(out, "{}", style.margin_l),
        "MarginR" => write!(out, "{}", style.margin_r),
        "MarginV" => write!(out, "{}", style.margin_v),
        "Encoding" => write!(out, "{}", style.encoding),
        _ => Ok(()),
    }
}

fn write_style_row<S: AsRef<str>>(
    out: &mut impl Write,
    format: &[S],
    style: &AssStyle,
) -> fmt::Result {
    out.write_str("Style: ")?;
    for (at, column) in format.iter().enumerate() {
        if at > 0 {
            out.write_char(',')?;
        }
        write_style_value(out, column.as_ref(), style)?;
    }
    Ok(())
}

/// `style` as a `Style:` line in the standard column order.
pub fn style_line(style: &AssStyle) -> String {
    let mut out = String::new();
    let _ = write_style_line(&mut out, style);
    out
}

/// [`style_line`] written into `out`, for a caller that reuses one
/// buffer across many styles (no newline after it).
pub fn write_style_line(out: &mut impl Write, style: &AssStyle) -> fmt::Result {
    write_style_row(out, &DEFAULT_STYLE_FORMAT, style)
}

fn write_format_row<S: AsRef<str>>(out: &mut impl Write, format: &[S]) -> fmt::Result {
    out.write_str("Format: ")?;
    for (at, column) in format.iter().enumerate() {
        if at > 0 {
            out.write_str(", ")?;
        }
        out.write_str(column.as_ref())?;
    }
    out.write_char('\n')
}

/// The `[Script Info]` (with `script_info` for its keys) and `[V4+ Styles]`
/// sections, a blank line between and none after. Without `empty_styles`,
/// a `[V4+ Styles]` with nothing in it is left out (bsub's: its styles
/// may all come from an include).
pub fn write_ass_head<'a>(
    out: &mut impl Write,
    document: &Document,
    script_info: impl IntoIterator<Item = (&'a str, &'a str)>,
    styles: &[AssStyle],
    empty_styles: bool,
) -> fmt::Result {
    out.write_str("[Script Info]\n")?;
    for (key, value) in script_info {
        writeln!(out, "{key}: {value}")?;
    }
    for comment in &document.script_info_comments {
        writeln!(out, "{comment}")?;
    }
    for line in document
        .extra_sections
        .get("Script Info")
        .into_iter()
        .flatten()
    {
        writeln!(out, "{line}")?;
    }
    let kept = document
        .extra_sections
        .get("V4+ Styles")
        .map_or(&[][..], Vec::as_slice);
    if !empty_styles && styles.is_empty() && !kept.iter().any(|l| !l.trim().is_empty()) {
        return Ok(());
    }
    out.write_str("\n[V4+ Styles]\n")?;
    if document.style_format.is_empty() {
        write_format_row(out, &DEFAULT_STYLE_FORMAT)?;
        for style in styles {
            write_style_row(out, &DEFAULT_STYLE_FORMAT, style)?;
            out.write_char('\n')?;
        }
    } else {
        write_format_row(out, &document.style_format)?;
        for style in styles {
            write_style_row(out, &document.style_format, style)?;
            out.write_char('\n')?;
        }
    }
    for line in kept {
        writeln!(out, "{line}")?;
    }
    Ok(())
}

/// The sections the document only keeps (fonts, other tools' data,
/// scripts) but `skipped`, each after a blank line.
pub fn write_other_sections(
    out: &mut impl Write,
    document: &Document,
    skipped: &[&str],
) -> fmt::Result {
    for (name, lines) in document.extra_sections.iter() {
        if matches!(name, "Script Info" | "V4+ Styles" | "Events") || skipped.contains(&name) {
            continue;
        }
        write!(out, "\n[{name}]\n")?;
        for line in lines {
            writeln!(out, "{line}")?;
        }
    }
    Ok(())
}

fn write_event_value(
    out: &mut impl Write,
    column: &str,
    line: &SubtitleLine,
    soft_text: Option<&str>,
    margins: Option<(i32, i32)>,
) -> fmt::Result {
    match column {
        "Start" => write_timestamp(out, line.start_time_ms),
        "End" => write_timestamp(out, line.end_time_ms),
        "Text" => {
            let text = soft_text.filter(|t| !t.is_empty()).unwrap_or(&line.text);
            write_hand_breaks(out, text)?;
            if !line.note.is_empty() {
                out.write_str("{NOTE:")?;
                write_escaped_note(out, &line.note)?;
                out.write_char('}')?;
            }
            Ok(())
        }
        "MarginL" | "MarginR" if margins.is_some() => {
            let (left, right) = margins.unwrap_or_default();
            write!(out, "{}", if column == "MarginR" { right } else { left })
        }
        "Layer" => write!(out, "{}", line.layer),
        "Style" => out.write_str(&line.style),
        "Name" => out.write_str(&line.actor),
        "MarginL" => write!(out, "{}", line.margin_l),
        "MarginR" => write!(out, "{}", line.margin_r),
        "MarginV" => write!(out, "{}", line.margin_v),
        "Effect" => out.write_str(&line.extras().effect),
        _ => Ok(()),
    }
}

impl fmt::Debug for DumpOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DumpOptions")
            .field("autobreak", &self.autobreak.is_some())
            .field("scripts", &self.scripts.is_some())
            .field("export", &self.export)
            .finish()
    }
}

/// What `dump_ass` does besides writing the document as it is.
#[derive(Default)]
pub struct DumpOptions<'a> {
    /// With autobreak, too-wide lines without a hand break get soft ones.
    pub autobreak: Option<&'a mut dyn AutoBreaker>,
    /// With scripts, it is ASS to show: lines with a postprocess become
    /// their script's events and the scripts themselves are left out.
    pub scripts: Option<&'a mut dyn ScriptHost>,
    /// For any player to show the same: soft breaks are hard ones,
    /// `WrapStyle` is always 2 and centred text's equal side margins are 0.
    pub export: bool,
}

/// Where a line to write is: the document's own, one an include stands
/// for, or one a script made. Indices, so an entry is 8 bytes and not a
/// copy of the line.
#[derive(Clone, Copy)]
enum LineRef {
    Own(u32),
    Included(u32),
    Expanded(u32),
}

/// An index into a list that holds fewer than 2^32 lines.
fn index32(at: usize) -> u32 {
    u32::try_from(at).expect("fewer than 2^32 lines")
}

/// The lines events refer to.
struct Lines<'a> {
    own: &'a [Arc<SubtitleLine>],
    included: Vec<SubtitleLine>,
    expanded: Vec<SubtitleLine>,
}

impl Lines<'_> {
    fn get(&self, line: LineRef) -> &SubtitleLine {
        match line {
            LineRef::Own(at) => &self.own[at as usize],
            LineRef::Included(at) => &self.included[at as usize],
            LineRef::Expanded(at) => &self.expanded[at as usize],
        }
    }
}

struct Event {
    line: LineRef,
    /// Index into the soft-broken texts.
    soft: Option<u32>,
    margins: Option<(i32, i32)>,
}

fn include_failed(
    scripts: &mut Option<&mut dyn ScriptHost>,
    error: IncludeError,
) -> Result<(), DumpError> {
    match scripts {
        None => Err(error.into()),
        Some(host) => {
            host.report(&format!("Include: {error}"));
            Ok(())
        }
    }
}

/// `document` as ASS into `out`.
#[expect(
    clippy::too_many_lines,
    reason = "one pass over the sections, in the order the format needs them"
)]
#[expect(
    clippy::similar_names,
    reason = "`includes` resolves, `included` is what it resolved"
)]
pub fn write_ass(
    out: &mut impl Write,
    document: &Document,
    includes: &mut IncludeCache,
    options: DumpOptions<'_>,
) -> Result<(), DumpError> {
    let DumpOptions {
        autobreak,
        mut scripts,
        export,
    } = options;
    // borrowed until something changes them
    let merged = if document.script_info.get(INCLUDE_KEY).is_some() {
        includes
            .script_info_of(document)
            .and_then(|info| Ok((Cow::Owned(info), Cow::Owned(includes.styles_of(document)?))))
    } else {
        Ok((
            Cow::Borrowed(&document.script_info),
            Cow::Borrowed(document.styles.as_slice()),
        ))
    };
    let (mut script_info, mut styles) = match merged {
        Ok(found) => found,
        Err(error) => {
            include_failed(&mut scripts, error)?;
            (
                Cow::Borrowed(&document.script_info),
                Cow::Borrowed(document.styles.as_slice()),
            )
        }
    };
    let language: Option<&str> = document
        .view
        .as_ref()
        .map(|view| view.0.as_str())
        .or_else(|| document.script_info.get("Language").map(String::as_str));

    let skipped: &[&str] = if scripts.is_some() {
        &[SCRIPTS_SECTION]
    } else {
        &[]
    };
    let hidden_by_view = |line: &SubtitleLine| {
        document
            .view
            .as_ref()
            .is_some_and(|view| is_burned_in(document, line, &view.0))
    };
    // nothing to include, expand, break or export: each line goes to the
    // output as it is, with nothing held per line
    if autobreak.is_none()
        && !export
        && document.subs.iter().all(|line| {
            line.extras().include.is_empty()
                && (scripts.is_none() || line.extras().postprocess.is_empty())
        })
    {
        let rows = document
            .subs
            .iter()
            .filter(|line| !hidden_by_view(line))
            .map(|line| (line, None, None));
        return write_document(out, document, &script_info, &styles, skipped, rows);
    }

    // the lines to show: the document's own, and each placeholder's
    // included ones (kept here, with the context of the file they're from)
    // what a script or autobreak runs in, one per included file
    let with_contexts = scripts.is_some() || autobreak.is_some();
    let mut contexts: Vec<Document> = Vec::new();
    let mut context_of: HashMap<PathBuf, usize> = HashMap::new();
    let mut included: Vec<SubtitleLine> = Vec::new();
    let mut included_owner: Vec<usize> = Vec::new();
    let mut events: Vec<Event> = Vec::with_capacity(document.subs.count());
    for (index, line) in document.subs.iter().enumerate() {
        if line.extras().include.is_empty() {
            if !hidden_by_view(line) {
                events.push(Event {
                    line: LineRef::Own(index32(index)),
                    soft: None,
                    margins: None,
                });
            }
            continue;
        }
        let shown = includes
            .inclusion(document, line, language)
            .and_then(|inc| {
                if let Some(&owner) = context_of.get(&inc.path) {
                    Ok((inc, owner))
                } else {
                    contexts.push(if with_contexts {
                        includes.script_document(document, &inc.path)?
                    } else {
                        // only its styles are shown
                        Document {
                            styles: includes.included_styles(document, &inc.path)?,
                            ..Document::default()
                        }
                    });
                    context_of.insert(inc.path.clone(), contexts.len() - 1);
                    Ok((inc, contexts.len() - 1))
                }
            });
        match shown {
            Ok((inc, owner)) => {
                let Some(source) = includes.get(&inc.path) else {
                    continue;
                };
                for (line, at) in inc.lines.into_iter().zip(inc.sources) {
                    let hidden = language.is_some_and(|l| {
                        !l.is_empty() && is_burned_in(source, source.subs.line(at), l)
                    });
                    if !hidden {
                        events.push(Event {
                            line: LineRef::Included(index32(included.len())),
                            soft: None,
                            margins: None,
                        });
                        included.push(line);
                        included_owner.push(owner);
                    }
                }
            }
            Err(error) => include_failed(&mut scripts, error)?,
        }
    }
    let mut used = vec![false; contexts.len()];
    for &owner in &included_owner {
        if !std::mem::replace(&mut used[owner], true) {
            for style in &contexts[owner].styles {
                if !styles.iter().any(|s| s.name == style.name) {
                    styles.to_mut().push(style.clone());
                }
            }
        }
    }

    // the soft-broken texts, the document's own lines as the document
    // breaks them, included ones in the context of their file
    let mut softs: Vec<String> = Vec::new();
    if let Some(breaker) = autobreak {
        breaker.plan(document, includes, &mut document.subs.iter());
        for event in &mut events {
            if let LineRef::Own(at) = event.line
                && let Some(text) = breaker.soft_break(document, document.subs.line(at as usize))
            {
                event.soft = Some(index32(softs.len()));
                softs.push(text);
            }
        }
        for (owner, context) in contexts.iter_mut().enumerate().filter(|(at, _)| used[*at]) {
            if let Some(language) = language.filter(|l| !l.is_empty()) {
                context.script_info.insert("Language", language.to_owned());
            }
            let mut lines = included
                .iter()
                .zip(&included_owner)
                .filter(|(_, at)| **at == owner)
                .map(|(line, _)| line);
            breaker.plan(context, includes, &mut lines);
            for event in &mut events {
                if let LineRef::Included(at) = event.line
                    && included_owner[at as usize] == owner
                    && let Some(text) = breaker.soft_break(context, &included[at as usize])
                {
                    event.soft = Some(index32(softs.len()));
                    softs.push(text);
                }
            }
        }
    }
    if !softs.is_empty() || export {
        // soft breaks only break with this wrap style
        script_info.to_mut().insert("WrapStyle", "2".to_owned());
    }

    // lines with a postprocess become what their script makes of them
    let mut expanded: Vec<SubtitleLine> = Vec::new();
    if let Some(host) = scripts {
        let pick = |line: LineRef| match line {
            LineRef::Own(at) => document.subs.line(at as usize),
            LineRef::Included(at) => &included[at as usize],
            LineRef::Expanded(_) => unreachable!("nothing is expanded twice"),
        };
        if events
            .iter()
            .any(|event| !pick(event.line).extras().postprocess.is_empty())
        {
            for event in std::mem::take(&mut events) {
                let source = pick(event.line);
                if source.extras().postprocess.is_empty() {
                    events.push(event);
                    continue;
                }
                let owner = match event.line {
                    LineRef::Included(at) => &contexts[included_owner[at as usize]],
                    _ => document,
                };
                for line in host.expand(owner, source, language.unwrap_or("")) {
                    let carried = event.soft.and_then(|soft| {
                        carried_soft_text(&line.text, &source.text, &softs[soft as usize])
                    });
                    let soft = carried.map(|text| {
                        softs.push(text);
                        index32(softs.len() - 1)
                    });
                    expanded.push(line);
                    events.push(Event {
                        line: LineRef::Expanded(index32(expanded.len() - 1)),
                        soft,
                        margins: None,
                    });
                }
            }
        }
    }
    let lines = Lines {
        own: document.subs.lines(),
        included,
        expanded,
    };
    if export {
        for soft in &mut softs {
            *soft = soft.replace("\\n", "\\N");
        }
        without_needless_margins(styles.to_mut(), &mut events, &lines);
    }

    let rows = events.iter().map(|event| {
        let soft = event.soft.map(|soft| softs[soft as usize].as_str());
        (lines.get(event.line), soft, event.margins)
    });
    write_document(out, document, &script_info, &styles, skipped, rows)
}

/// What a row of the Events section is made of: the line, its soft-broken
/// text and the side margins that replace its own.
type Row<'a> = (&'a SubtitleLine, Option<&'a str>, Option<(i32, i32)>);

/// The head of `document` with `script_info` and `styles`, then `rows`
/// as its events, then the sections it only keeps.
fn write_document<'a>(
    out: &mut impl Write,
    document: &Document,
    script_info: &OrderedMap<String>,
    styles: &[AssStyle],
    skipped: &[&str],
    rows: impl Iterator<Item = Row<'a>>,
) -> Result<(), DumpError> {
    write_ass_head(
        out,
        document,
        script_info.iter().map(|(key, value)| (key, value.as_str())),
        styles,
        true,
    )?;
    out.write_str("\n[Events]\n")?;
    let format: Vec<&str> = if document.event_format.is_empty() {
        DEFAULT_EVENT_FORMAT.to_vec()
    } else {
        document.event_format.iter().map(String::as_str).collect()
    };
    write_format_row(out, &format)?;
    for (line, soft, margins) in rows {
        write!(out, "{}: ", line.kind.as_str())?;
        for (at, column) in format.iter().enumerate() {
            if at > 0 {
                out.write_char(',')?;
            }
            write_event_value(out, column, line, soft, margins)?;
        }
        out.write_char('\n')?;
    }
    for line in document.extra_sections.get("Events").into_iter().flatten() {
        writeln!(out, "{line}")?;
    }
    write_other_sections(out, document, skipped)?;
    Ok(())
}

/// `document` as ASS text; see [`write_ass`].
pub fn dump_ass(
    document: &Document,
    includes: &mut IncludeCache,
    options: DumpOptions<'_>,
) -> Result<String, DumpError> {
    let mut out = String::new();
    write_ass(&mut out, document, includes, options)?;
    Ok(out)
}

/// The soft breaks of `source` (as `soft`) in a script's line `text` that
/// keeps the source's text whole, only with tags around it; none when the
/// script changed the text itself.
fn carried_soft_text(text: &str, source: &str, soft: &str) -> Option<String> {
    if source.is_empty() || text.matches(source).count() != 1 {
        return None;
    }
    Some(text.replace(source, soft))
}

const CENTRED: [i32; 3] = [2, 5, 8];
const CENTRED_LEGACY: [i32; 3] = [2, 6, 10];

/// Whether the first alignment override in `text` (`\an`, `\a`) is a
/// centred one; `None` without any.
pub fn tag_alignment(text: &str) -> Option<bool> {
    let mut rest = text;
    while let Some(at) = rest.find("\\a") {
        let after = &rest[at + 2..];
        let (legacy, digits_from) = match after.strip_prefix('n') {
            Some(_) => (false, 1),
            None => (true, 0),
        };
        let digits = &after[digits_from..];
        let count = digits.bytes().take_while(u8::is_ascii_digit).count();
        if count > 0 {
            let number: i32 = digits[..count].parse().unwrap_or(-1);
            let table = if legacy { CENTRED_LEGACY } else { CENTRED };
            return Some(table.contains(&number));
        }
        rest = after;
    }
    None
}

/// Sets the side margins of the centred styles that are equal (which only
/// shrink the room the text has) to 0, and the same for the events with
/// margins of their own. What the margin positions stays.
fn without_needless_margins(styles: &mut [AssStyle], events: &mut [Event], lines: &Lines<'_>) {
    let moved: HashSet<&str> = events
        .iter()
        .map(|event| lines.get(event.line))
        .filter(|line| tag_alignment(&line.text) == Some(false))
        .map(|line| &*line.style)
        .collect();
    for style in styles.iter_mut() {
        if CENTRED.contains(&style.alignment)
            && style.margin_l == style.margin_r
            && !moved.contains(style.name.as_str())
        {
            style.margin_l = 0;
            style.margin_r = 0;
        }
    }
    for event in events {
        let line = lines.get(event.line);
        let Some(style) = styles.iter().rev().find(|s| *s.name == *line.style) else {
            continue;
        };
        if (line.margin_l, line.margin_r) == (0, 0) || line.margin_l != line.margin_r {
            continue;
        }
        let centred =
            tag_alignment(&line.text).unwrap_or_else(|| CENTRED.contains(&style.alignment));
        // a line's 0 is its style's margin
        if centred && (style.margin_l, style.margin_r) == (0, 0) {
            event.margins = Some((0, 0));
        }
    }
}
