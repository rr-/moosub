//! Line breaks in the house style, added when a file is written.
//!
//! Hand breaks (`\N`) always win: a line that has one is left alone. Any
//! other dialogue line that runs too wide gets a soft break (`\n`, the two
//! characters) where the hand would have put it; `parse_ass` turns soft
//! breaks back into spaces, so they never become part of the text and are
//! worked out afresh on every save.
//!
//! The style was learned from ~60k hand-broken lines (`linebreak_model.json`,
//! shared with the Python version):
//!
//! - *Whether*: a line breaks once its one-line width passes a share of the
//!   room between the margins, lower when a sentence ends inside it. The
//!   share is read off the document's own hand breaks when it has enough of
//!   them, else the corpus-wide default. Dialogue lines (`– A – B`) always
//!   break before each dash.
//! - *Where*: every word boundary is scored on how even the two halves come
//!   out, whether a sentence or clause ends there, and how often the hand
//!   broke before/after/between those words; the best one wins, and a half
//!   still too wide is broken again. Set phrases are kept apart by hand.
//!
//! Widths come from a [`TextMeasurer`], what libass is in Python.
//! TODO: a libass-backed measurer (bigger dependency, behind the trait),
//! and the on-disk width store keyed per document and language.
//!
//! Differences from Python:
//!
//! - Python calibrates once over all included lines together, in the
//!   main document's Script Info. moosub plans once per included file, in
//!   that file's own context (`ass::write_ass`), so a file's hand breaks
//!   say how that file breaks. It shows when several small files reach
//!   `CALIBRATE_MIN` (20) hand-broken lines only together: Python gives
//!   them the pooled threshold, moosub gives each the corpus default (pinned
//!   by `small_included_files_do_not_calibrate_together` in
//!   `tests/formats_includes.rs`).
//!
//! [`Plan`] works a line at a time and a line that needs no break costs no
//! allocation: its words are borrowed from its text, and its one-line
//! width is measured on the text itself when that already is its words
//! joined by single spaces.

#![expect(
    clippy::cast_precision_loss,
    reason = "pixel widths and counts are small integers fed to the float model"
)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;

use crate::ass::AutoBreaker;
use crate::includes::IncludeCache;
use moosub_document::document::AssStyle;
use moosub_document::document::Document;
use moosub_document::document::subtitle::{LineKind, SubtitleLine};

pub const SOFT_BREAK: &str = "\\n";
/// A header key (its own or an include's) capping the share of the room a
/// line may take before it breaks, e.g. `Autobreak Width: 0.7`.
pub const WIDTH_KEY: &str = "Autobreak Width";

const KEY_STRIP: &[char] = &['"', '\'', '„', '”', '«', '»', '(', ')', '…'];
/// A split whose half is wider than the room is as good as never chosen.
const OVERFLOW: f64 = 10.0;
/// How far past the margins a row may reach before it counts as too wide.
const SLACK: f64 = 1.05;
const IN_PHRASE: f64 = 1.0;
/// What a row ending on the lone first word of a new sentence costs ("…was
/// scared. What / happened…"): more than a comma and the corpus counts can
/// win back, since those count a word, not where in its sentence it sits
/// ("to," ends a clause, but "To, co…" opens one).
const LONE_START: f64 = 0.3;
const CALIBRATE_MIN: usize = 20;
const CALIBRATE_PERCENTILE: f64 = 0.03;
const ABBREVIATIONS: [&str; 15] = [
    "mr", "mrs", "ms", "dr", "st", "jr", "sr", "prof", "mt", "vs", "etc", "ul", "al", "pl", "ks",
];
const MORE_ABBREVIATIONS: [&str; 2] = ["inż", "mgr"];

static SKIP_TAGS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\\(pos|move|an[1-9]|a\d|k[fo]?\d|K\d|org|clip|iclip|p[1-9]|q2)").expect("a regex")
});
static END_SENTENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[.!?…]+["'”»)]*$"#).expect("a regex"));
static END_CLAUSE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[,;:]+["'”»)]*$"#).expect("a regex"));

/// Set phrases a break doesn't split, as `key` gives their words.
const PHRASES_EN: &str = "said so, say so, says so, think so, thought so, hope so, do so, \
    did so, told you so, i guess so, even so, and so on, so much, so many, so far, so long, \
    in the first place, first of all, at least, at last, at all, at once, at first, after all, \
    of course, as well, as soon as, as long as, as if, as though, even though, even if, \
    right now, right away, all right, no one, each other, one another, a lot, a little, a bit, \
    kind of, sort of, in front of, instead of, because of, out of, for good, for now, for sure, \
    no way, no longer, any longer, any more, once again, all of a sudden, by the way, \
    on purpose, on my own, on your own, on her own, on his own, by myself, by yourself, \
    by herself, by himself, from now on, sooner or later, more or less, little by little";
const PHRASES_PL: &str = "na pewno, w ogóle, od razu, co najmniej, przede wszystkim, \
    na razie, mimo że, tak samo, po prostu, w końcu, na przykład, co prawda, bądź co bądź, \
    tak czy inaczej, od teraz, od tej pory, raz na zawsze, na zawsze, w porządku, z powrotem, \
    po co, ani trochę, coraz bardziej, w ten sposób, w każdym razie, na szczęście, z tobą, \
    ze mną, do domu, nie ma mowy, jak najszybciej, prędzej czy później, mniej więcej, \
    krok po kroku, po kolei, na nowo, od nowa, tym razem";

type Phrases = Vec<Vec<&'static str>>;

static PHRASES: LazyLock<HashMap<&'static str, Phrases>> = LazyLock::new(|| {
    [("en", PHRASES_EN), ("pl", PHRASES_PL)]
        .into_iter()
        .map(|(language, phrases)| {
            (
                language,
                phrases
                    .split(", ")
                    .map(|p| p.split_whitespace().collect())
                    .collect(),
            )
        })
        .collect()
});

#[derive(Deserialize)]
struct Weights {
    balance: f64,
    top_longer: f64,
    sentence: f64,
    comma: f64,
    word: f64,
    pair: f64,
}

#[derive(Deserialize, Clone, Copy, Debug)]
struct Thresholds {
    sentence: f64,
    plain: f64,
}

#[derive(Deserialize)]
struct Model {
    weights: Weights,
    thresholds: Thresholds,
    before: HashMap<String, HashMap<String, f64>>,
    after: HashMap<String, HashMap<String, f64>>,
    pair: HashMap<String, HashMap<String, f64>>,
}

static MODEL: LazyLock<Model> = LazyLock::new(|| {
    serde_json::from_str(include_str!("linebreak_model.json")).expect("a valid model")
});

/// What a measurer of text needs to be for autobreak: libass in Python.
pub trait TextMeasurer {
    /// How wide `text` draws in the style named `style` of `styles`
    /// (`document`'s styles in effect, its includes' among them) at
    /// `document`'s `PlayRes`, in `PlayRes` pixels.
    fn width(&mut self, document: &Document, styles: &[AssStyle], style: &str, text: &str) -> i64;
}

// ---- words --------------------------------------------------------------

/// The words of a text: split on spaces outside override blocks (a hand
/// break counts as one), borrowed, none empty.
#[derive(Debug, Clone)]
pub struct Words<'a> {
    rest: &'a str,
}

impl<'a> Words<'a> {
    pub const fn new(text: &'a str) -> Self {
        Self { rest: text }
    }
}

impl<'a> Iterator for Words<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        loop {
            if self.rest.is_empty() {
                return None;
            }
            let mut depth = 0usize;
            let mut end = self.rest.len();
            let mut skip = 0;
            for (at, byte) in self.rest.bytes().enumerate() {
                match byte {
                    b'{' => depth += 1,
                    b'}' => depth = depth.saturating_sub(1),
                    b' ' | b'\n' if depth == 0 => {
                        end = at;
                        skip = 1;
                        break;
                    }
                    _ => {}
                }
            }
            let word = &self.rest[..end];
            self.rest = &self.rest[end + skip..];
            if !word.is_empty() {
                return Some(word);
            }
        }
    }
}

/// `word` without its override blocks, built in `out`.
fn strip_overrides(word: &str, out: &mut String) {
    out.clear();
    let mut rest = word;
    while let Some(open) = rest.find('{') {
        match rest[open..].find('}') {
            Some(close) => {
                out.push_str(&rest[..open]);
                rest = &rest[open + close + 1..];
            }
            None => break,
        }
    }
    out.push_str(rest);
}

/// `word` without its override blocks: borrowed when it has none, else
/// built in `scratch`, which is reused so asking allocates once, not per
/// word.
fn plain<'a>(word: &'a str, scratch: &'a mut String) -> &'a str {
    if !word.contains('{') {
        return word;
    }
    strip_overrides(word, scratch);
    scratch
}

fn key(word: &str, scratch: &mut String) -> String {
    plain(word, scratch)
        .to_lowercase()
        .trim_matches(KEY_STRIP)
        .to_owned()
}

fn is_abbreviation(word: &str) -> bool {
    let word = word.trim_end_matches('.').trim_matches(KEY_STRIP);
    ABBREVIATIONS
        .iter()
        .chain(&MORE_ABBREVIATIONS)
        .any(|abbreviation| {
            word.chars()
                .flat_map(char::to_lowercase)
                .eq(abbreviation.chars())
        })
}

fn ends_sentence(plain_word: &str) -> bool {
    END_SENTENCE.is_match(plain_word) && !is_abbreviation(plain_word)
}

fn starts_with_dash(word: &str, scratch: &mut String) -> bool {
    plain(word, scratch).starts_with(['–', '—'])
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Category {
    Dash,
    Sentence,
    Plain,
}

fn category(text: &str, scratch: &mut String) -> Category {
    let mut words = Words::new(text);
    let Some(first) = words.next() else {
        return Category::Plain;
    };
    // dialogue: every speaker's part starts with a dash, the first one
    // too (a dash only inside is punctuation)
    let first_dash = starts_with_dash(first, scratch);
    let (mut dash_after, mut sentence) = (false, false);
    let mut previous = first;
    for word in words {
        dash_after |= starts_with_dash(word, scratch);
        sentence |= ends_sentence(plain(previous, scratch));
        previous = word;
    }
    if first_dash && dash_after {
        Category::Dash
    } else if sentence {
        Category::Sentence
    } else {
        Category::Plain
    }
}

/// The house language of a document: the one shown (a multilingual
/// document's edited one), else Script Info's.
pub fn language_of(document: &Document) -> &'static str {
    let lower = match &document.view {
        Some(view) => view.0.to_lowercase(),
        None => document
            .script_info
            .get("Language")
            .map_or(String::new(), |l| l.to_lowercase()),
    };
    if lower.starts_with("pl") { "pl" } else { "en" }
}

fn breakable(line: &SubtitleLine, style: &AssStyle) -> bool {
    line.kind == LineKind::Dialogue
        && matches!(style.alignment, 1..=3)
        && (line.actor == "[karaoke]"
            || !(line.actor.starts_with('[') && line.actor.ends_with(']')))
        && !SKIP_TAGS.is_match(&line.text)
        && Words::new(&line.text).nth(1).is_some()
}

fn width_cap(info: Option<&str>) -> Option<f64> {
    let value = info?.trim().trim_end_matches('%');
    let mut cap: f64 = value.parse().ok()?;
    if cap > 1.0 {
        cap /= 100.0;
    }
    (0.0 < cap && cap <= 1.0).then_some(cap)
}

fn calibrated(mut ratios: Vec<f64>, default: f64) -> f64 {
    if ratios.len() < CALIBRATE_MIN {
        return default;
    }
    ratios.sort_by(f64::total_cmp);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a percentile of a length is a valid index"
    )]
    let at = (ratios.len() as f64 * CALIBRATE_PERCENTILE) as usize;
    ratios[at].clamp(0.45, 0.95)
}

fn join(words: &[&str]) -> String {
    words.join(" ")
}

// ---- where to break -----------------------------------------------------

fn phrase_spans(words: &[&str], language: &str, scratch: &mut String) -> Vec<(usize, usize)> {
    let keys: Vec<String> = words.iter().map(|w| key(w, scratch)).collect();
    let mut spans = Vec::new();
    for phrase in PHRASES.get(language).into_iter().flatten() {
        for start in 0..keys.len() {
            let end = start + phrase.len();
            if end <= keys.len()
                && keys[start..end]
                    .iter()
                    .map(String::as_str)
                    .eq(phrase.iter().copied())
            {
                spans.push((start, end));
            }
        }
    }
    spans
}

/// `words` in two rows split where the house style would, each row split
/// again (up to a few times) while it's still too wide.
fn best_rows<'a>(
    words: &[&'a str],
    avail: i64,
    width_of: &mut dyn FnMut(&str) -> i64,
    language: &str,
    scratch: &mut String,
    depth: usize,
) -> Vec<Vec<&'a str>> {
    if words.len() < 2 {
        return vec![words.to_vec()];
    }
    let model = &*MODEL;
    let weights = &model.weights;
    let halves: Vec<(i64, i64)> = (1..words.len())
        .map(|i| (width_of(&join(&words[..i])), width_of(&join(&words[i..]))))
        .collect();
    let spans = phrase_spans(words, language, scratch);
    let (before, after, pair) = (
        &model.before[language],
        &model.after[language],
        &model.pair[language],
    );
    let avail_f = avail as f64;
    let mut best: Option<(usize, f64)> = None;
    for i in 1..words.len() {
        let (top_width, bottom_width) = halves[i - 1];
        let (top, below) = (words[i - 1], words[i]);
        let mut score = (top_width - bottom_width).abs() as f64 / avail_f * weights.balance;
        if top_width > bottom_width {
            score += weights.top_longer;
        }
        let plain_top = plain(top, scratch);
        let top_ends_sentence = ends_sentence(plain_top);
        if top_ends_sentence {
            score -= weights.sentence;
        } else if END_CLAUSE.is_match(plain_top) {
            score -= weights.comma;
        }
        if !top_ends_sentence && i >= 2 && ends_sentence(plain(words[i - 2], scratch)) {
            score += LONE_START;
        }
        let ends_phrase = spans.iter().any(|&(_, end)| end == i);
        let (key_top, key_below) = (key(top, scratch), key(below, scratch));
        score -= weights.word
            * (before.get(&key_below).copied().unwrap_or(0.0)
                + if ends_phrase {
                    0.0
                } else {
                    after.get(&key_top).copied().unwrap_or(0.0)
                });
        if spans.iter().any(|&(start, end)| start < i && i < end) {
            score += IN_PHRASE;
        }
        score -= weights.pair
            * pair
                .get(&format!("{key_top} {key_below}"))
                .copied()
                .unwrap_or(0.0);
        if top_width.max(bottom_width) as f64 > avail_f * SLACK {
            score += OVERFLOW;
        }
        if best.is_none_or(|(_, lowest)| score < lowest) {
            best = Some((i, score));
        }
    }
    let (at, _) = best.expect("at least one boundary");
    let rows = [&words[..at], &words[at..]];
    let widths = halves[at - 1];
    if depth >= 2 {
        return rows.iter().map(|row| row.to_vec()).collect();
    }
    let mut out = Vec::new();
    for (row, width) in rows.into_iter().zip([widths.0, widths.1]) {
        if width as f64 > avail_f * SLACK && row.len() > 1 {
            out.extend(best_rows(
                row,
                avail,
                width_of,
                language,
                scratch,
                depth + 1,
            ));
        } else {
            out.push(row.to_vec());
        }
    }
    out
}

fn split_at_dashes<'a>(words: &[&'a str], scratch: &mut String) -> Vec<Vec<&'a str>> {
    let mut rows: Vec<Vec<&str>> = vec![Vec::new()];
    for word in words {
        if rows.last().is_some_and(|row| !row.is_empty()) && starts_with_dash(word, scratch) {
            rows.push(Vec::new());
        }
        rows.last_mut().expect("a row").push(word);
    }
    rows
}

fn soft_joined(rows: &[Vec<&str>]) -> String {
    rows.iter()
        .map(|row| join(row))
        .collect::<Vec<_>>()
        .join(SOFT_BREAK)
}

// ---- a document's plan --------------------------------------------------

/// What breaking the lines of one document takes, worked out once: its
/// styles in effect, its `PlayRes`, its language and its thresholds. It
/// also owns the scratch its word tests build in, so a line that needs no
/// break allocates nothing.
#[derive(Debug)]
pub struct Plan {
    styles: Vec<AssStyle>,
    play_res_x: i64,
    language: &'static str,
    thresholds: Thresholds,
    scratch: String,
}

/// The style of a line that may break and the room it has between its
/// margins.
fn room<'s>(
    styles: &'s [AssStyle],
    play_res_x: i64,
    line: &SubtitleLine,
) -> Option<(&'s AssStyle, i64)> {
    let style = styles.iter().rev().find(|s| *s.name == *line.style)?;
    if !breakable(line, style) {
        return None;
    }
    let pick = |own: i32, style: i32| i64::from(if own == 0 { style } else { own });
    let avail =
        play_res_x - pick(line.margin_l, style.margin_l) - pick(line.margin_r, style.margin_r);
    (avail > 0).then_some((style, avail))
}

impl Plan {
    /// The plan for `document`, its thresholds read off its own lines.
    pub fn new(
        document: &Document,
        includes: &mut IncludeCache,
        measurer: &mut dyn TextMeasurer,
    ) -> Self {
        Self::for_lines(document, includes, measurer, document.subs.iter())
    }

    /// The plan for `lines` (a group shown in the context of `document`:
    /// its styles, `PlayRes` and language), their hand breaks setting the
    /// thresholds.
    pub fn for_lines<'l>(
        document: &Document,
        includes: &mut IncludeCache,
        measurer: &mut dyn TextMeasurer,
        lines: impl Iterator<Item = &'l SubtitleLine>,
    ) -> Self {
        let play_res_x = document
            .script_info
            .get("PlayResX")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(384);
        let styles = includes.styles_in_effect(document);
        // the document's own thresholds, from where it was broken by hand
        let mut scratch = String::new();
        let (mut sentence, mut plain_ratios) = (Vec::new(), Vec::new());
        for line in lines {
            let Some((style, avail)) = room(&styles, play_res_x, line) else {
                continue;
            };
            if !line.text.contains('\n') || line.text.matches('\n').count() != 1 {
                continue;
            }
            let ratios = match category(&line.text, &mut scratch) {
                Category::Sentence => &mut sentence,
                Category::Plain => &mut plain_ratios,
                Category::Dash => continue,
            };
            let one_line = join(&Words::new(&line.text).collect::<Vec<_>>());
            ratios.push(
                measurer.width(document, &styles, &style.name, &one_line) as f64 / avail as f64,
            );
        }
        let mut thresholds = Thresholds {
            sentence: calibrated(sentence, MODEL.thresholds.sentence),
            plain: calibrated(plain_ratios, MODEL.thresholds.plain),
        };
        let info = includes.script_info_of(document).ok();
        let cap = width_cap(
            info.as_ref()
                .and_then(|i| i.get(WIDTH_KEY))
                .or(document.script_info.get(WIDTH_KEY))
                .map(String::as_str),
        );
        if let Some(cap) = cap {
            thresholds.sentence = thresholds.sentence.min(cap);
            thresholds.plain = thresholds.plain.min(cap);
        }
        Self {
            styles,
            play_res_x,
            language: language_of(document),
            thresholds,
            scratch,
        }
    }

    /// `line`'s text with soft breaks put in; None when it should stay as
    /// it is: no break needed, a hand break, or not a line to break.
    pub fn soft_break(
        &mut self,
        document: &Document,
        measurer: &mut dyn TextMeasurer,
        line: &SubtitleLine,
    ) -> Option<String> {
        let Self {
            styles,
            play_res_x,
            language,
            thresholds,
            scratch,
        } = self;
        let (style, avail) = room(styles, *play_res_x, line)?;
        if line.text.contains('\n') {
            return None;
        }
        let category = category(&line.text, scratch);
        if category == Category::Dash {
            let words: Vec<&str> = Words::new(&line.text).collect();
            let rows = split_at_dashes(&words, scratch);
            return (rows.len() > 1).then(|| soft_joined(&rows));
        }
        // the text itself is its words in one line, unless it has blanks
        // to leave out: then it doesn't need a copy to be measured
        let joined_len: usize = Words::new(&line.text).map(str::len).sum::<usize>()
            + Words::new(&line.text).count().saturating_sub(1);
        let width = if joined_len == line.text.len() {
            measurer.width(document, styles, &style.name, &line.text)
        } else {
            let words: Vec<&str> = Words::new(&line.text).collect();
            measurer.width(document, styles, &style.name, &join(&words))
        };
        let threshold = if category == Category::Sentence {
            thresholds.sentence
        } else {
            thresholds.plain
        };
        if width as f64 / avail as f64 <= threshold && width <= avail {
            return None;
        }
        let words: Vec<&str> = Words::new(&line.text).collect();
        let mut width_of = |text: &str| measurer.width(document, styles, &style.name, text);
        let rows = best_rows(&words, avail, &mut width_of, language, scratch, 0);
        (rows.len() > 1).then(|| soft_joined(&rows))
    }
}

/// For each line of `document` that should break and has no hand break,
/// its text with soft breaks put in, by the line's index.
pub fn soft_broken_texts(
    document: &Document,
    includes: &mut IncludeCache,
    measurer: &mut dyn TextMeasurer,
) -> HashMap<usize, String> {
    if document.subs.is_empty() {
        return HashMap::new();
    }
    let mut plan = Plan::new(document, includes, measurer);
    document
        .subs
        .iter()
        .enumerate()
        .filter_map(|(index, line)| Some((index, plan.soft_break(document, measurer, line)?)))
        .collect()
}

/// An [`AutoBreaker`] for `dump_ass` over a measurer: it holds the plan
/// of the group of lines it was told about last.
pub struct AutoBreak<'m> {
    pub measurer: &'m mut dyn TextMeasurer,
    plan: Option<Plan>,
}

impl fmt::Debug for AutoBreak<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AutoBreak").finish_non_exhaustive()
    }
}

impl<'m> AutoBreak<'m> {
    pub fn new(measurer: &'m mut dyn TextMeasurer) -> Self {
        Self {
            measurer,
            plan: None,
        }
    }
}

impl AutoBreaker for AutoBreak<'_> {
    fn plan(
        &mut self,
        context: &Document,
        includes: &mut IncludeCache,
        lines: &mut dyn Iterator<Item = &SubtitleLine>,
    ) {
        self.plan = Some(Plan::for_lines(context, includes, self.measurer, lines));
    }

    fn soft_break(&mut self, context: &Document, line: &SubtitleLine) -> Option<String> {
        self.plan.as_mut()?.soft_break(context, self.measurer, line)
    }
}

/// The editor's measurer, set by a frontend that has a renderer (libass's
/// widths); without one nothing gets soft breaks. Behind a cell because
/// commands that write a document only borrow the editor.
#[derive(Default)]
pub struct MeasurerSlot(RefCell<Option<Box<dyn TextMeasurer>>>);

impl fmt::Debug for MeasurerSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("MeasurerSlot")
            .field(&self.0.borrow().is_some())
            .finish()
    }
}

impl MeasurerSlot {
    /// Measures with `measurer` from now on (`None`: no more autobreak).
    pub fn set(&self, measurer: Option<Box<dyn TextMeasurer>>) {
        *self.0.borrow_mut() = measurer;
    }

    /// [`soft_broken_texts`] with this measurer; `None` without one.
    ///
    /// # Panics
    ///
    /// When the measurer reaches this slot again.
    pub fn soft_broken_texts(
        &self,
        document: &Document,
        includes: &mut IncludeCache,
    ) -> Option<HashMap<usize, String>> {
        let mut slot = self.0.borrow_mut();
        let measurer = slot.as_deref_mut()?;
        Some(soft_broken_texts(document, includes, measurer))
    }

    /// Each of `lines` (shown in the context of `document`) with soft
    /// breaks put in, `None` for one that should stay as it is; `None`
    /// without a measurer.
    ///
    /// # Panics
    ///
    /// When the measurer reaches this slot again.
    pub fn soft_break_lines(
        &self,
        document: &Document,
        includes: &mut IncludeCache,
        lines: &[SubtitleLine],
    ) -> Option<Vec<Option<String>>> {
        let mut slot = self.0.borrow_mut();
        let measurer = slot.as_deref_mut()?;
        let mut plan = Plan::for_lines(document, includes, measurer, lines.iter());
        Some(
            lines
                .iter()
                .map(|line| plan.soft_break(document, measurer, line))
                .collect(),
        )
    }

    /// Calls `write` with an [`AutoBreak`] over the measurer, or `None`
    /// without one or when not `enabled` (the `autobreak` setting).
    ///
    /// # Panics
    ///
    /// When `write` reaches this slot again (a measurer measuring with
    /// the editor's measurer).
    pub fn with_breaker<R>(
        &self,
        enabled: bool,
        write: impl FnOnce(Option<&mut dyn AutoBreaker>) -> R,
    ) -> R {
        let mut slot = self.0.borrow_mut();
        let Some(measurer) = slot.as_deref_mut().filter(|_| enabled) else {
            return write(None);
        };
        write(Some(&mut AutoBreak::new(measurer)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ass::{DumpOptions, dump_ass, parse_ass};
    use std::fmt::Write as _;

    /// 10 per character, whatever the style.
    struct Tenfold;

    impl TextMeasurer for Tenfold {
        fn width(
            &mut self,
            _document: &Document,
            _styles: &[AssStyle],
            _style: &str,
            text: &str,
        ) -> i64 {
            10 * i64::try_from(text.chars().count()).unwrap()
        }
    }

    const LONG: &str = "Przypłynęłam taki kawał, a tu wcale nie jest ciekawie. Wracam do domu.";

    fn document(texts: &[&str], actor: &str) -> Document {
        let events: String =
            texts
                .iter()
                .enumerate()
                .fold(String::new(), |mut events, (i, text)| {
                    let _ = writeln!(
                        events,
                        "Dialogue: 0,0:00:0{i}.00,0:00:0{i}.90,Default,{actor},0,0,0,,{text}"
                    );
                    events
                });
        parse_ass(
            &format!(
                "[Script Info]\nPlayResX: 640\nPlayResY: 480\nWrapStyle: 0\nLanguage: pl_PL\n\n\
                 [V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
                 OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, \
                 Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, \
                 MarginV, Encoding\nStyle: Default,DejaVu Sans,32,&H00FFFFFF,&H000000FF,\
                 &H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,20,20,20,1\n\n[Events]\n\
                 Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
                 {events}"
            ),
            None,
        )
        .expect("parses")
    }

    fn broken(texts: &[&str], actor: &str) -> HashMap<usize, String> {
        soft_broken_texts(
            &document(texts, actor),
            &mut IncludeCache::new(),
            &mut Tenfold,
        )
    }

    #[test]
    fn a_too_wide_line_gets_one_soft_break() {
        let result = broken(&[LONG], "");
        assert_eq!(result[&0].matches(SOFT_BREAK).count(), 1);
        assert_eq!(result[&0].replace(SOFT_BREAK, " "), LONG);
    }

    #[test]
    fn short_and_hand_broken_lines_are_left_alone() {
        let hand = "Ręcznie\\Nzłamana linia, która jest dość długa i zostaje.";
        assert!(broken(&["Tato!", hand], "").is_empty());
    }

    #[test]
    fn dialogue_dashes_split_per_speaker() {
        assert_eq!(
            broken(&["– Słyszałeś? – To tylko wiatr."], "")[&0],
            "– Słyszałeś?\\n– To tylko wiatr."
        );
    }

    #[test]
    fn a_dash_inside_a_sentence_isnt_dialogue() {
        let text = "Postępować według własnej woli – czyż nie to znaczy być dorosłą?";
        let result = broken(&[text], "");
        assert!(
            result
                .get(&0)
                .map_or(text, String::as_str)
                .matches(SOFT_BREAK)
                .count()
                <= 1
        );
    }

    #[test]
    fn structure_and_positioned_lines_are_skipped() {
        assert!(broken(&[LONG], "[chapter]").is_empty());
        assert!(broken(&[&format!("{{\\pos(10,10)}}{LONG}")], "").is_empty());
    }

    #[test]
    fn song_translations_are_broken() {
        assert!(!broken(&[LONG], "[karaoke]").is_empty());
        assert!(broken(&[&format!("{{\\k20}}{LONG}")], "[karaoke]").is_empty());
    }

    #[test]
    fn lines_asking_not_to_wrap_are_left_alone() {
        assert!(broken(&[&format!("{{\\q2}}{LONG}")], "").is_empty());
    }

    #[test]
    fn soft_breaks_are_written_and_read_back_as_spaces() {
        let document = document(&[LONG], "");
        let mut measurer = Tenfold;
        let mut breaker = AutoBreak::new(&mut measurer);
        let options = DumpOptions {
            autobreak: Some(&mut breaker),
            ..DumpOptions::default()
        };
        let written = dump_ass(&document, &mut IncludeCache::new(), options).expect("dumps");
        assert!(written.contains(SOFT_BREAK));
        assert!(written.contains("WrapStyle: 2"));
        assert_eq!(
            document.script_info.get("WrapStyle").map(String::as_str),
            Some("0")
        );
        let texts: Vec<String> = parse_ass(&written, None)
            .expect("parses")
            .subs
            .iter()
            .map(|l| l.text.clone())
            .collect();
        assert_eq!(texts, [LONG]);
        let plain =
            dump_ass(&document, &mut IncludeCache::new(), DumpOptions::default()).expect("dumps");
        assert!(!plain.contains(SOFT_BREAK));
    }

    #[test]
    fn breaks_in_the_style_of_the_language_shown() {
        let mut document = Document::default();
        document.script_info.insert("Language", "pl_PL".to_owned());
        assert_eq!(language_of(&document), "pl");
        document.view = Some(std::sync::Arc::new(("en".to_owned(), "pl".to_owned())));
        assert_eq!(language_of(&document), "en");
    }

    #[test]
    fn set_phrases_stay_on_one_row() {
        for (text, avail, expected) in [
            (
                "You should've said so in the first place.",
                300,
                ["You should've said so", "in the first place."],
            ),
            (
                "We have to go right now or they'll find us before sunset.",
                350,
                [
                    "We have to go right now",
                    "or they'll find us before sunset.",
                ],
            ),
        ] {
            let words: Vec<&str> = text.split_whitespace().collect();
            let mut width_of = |t: &str| 10 * i64::try_from(t.chars().count()).unwrap();
            let rows = best_rows(&words, avail, &mut width_of, "en", &mut String::new(), 0);
            let rows: Vec<String> = rows.iter().map(|r| join(r)).collect();
            assert_eq!(rows, expected, "{text}");
        }
    }

    #[test]
    fn a_row_doesnt_end_on_a_sentences_first_word() {
        for (text, expected) in [
            // the corpus likes a break after "to," and before "co", but
            // here "To," opens the sentence after it
            (
                "Nigdy tak się nie bała. To, co stało się na morzu,",
                ["Nigdy tak się nie bała.", "To, co stało się na morzu,"],
            ),
            // a one-word sentence may end a row
            (
                "Głupia dziewczyna. Nie. Po co się męczy?",
                ["Głupia dziewczyna. Nie.", "Po co się męczy?"],
            ),
        ] {
            let words: Vec<&str> = text.split_whitespace().collect();
            let mut width_of = |t: &str| 10 * i64::try_from(t.chars().count()).unwrap();
            let rows = best_rows(&words, 400, &mut width_of, "pl", &mut String::new(), 0);
            let rows: Vec<String> = rows.iter().map(|r| join(r)).collect();
            assert_eq!(rows, expected, "{text}");
        }
    }

    #[test]
    fn words_split_outside_override_blocks() {
        let words: Vec<&str> = Words::new("a {\\b1 x}b  c\nd ").collect();
        assert_eq!(words, ["a", "{\\b1 x}b", "c", "d"]);
    }
}
