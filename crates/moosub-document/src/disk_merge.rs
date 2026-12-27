//! Port of `bubblesub2/disk_merge.py`: folding a newer copy of a
//! document's file into the document.
//!
//! Three versions take part: the file as last read or written (the base),
//! the document as it is now (ours) and the file as it is now (theirs).
//! Each line, style, Script Info key and other section is merged on its
//! own, a line field by field and a multilingual line language by
//! language: what changed on one side only is taken from that side, and
//! what changed differently on both is a [`Conflict`], which keeps ours.
//!
//! Differences from Python:
//!
//! - A [`Conflict`]'s `take` is data ([`Take`]) applied by
//!   [`Conflict::take`], not a closure, and Python's line identity
//!   (`line is ...`) is an index: the caller passes where the line is now
//!   (it follows edits as `disk_sync` does), defaulting to `index`.
//! - `difflib.SequenceMatcher` (no junk, no autojunk) is ported as
//!   [`opcodes`], so the alignments are Python's.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;
use std::sync::Arc;

use crate::document::languages::arrange;
use crate::document::{AssStyle, Document, OrderedMap, SharedView, SubtitleLine};
use crate::undo::SharedLine;
use moosub_base::timeparse::format_time;

const EXCERPT_LENGTH: usize = 40;

// ---- difflib ---------------------------------------------------------------

type Block = (usize, usize, usize);

#[expect(
    clippy::similar_names,
    reason = "`besti` and `bestj` keep difflib's names"
)]
fn longest_match<K: Hash + Eq>(
    a: &[K],
    b2j: &HashMap<&K, Vec<usize>>,
    (alo, ahi, blo, bhi): (usize, usize, usize, usize),
) -> Block {
    let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0);
    let mut j2len: HashMap<usize, usize> = HashMap::new();
    for (i, item) in a.iter().enumerate().take(ahi).skip(alo) {
        let mut next: HashMap<usize, usize> = HashMap::new();
        for &j in b2j.get(item).map_or(&[][..], Vec::as_slice) {
            if j < blo {
                continue;
            }
            if j >= bhi {
                break;
            }
            let size = j.checked_sub(1).and_then(|p| j2len.get(&p)).unwrap_or(&0) + 1;
            next.insert(j, size);
            if size > bestsize {
                (besti, bestj, bestsize) = (i + 1 - size, j + 1 - size, size);
            }
        }
        j2len = next;
    }
    (besti, bestj, bestsize)
}

/// What `difflib.SequenceMatcher(None, a, b, False).get_opcodes()` gives,
/// without the `equal` runs' merging quirks: `(equal, i1, i2, j1, j2)`.
/// `equal` is false for a replace, delete or insert.
#[expect(
    clippy::many_single_char_names,
    reason = "`a`, `b`, `i`, `j` and `k` keep difflib's names"
)]
pub fn opcodes<K: Hash + Eq>(a: &[K], b: &[K]) -> Vec<(bool, usize, usize, usize, usize)> {
    let mut b2j: HashMap<&K, Vec<usize>> = HashMap::new();
    for (j, item) in b.iter().enumerate() {
        b2j.entry(item).or_default().push(j);
    }
    let mut queue = vec![(0, a.len(), 0, b.len())];
    let mut blocks: Vec<Block> = Vec::new();
    while let Some(range @ (alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest_match(a, &b2j, range);
        if k == 0 {
            continue;
        }
        blocks.push((i, j, k));
        if alo < i && blo < j {
            queue.push((alo, i, blo, j));
        }
        if i + k < ahi && j + k < bhi {
            queue.push((i + k, ahi, j + k, bhi));
        }
    }
    blocks.sort_unstable();
    blocks.push((a.len(), b.len(), 0));
    let (mut i, mut j) = (0, 0);
    let mut ops = Vec::new();
    for (ai, bj, size) in blocks {
        if i < ai || j < bj {
            ops.push((false, i, ai, j, bj));
        }
        if size > 0 {
            ops.push((true, ai, ai + size, bj, bj + size));
        }
        (i, j) = (ai + size, bj + size);
    }
    ops
}

// ---- keys ------------------------------------------------------------------

/// Everything a line holds, comparable like the line itself.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LineKey {
    fields: Vec<FieldValue>,
    contents: Vec<(String, String)>,
}

pub fn line_key(line: &SubtitleLine) -> LineKey {
    let mut contents: Vec<(String, String)> = line
        .entries()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    contents.sort_unstable();
    LineKey {
        fields: LineField::ALL.iter().map(|f| f.get(line)).collect(),
        contents,
    }
}

type TimingKey = (i64, i64, String, Arc<str>);

fn timing_key(line: &SubtitleLine) -> TimingKey {
    (
        line.start_time_ms,
        line.end_time_ms,
        line.actor.clone(),
        Arc::clone(&line.style),
    )
}

/// How many lines changed, came or went between `old` and `new`.
pub fn count_changed_lines(old: &[SharedLine], new: &[SharedLine]) -> usize {
    let (a, b): (Vec<_>, Vec<_>) = (
        old.iter().map(|l| line_key(l)).collect(),
        new.iter().map(|l| line_key(l)).collect(),
    );
    opcodes(&a, &b)
        .into_iter()
        .filter(|op| !op.0)
        .map(|(_, i1, i2, j1, j2)| (i2 - i1).max(j2 - j1))
        .sum()
}

// ---- line and style fields -------------------------------------------------

/// A field's value, to compare, show and put back.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FieldValue {
    Text(String),
    Number(i64),
}

/// What a line has besides its texts, merged field by field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineField {
    Kind,
    Layer,
    Style,
    Actor,
    MarginL,
    MarginR,
    MarginV,
    Effect,
    Postprocess,
    Burned,
    Include,
    Snap,
    Start,
    End,
}

impl LineField {
    pub const ALL: [Self; 14] = [
        Self::Kind,
        Self::Layer,
        Self::Style,
        Self::Actor,
        Self::MarginL,
        Self::MarginR,
        Self::MarginV,
        Self::Effect,
        Self::Postprocess,
        Self::Burned,
        Self::Include,
        Self::Snap,
        Self::Start,
        Self::End,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Kind => "kind",
            Self::Layer => "layer",
            Self::Style => "style",
            Self::Actor => "actor",
            Self::MarginL => "margin_l",
            Self::MarginR => "margin_r",
            Self::MarginV => "margin_v",
            Self::Effect => "effect",
            Self::Postprocess => "postprocess",
            Self::Burned => "burned",
            Self::Include => "include",
            Self::Snap => "snap",
            Self::Start => "start",
            Self::End => "end",
        }
    }

    pub fn get(self, line: &SubtitleLine) -> FieldValue {
        let text = |s: &str| FieldValue::Text(s.to_owned());
        let extras = line.extras();
        match self {
            Self::Kind => text(line.kind.as_str()),
            Self::Layer => FieldValue::Number(line.layer.into()),
            Self::Style => text(&line.style),
            Self::Actor => text(&line.actor),
            Self::MarginL => FieldValue::Number(line.margin_l.into()),
            Self::MarginR => FieldValue::Number(line.margin_r.into()),
            Self::MarginV => FieldValue::Number(line.margin_v.into()),
            Self::Effect => text(&extras.effect),
            Self::Postprocess => text(&extras.postprocess),
            Self::Burned => text(&extras.burned),
            Self::Include => text(&extras.include),
            Self::Snap => text(&extras.snap),
            Self::Start => FieldValue::Number(line.start_time_ms),
            Self::End => FieldValue::Number(line.end_time_ms),
        }
    }

    pub fn set(self, line: &mut SubtitleLine, value: &FieldValue) {
        let (text, number) = match value {
            FieldValue::Text(text) => (text.as_str(), 0),
            FieldValue::Number(number) => ("", *number),
        };
        let narrow = |n: i64| i32::try_from(n).unwrap_or_default();
        match self {
            Self::Kind => line.kind = text.into(),
            Self::Layer => line.layer = narrow(number),
            Self::Style => line.style = Arc::from(text),
            Self::Actor => text.clone_into(&mut line.actor),
            Self::MarginL => line.margin_l = narrow(number),
            Self::MarginR => line.margin_r = narrow(number),
            Self::MarginV => line.margin_v = narrow(number),
            Self::Effect => text.clone_into(&mut line.extras_mut().effect),
            Self::Postprocess => text.clone_into(&mut line.extras_mut().postprocess),
            Self::Burned => text.clone_into(&mut line.extras_mut().burned),
            Self::Include => text.clone_into(&mut line.extras_mut().include),
            Self::Snap => text.clone_into(&mut line.extras_mut().snap),
            Self::Start => line.start_time_ms = number,
            Self::End => line.end_time_ms = number,
        }
    }

    fn show(self, value: &FieldValue) -> String {
        match (self, value) {
            (Self::Start | Self::End, FieldValue::Number(ms)) => format_time(*ms),
            (_, FieldValue::Number(n)) => n.to_string(),
            (_, FieldValue::Text(text)) => excerpt(text),
        }
    }
}

macro_rules! style_fields {
    ($($field:ident: $kind:ident),* $(,)?) => {
        /// The style's fields by name and value.
        fn style_values(style: &AssStyle) -> Vec<(&'static str, StyleValue)> {
            vec![$((stringify!($field), style_fields!(@get $kind style.$field))),*]
        }

        fn set_style_value(style: &mut AssStyle, name: &str, value: &StyleValue) {
            match name {
                $(stringify!($field) => style_fields!(@set $kind style.$field, value),)*
                _ => {}
            }
        }
    };
    (@get text $e:expr) => { StyleValue::Text($e.clone()) };
    (@get float $e:expr) => { StyleValue::Float($e) };
    (@get int $e:expr) => { StyleValue::Int($e) };
    (@set text $t:expr, $v:expr) => { if let StyleValue::Text(x) = $v { $t.clone_from(x) } };
    (@set float $t:expr, $v:expr) => { if let StyleValue::Float(x) = $v { $t = *x } };
    (@set int $t:expr, $v:expr) => { if let StyleValue::Int(x) = $v { $t = *x } };
}

#[derive(Debug, Clone, PartialEq)]
enum StyleValue {
    Text(String),
    Float(f64),
    Int(i32),
}

impl StyleValue {
    fn show(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Float(number) => format!("{number:?}"),
            Self::Int(number) => number.to_string(),
        }
    }
}

style_fields!(
    name: text,
    font_name: text,
    font_size: float,
    primary_colour: text,
    secondary_colour: text,
    outline_colour: text,
    back_colour: text,
    bold: int,
    italic: int,
    underline: int,
    strike_out: int,
    scale_x: float,
    scale_y: float,
    spacing: float,
    angle: float,
    border_style: int,
    outline: float,
    shadow: float,
    alignment: int,
    margin_l: int,
    margin_r: int,
    margin_v: int,
    encoding: int,
);

// ---- content ---------------------------------------------------------------

/// What a subtitle file holds of a document, kept as it was while the
/// document is edited: the lines are shared with the document (and the
/// undo history), and an edit copies only the line it changes.
#[derive(Debug, Clone, Default)]
pub struct DiskContent {
    pub lines: Vec<Arc<SubtitleLine>>,
    pub styles: Vec<AssStyle>,
    pub script_info: OrderedMap<String>,
    pub script_info_comments: Vec<String>,
    pub extra_sections: OrderedMap<Vec<String>>,
    pub languages: Vec<String>,
}

impl DiskContent {
    pub fn of(document: &Document) -> Self {
        Self {
            lines: document.subs.lines().to_vec(),
            styles: document.styles.clone(),
            script_info: document.script_info.clone(),
            script_info_comments: document.script_info_comments.clone(),
            extra_sections: document.extra_sections.clone(),
            languages: document.languages.clone(),
        }
    }

    /// What `document` holds, moved out of it.
    pub fn from_document(document: Document) -> Self {
        Self {
            lines: document.subs.into_lines(),
            styles: document.styles,
            script_info: document.script_info,
            script_info_comments: document.script_info_comments,
            extra_sections: document.extra_sections,
            languages: document.languages,
        }
    }

    /// Whether both hold the same subtitles, wherever each line keeps its
    /// texts.
    pub fn same_as(&self, other: &Self) -> bool {
        self.lines == other.lines
            && self.styles == other.styles
            && self.script_info == other.script_info
            && self.script_info_comments == other.script_info_comments
            && self.extra_sections == other.extra_sections
    }

    /// Makes `document` hold this content, in place.
    pub fn apply_to(self, document: &mut Document) {
        document.subs.set_shared(self.lines);
        document.styles = self.styles;
        document.script_info = self.script_info;
        document.script_info_comments = self.script_info_comments;
        document.extra_sections = self.extra_sections;
        if document.view.is_some() {
            let added: Vec<String> = self
                .languages
                .into_iter()
                .filter(|key| !document.languages.contains(key))
                .collect();
            document.languages.extend(added);
        }
    }
}

/// What puts the file's version into the document.
#[derive(Debug, Clone, PartialEq)]
pub enum Take {
    /// Nothing can (a conflict that was only noted).
    Nothing,
    SetField(LineField, FieldValue),
    SetText(String, String),
    DeleteLine,
    InsertLine(SharedLine),
    StyleField {
        style: String,
        field: &'static str,
        value: StyleValueOwned,
    },
    ReplaceStyle(String, Option<Box<AssStyle>>),
    ReplaceStyles(Vec<AssStyle>),
    Info(String, Option<String>),
    Section(String, Option<Vec<String>>),
    ReplaceComments(Vec<String>),
}

/// A style field's value, as [`Take::StyleField`] carries it.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleValueOwned(StyleValue);

/// Something both the document and the file changed, differently: the
/// document's version was kept. `index` is where its line was in the
/// merged lines (`None` for styles and the like).
#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    pub label: String,
    pub ours: String,
    pub theirs: String,
    pub index: Option<usize>,
    pub take: Take,
}

impl Conflict {
    /// Puts the file's version into `document`; `line` is where the
    /// conflict's line is now, or for [`Take::InsertLine`] where the line
    /// goes back. Whether it still could: a line conflict without `line`
    /// cannot, as `index` is where the line was in the merge, which edits
    /// since may have moved (the caller follows it with an anchor).
    pub fn take(&self, document: &mut Document, line: Option<usize>) -> bool {
        let at = line;
        let view = document.view.clone();
        match &self.take {
            Take::Nothing => false,
            Take::SetField(field, value) => at
                .and_then(|i| document.subs.get_mut(i))
                .map(|l| field.set(l, value))
                .is_some(),
            Take::SetText(key, text) => at
                .and_then(|i| document.subs.get_mut(i))
                .map(|l| set_text_in(l, key, text))
                .is_some(),
            Take::DeleteLine => match at.filter(|&i| i < document.subs.count()) {
                Some(i) => {
                    document.subs.remove(i);
                    true
                }
                None => false,
            },
            Take::InsertLine(line) => {
                let mut line = (**line).clone();
                let contents = line.contents();
                set_contents(&mut line, view.as_ref(), contents);
                let subs = &mut document.subs;
                match at.filter(|&i| i <= subs.count()) {
                    Some(i) => {
                        subs.insert(i, line);
                        true
                    }
                    None => false,
                }
            }
            Take::StyleField {
                style,
                field,
                value,
            } => document
                .styles
                .iter_mut()
                .find(|s| s.name == *style)
                .map(|s| set_style_value(s, field, &value.0))
                .is_some(),
            Take::ReplaceStyle(name, theirs) => {
                let index = document.styles.iter().position(|s| s.name == *name);
                match (theirs, index) {
                    (None, Some(i)) => {
                        document.styles.remove(i);
                    }
                    (None, None) => {}
                    (Some(theirs), None) => document.styles.push((**theirs).clone()),
                    (Some(theirs), Some(i)) => document.styles[i] = (**theirs).clone(),
                }
                true
            }
            Take::ReplaceStyles(styles) => {
                document.styles.clone_from(styles);
                true
            }
            Take::Info(key, value) => {
                match value {
                    Some(value) => {
                        document.script_info.insert(key, value.clone());
                    }
                    None => {
                        document.script_info.remove(key);
                    }
                }
                true
            }
            Take::Section(key, value) => {
                match value {
                    Some(value) => {
                        document.extra_sections.insert(key, value.clone());
                    }
                    None => {
                        document.extra_sections.remove(key);
                    }
                }
                true
            }
            Take::ReplaceComments(comments) => {
                document.script_info_comments.clone_from(comments);
                true
            }
        }
    }
}

#[derive(Debug)]
pub struct MergeResult {
    pub content: DiskContent,
    /// Where each of ours' lines went: a line the merge dropped maps to
    /// where it would have been.
    pub mapping: HashMap<usize, usize>,
    /// Which of ours' lines are still there.
    pub kept: HashSet<usize>,
    pub conflicts: Vec<Conflict>,
}

/// Merges `theirs` into `ours`, as changed since `base`. The lines come
/// out laid out for `view`, copies of the inputs'. `touched` are ours'
/// lines being edited right now: if the file deletes one, it stays.
#[expect(
    clippy::implicit_hasher,
    reason = "callers hold std's HashSet; a hasher parameter would thread through LineMerge"
)]
pub fn merge(
    base: &DiskContent,
    ours: &DiskContent,
    theirs: &DiskContent,
    view: Option<&SharedView>,
    touched: &HashSet<usize>,
) -> MergeResult {
    let mut lines = LineMerge::new(base, ours, theirs, view, touched);
    lines.run();
    let mut conflicts = std::mem::take(&mut lines.conflicts);
    let styles = merge_styles(&base.styles, &ours.styles, &theirs.styles, &mut conflicts);
    let script_info = merge_mapping(
        &base.script_info,
        &ours.script_info,
        &theirs.script_info,
        |key, mine, disk| {
            conflicts.push(info_conflict(key, mine, disk));
        },
    );
    let (comments, clash) = pick(
        &base.script_info_comments,
        &ours.script_info_comments,
        &theirs.script_info_comments,
    );
    let comments = comments.clone();
    if clash {
        conflicts.push(Conflict {
            label: "info comments".into(),
            ours: count_of(Some(&ours.script_info_comments)),
            theirs: count_of(Some(&theirs.script_info_comments)),
            index: None,
            take: Take::ReplaceComments(theirs.script_info_comments.clone()),
        });
    }
    let extra_sections = merge_mapping(
        &base.extra_sections,
        &ours.extra_sections,
        &theirs.extra_sections,
        |key, mine, disk| {
            conflicts.push(Conflict {
                label: format!("section {key}"),
                ours: count_of(mine),
                theirs: count_of(disk),
                index: None,
                take: Take::Section(key.to_owned(), disk.cloned()),
            });
        },
    );
    let mut languages = ours.languages.clone();
    languages.extend(
        theirs
            .languages
            .iter()
            .filter(|key| !ours.languages.contains(key))
            .cloned(),
    );
    MergeResult {
        content: DiskContent {
            lines: lines.merged,
            styles,
            script_info,
            script_info_comments: comments,
            extra_sections,
            languages,
        },
        mapping: lines.mapping,
        kept: lines.kept,
        conflicts,
    }
}

/// Puts `text` into the text of `line` called `key` (a language, or
/// `"note"`; `""` in a single-language line).
fn set_text_in(line: &mut SubtitleLine, key: &str, text: &str) {
    let mut contents = line.contents();
    contents.insert(key.to_owned(), text.to_owned());
    set_contents(line, line.view.clone().as_ref(), contents);
}

/// Something of a line a person types into, to compare, show and put
/// back: one of its texts, or one of its other fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditField {
    /// The text called this (see [`SubtitleLine::contents`]).
    Text(String),
    Field(LineField),
}

impl EditField {
    pub fn get(&self, line: &SubtitleLine) -> FieldValue {
        match self {
            Self::Text(key) => FieldValue::Text(line.text_in(key).to_owned()),
            Self::Field(field) => field.get(line),
        }
    }

    pub fn set(&self, line: &mut SubtitleLine, value: &FieldValue) {
        match (self, value) {
            (Self::Text(key), FieldValue::Text(text)) => set_text_in(line, key, text),
            (Self::Text(_), FieldValue::Number(_)) => {}
            (Self::Field(field), value) => field.set(line, value),
        }
    }

    fn label(&self, view: Option<&SharedView>) -> String {
        match self {
            Self::Text(key) => content_label(key, view),
            Self::Field(field) => field.name().to_owned(),
        }
    }

    fn show(&self, value: &FieldValue) -> String {
        match (self, value) {
            (Self::Field(field), value) => field.show(value),
            (Self::Text(_), FieldValue::Text(text)) => excerpt(text),
            (Self::Text(_), FieldValue::Number(number)) => number.to_string(),
        }
    }

    fn take(&self, theirs: FieldValue) -> Take {
        match (self, theirs) {
            (Self::Text(key), FieldValue::Text(text)) => Take::SetText(key.clone(), text),
            (Self::Text(_), FieldValue::Number(_)) => Take::Nothing,
            (Self::Field(field), value) => Take::SetField(*field, value),
        }
    }
}

/// A conflict over `field` of the line at `index` (of the merged lines),
/// as `disk_merge` makes them for fields both sides changed: for what
/// `disk_sync` keeps of a text being typed in. `view` is the document's.
pub fn field_conflict(
    index: usize,
    field: &EditField,
    ours: &FieldValue,
    theirs: FieldValue,
    view: Option<&SharedView>,
) -> Conflict {
    Conflict {
        label: field.label(view),
        ours: field.show(ours),
        theirs: field.show(&theirs),
        index: Some(index),
        take: field.take(theirs),
    }
}

/// What a text of a line is called: a language (or "note") in a
/// multilingual document, "text" or "note" in a single-language one.
pub fn content_label(key: &str, view: Option<&SharedView>) -> String {
    if view.is_none() && key.is_empty() {
        return "text".to_owned();
    }
    key.to_owned()
}

/// Puts `contents` (as `SubtitleLine::contents` gives them) into `line`,
/// laid out for `view` (none: a single-language line).
pub fn set_contents(
    line: &mut SubtitleLine,
    view: Option<&SharedView>,
    mut contents: BTreeMap<String, String>,
) {
    if let Some(view) = view {
        arrange(line, view, contents);
        return;
    }
    line.text = contents.remove("").unwrap_or_default();
    line.note = contents.remove("note").unwrap_or_default();
    line.texts.clear();
    line.view = None;
}

/// `line` laid out for `view`: the same line, shared, when that changes
/// nothing.
fn relaid(line: &SharedLine, view: Option<&SharedView>) -> SharedLine {
    let mut copied = (**line).clone();
    set_contents(&mut copied, view, line.contents());
    shared_unless_changed(line, copied)
}

/// `line` again if `edited` is the same, else `edited`, so that lines the
/// merge leaves alone stay shared with the document.
fn shared_unless_changed(line: &SharedLine, edited: SubtitleLine) -> SharedLine {
    if **line == edited {
        Arc::clone(line)
    } else {
        Arc::new(edited)
    }
}

/// The merged value, and whether both sides changed it differently (then
/// it is ours).
fn pick<'a, T: PartialEq + ?Sized>(base: &'a T, ours: &'a T, theirs: &'a T) -> (&'a T, bool) {
    if ours == theirs || theirs == base {
        (ours, false)
    } else if ours == base {
        (theirs, false)
    } else {
        (ours, true)
    }
}

// ---- aligning lines --------------------------------------------------------

#[derive(Clone, Copy)]
enum Stage {
    Full,
    Timing,
    Position,
}

/// Which line of `new` each line of `old` became: lines that are the same
/// first, then lines with the same timing, actor and style (their texts
/// edited), then whatever is left in a stretch of as many lines on both
/// sides (retimed).
fn align(old: &[SharedLine], new: &[SharedLine]) -> HashMap<usize, usize> {
    let mut found = HashMap::new();
    if old.len() == new.len() && old.iter().zip(new).all(|(a, b)| line_key(a) == line_key(b)) {
        return (0..old.len()).map(|i| (i, i)).collect();
    }
    let stages = [Stage::Full, Stage::Timing, Stage::Position];
    align_range(old, new, (0, old.len(), 0, new.len()), &stages, &mut found);
    found
}

fn align_by<K: Hash + Eq>(
    old: &[SharedLine],
    new: &[SharedLine],
    (old_start, old_end, new_start, new_end): (usize, usize, usize, usize),
    key: impl Fn(&SubtitleLine) -> K,
) -> Vec<(bool, usize, usize, usize, usize)> {
    let a: Vec<K> = old[old_start..old_end].iter().map(|l| key(l)).collect();
    let b: Vec<K> = new[new_start..new_end].iter().map(|l| key(l)).collect();
    opcodes(&a, &b)
}

fn align_range(
    old: &[SharedLine],
    new: &[SharedLine],
    range @ (old_start, old_end, new_start, new_end): (usize, usize, usize, usize),
    stages: &[Stage],
    found: &mut HashMap<usize, usize>,
) {
    let Some((stage, rest)) = stages.split_first() else {
        return;
    };
    let ops = match stage {
        Stage::Position => {
            if old_end - old_start == new_end - new_start {
                for offset in 0..old_end - old_start {
                    found.insert(old_start + offset, new_start + offset);
                }
            }
            return;
        }
        Stage::Full => align_by(old, new, range, line_key),
        Stage::Timing => align_by(old, new, range, timing_key),
    };
    for (equal, i1, i2, j1, j2) in ops {
        if equal {
            for offset in 0..i2 - i1 {
                found.insert(old_start + i1 + offset, new_start + j1 + offset);
            }
        } else if i1 < i2 && j1 < j2 {
            let inner = (
                old_start + i1,
                old_start + i2,
                new_start + j1,
                new_start + j2,
            );
            align_range(old, new, inner, rest, found);
        }
    }
}

// ---- merging lines ---------------------------------------------------------

struct LineMerge<'a> {
    base: &'a [SharedLine],
    ours: &'a [SharedLine],
    theirs: &'a [SharedLine],
    view: Option<&'a SharedView>,
    touched: &'a HashSet<usize>,
    merged: Vec<SharedLine>,
    mapping: HashMap<usize, usize>,
    kept: HashSet<usize>,
    conflicts: Vec<Conflict>,
    next_ours: usize,
    next_theirs: usize,
}

impl<'a> LineMerge<'a> {
    fn new(
        base: &'a DiskContent,
        ours: &'a DiskContent,
        theirs: &'a DiskContent,
        view: Option<&'a SharedView>,
        touched: &'a HashSet<usize>,
    ) -> Self {
        Self {
            base: &base.lines,
            ours: &ours.lines,
            theirs: &theirs.lines,
            view,
            touched,
            merged: Vec::new(),
            mapping: HashMap::new(),
            kept: HashSet::new(),
            conflicts: Vec::new(),
            next_ours: 0,
            next_theirs: 0,
        }
    }

    fn run(&mut self) {
        let (base, ours, theirs) = (self.base, self.ours, self.theirs);
        let (to_ours, to_theirs) = if base.len() == ours.len() && ours.len() == theirs.len() {
            let same: HashMap<usize, usize> = (0..base.len()).map(|i| (i, i)).collect();
            (same.clone(), same)
        } else {
            (align(base, ours), align(base, theirs))
        };
        for (index, base_line) in base.iter().enumerate() {
            let (mine, disk) = (to_ours.get(&index).copied(), to_theirs.get(&index).copied());
            self.insert_up_to(mine, disk);
            match (mine, disk) {
                (Some(m), Some(d)) => {
                    let line = self.merge_line(base_line, &ours[m], &theirs[d]);
                    self.keep(m, line);
                }
                (Some(m), None) => self.deleted_on_disk(base_line, m),
                (None, Some(d)) => self.deleted_here(base_line, d),
                (None, None) => {}
            }
            if let Some(m) = mine {
                self.next_ours = m + 1;
            }
            if let Some(d) = disk {
                self.next_theirs = d + 1;
            }
        }
        self.insert_up_to(Some(ours.len()), Some(theirs.len()));
    }

    /// Lines new on either side before the next lines both know: ours,
    /// then the file's, but not twice a line both added.
    fn insert_up_to(&mut self, mine: Option<usize>, disk: Option<usize>) {
        let mut added: Vec<LineKey> = Vec::new();
        if let Some(mine) = mine {
            for index in self.next_ours..mine {
                self.keep(index, relaid(&self.ours[index], self.view));
                added.push(line_key(&self.ours[index]));
            }
            self.next_ours = self.next_ours.max(mine);
        }
        if let Some(disk) = disk {
            for index in self.next_theirs..disk {
                let key = line_key(&self.theirs[index]);
                if let Some(at) = added.iter().position(|k| *k == key) {
                    added.remove(at);
                    continue;
                }
                self.merged.push(relaid(&self.theirs[index], self.view));
            }
            self.next_theirs = self.next_theirs.max(disk);
        }
    }

    fn keep(&mut self, index: usize, line: SharedLine) {
        self.mapping.insert(index, self.merged.len());
        self.kept.insert(index);
        self.merged.push(line);
    }

    fn deleted_on_disk(&mut self, base_line: &SubtitleLine, mine: usize) {
        let line = &self.ours[mine];
        if **line == *base_line && !self.touched.contains(&mine) {
            self.mapping.insert(mine, self.merged.len());
            return;
        }
        self.conflicts.push(Conflict {
            label: "line".into(),
            ours: excerpt(&line.text),
            theirs: "(deleted)".into(),
            index: Some(self.merged.len()),
            take: Take::DeleteLine,
        });
        self.keep(mine, relaid(line, self.view));
    }

    fn deleted_here(&mut self, base_line: &SubtitleLine, disk: usize) {
        let line = &self.theirs[disk];
        if **line == *base_line {
            return;
        }
        self.conflicts.push(Conflict {
            label: "line".into(),
            ours: "(deleted)".into(),
            theirs: excerpt(&line.text),
            index: Some(self.merged.len()),
            take: Take::InsertLine(relaid(line, self.view)),
        });
    }

    fn merge_line(
        &mut self,
        base: &SubtitleLine,
        ours: &SharedLine,
        theirs: &SubtitleLine,
    ) -> SharedLine {
        if theirs == base {
            // the file left it: ours as it is, already laid out for the
            // document's view
            return Arc::clone(ours);
        }
        let mut line = (**ours).clone();
        let index = self.merged.len();
        for field in LineField::ALL {
            let (mine, disk) = (field.get(ours), field.get(theirs));
            let original = field.get(base);
            let (value, clash) = pick(&original, &mine, &disk);
            field.set(&mut line, value);
            if clash {
                self.conflicts.push(Conflict {
                    label: field.name().to_owned(),
                    ours: field.show(&mine),
                    theirs: field.show(&disk),
                    index: Some(index),
                    take: Take::SetField(field, disk),
                });
            }
        }
        let (base_texts, our_texts, their_texts) =
            (base.contents(), ours.contents(), theirs.contents());
        let mut contents = BTreeMap::new();
        let keys = our_texts
            .keys()
            .chain(their_texts.keys().filter(|k| !our_texts.contains_key(*k)));
        let empty = String::new();
        for key in keys {
            let mine = our_texts.get(key).unwrap_or(&empty);
            let disk = their_texts.get(key).unwrap_or(&empty);
            let (value, clash) = pick(base_texts.get(key).unwrap_or(&empty), mine, disk);
            contents.insert(key.clone(), value.clone());
            if clash {
                self.conflicts.push(Conflict {
                    label: content_label(key, self.view),
                    ours: excerpt(mine),
                    theirs: excerpt(disk),
                    index: Some(index),
                    take: Take::SetText(key.clone(), disk.clone()),
                });
            }
        }
        set_contents(&mut line, self.view, contents);
        shared_unless_changed(ours, line)
    }
}

// ---- the rest of the document ----------------------------------------------

fn merge_mapping<V: PartialEq + Clone>(
    base: &OrderedMap<V>,
    ours: &OrderedMap<V>,
    theirs: &OrderedMap<V>,
    mut on_conflict: impl FnMut(&str, Option<&V>, Option<&V>),
) -> OrderedMap<V> {
    let mut merged = OrderedMap::default();
    let keys = ours.iter().map(|(k, _)| k).chain(
        theirs
            .iter()
            .map(|(k, _)| k)
            .filter(|k| ours.get(k).is_none()),
    );
    for key in keys {
        let (mine, disk) = (ours.get(key), theirs.get(key));
        let original = base.get(key);
        let (value, clash) = pick(&original, &mine, &disk);
        if let Some(value) = value {
            merged.insert(key, (*value).clone());
        }
        if clash {
            on_conflict(key, mine, disk);
        }
    }
    merged
}

fn merge_styles(
    base: &[AssStyle],
    ours: &[AssStyle],
    theirs: &[AssStyle],
    conflicts: &mut Vec<Conflict>,
) -> Vec<AssStyle> {
    let unique = |styles: &[AssStyle]| {
        styles.iter().map(|s| &s.name).collect::<HashSet<_>>().len() == styles.len()
    };
    if !(unique(base) && unique(ours) && unique(theirs)) {
        let (styles, clash) = pick(base, ours, theirs);
        if clash {
            let names = |styles: &[AssStyle]| {
                styles
                    .iter()
                    .map(|s| s.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            conflicts.push(Conflict {
                label: "styles".into(),
                ours: names(ours),
                theirs: names(theirs),
                index: None,
                take: Take::ReplaceStyles(theirs.to_vec()),
            });
        }
        return styles.to_vec();
    }
    let by_name =
        |styles: &'_ [AssStyle], name: &str| styles.iter().find(|s| s.name == name).cloned();
    let names = ours.iter().map(|s| &s.name).chain(
        theirs
            .iter()
            .map(|s| &s.name)
            .filter(|n| !ours.iter().any(|s| &s.name == *n)),
    );
    let mut merged = Vec::new();
    for name in names {
        let (old, mine, disk) = (
            by_name(base, name),
            by_name(ours, name),
            by_name(theirs, name),
        );
        if let (Some(old), Some(mine), Some(disk)) = (&old, &mine, &disk) {
            merged.push(merge_style(old, mine, disk, conflicts));
            continue;
        }
        let (value, clash) = pick(&old, &mine, &disk);
        if let Some(value) = value {
            merged.push(value.clone());
        }
        if clash {
            let (m, d) = style_difference(mine.as_ref(), disk.as_ref());
            conflicts.push(Conflict {
                label: format!("style {name}"),
                ours: m,
                theirs: d,
                index: None,
                take: Take::ReplaceStyle(name.clone(), disk.map(Box::new)),
            });
        }
    }
    merged
}

fn merge_style(
    base: &AssStyle,
    ours: &AssStyle,
    theirs: &AssStyle,
    conflicts: &mut Vec<Conflict>,
) -> AssStyle {
    let mut style = ours.clone();
    let (b, o, t) = (style_values(base), style_values(ours), style_values(theirs));
    for (((name, old), (_, mine)), (_, disk)) in b.iter().zip(&o).zip(&t) {
        let (value, clash) = pick(old, mine, disk);
        set_style_value(&mut style, name, value);
        if clash {
            conflicts.push(Conflict {
                label: format!("style {} {name}", ours.name),
                ours: excerpt(&mine.show()),
                theirs: excerpt(&disk.show()),
                index: None,
                take: Take::StyleField {
                    style: ours.name.clone(),
                    field: name,
                    value: StyleValueOwned(disk.clone()),
                },
            });
        }
    }
    style
}

fn style_difference(ours: Option<&AssStyle>, theirs: Option<&AssStyle>) -> (String, String) {
    let (Some(ours), Some(theirs)) = (ours, theirs) else {
        let word = |s: Option<&AssStyle>| {
            if s.is_none() {
                "(deleted)"
            } else {
                "(changed)"
            }
        };
        return (word(ours).into(), word(theirs).into());
    };
    let (mut mine, mut disk) = (Vec::new(), Vec::new());
    for ((name, a), (_, b)) in style_values(ours).into_iter().zip(style_values(theirs)) {
        if a != b {
            mine.push(format!("{name}={}", a.show()));
            disk.push(format!("{name}={}", b.show()));
        }
    }
    (mine.join(" "), disk.join(" "))
}

fn info_conflict(key: &str, ours: Option<&String>, theirs: Option<&String>) -> Conflict {
    let show = |v: Option<&String>| v.map_or("(deleted)".to_owned(), |v| excerpt(v));
    Conflict {
        label: format!("info {key}"),
        ours: show(ours),
        theirs: show(theirs),
        index: None,
        take: Take::Info(key.to_owned(), theirs.cloned()),
    }
}

fn count_of(items: Option<&Vec<String>>) -> String {
    items.map_or("(deleted)".to_owned(), |items| {
        format!("({} lines)", items.len())
    })
}

fn excerpt(text: &str) -> String {
    let text = text.replace('\n', "\u{23ce}");
    if text.chars().count() > EXCERPT_LENGTH {
        let head: String = text.chars().take(EXCERPT_LENGTH - 1).collect();
        return format!("{head}\u{2026}");
    }
    if text.is_empty() {
        "\"\"".to_owned()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, start: i64) -> SubtitleLine {
        SubtitleLine {
            text: text.to_owned(),
            start_time_ms: start,
            end_time_ms: start + 1000,
            ..SubtitleLine::default()
        }
    }

    fn base() -> DiskContent {
        let mut script_info = OrderedMap::default();
        script_info.insert("Title", "show".to_owned());
        script_info.insert("PlayResX", "1920".to_owned());
        DiskContent {
            lines: (0..4)
                .map(|i| line(&format!("line {i}"), i * 2000))
                .map(Arc::new)
                .collect(),
            styles: vec![
                AssStyle {
                    name: "Default".into(),
                    ..AssStyle::default()
                },
                AssStyle {
                    name: "Signs".into(),
                    ..AssStyle::default()
                },
            ],
            script_info,
            ..DiskContent::default()
        }
    }

    fn changed(change: impl FnOnce(&mut DiskContent)) -> DiskContent {
        let mut content = base();
        change(&mut content);
        content
    }

    fn texts(content: &DiskContent) -> Vec<&str> {
        content.lines.iter().map(|l| l.text.as_str()).collect()
    }

    fn run(ours: &DiskContent, theirs: &DiskContent) -> MergeResult {
        merge(&base(), ours, theirs, None, &HashSet::new())
    }

    #[test]
    fn merge_of_unchanged_sides_is_the_base() {
        let result = run(&base(), &base());
        assert!(result.content.same_as(&base()));
        assert!(result.conflicts.is_empty());
        let expected: HashMap<usize, usize> = (0..4).map(|i| (i, i)).collect();
        assert_eq!(result.mapping, expected);
    }

    #[test]
    fn lines_both_sides_added_in_one_place_come_once() {
        let add = |c: &mut DiskContent| c.lines.insert(2, Arc::new(line("same new line", 3000)));
        let result = run(&changed(add), &changed(add));
        assert_eq!(
            texts(&result.content),
            ["line 0", "line 1", "same new line", "line 2", "line 3"]
        );
    }

    #[test]
    fn retimed_line_aligns_by_position_when_others_come_and_go() {
        let ours = changed(|c| Arc::make_mut(&mut c.lines[1]).text = "mine".into());
        let theirs = changed(|c| {
            Arc::make_mut(&mut c.lines[1]).start_time_ms = 2500;
            c.lines.push(Arc::new(line("added", 9000)));
        });
        let result = run(&ours, &theirs);
        assert_eq!(
            texts(&result.content),
            ["line 0", "mine", "line 2", "line 3", "added"]
        );
        assert_eq!(result.content.lines[1].start_time_ms, 2500);
        assert!(result.conflicts.is_empty());
    }

    #[test]
    fn line_deleted_here_but_changed_on_disk_stays_deleted() {
        let ours = changed(|c| {
            c.lines.remove(1);
        });
        let theirs = changed(|c| Arc::make_mut(&mut c.lines[1]).text = "theirs".into());
        let result = run(&ours, &theirs);
        assert_eq!(texts(&result.content), ["line 0", "line 2", "line 3"]);
        let [conflict] = &result.conflicts[..] else {
            panic!("one conflict");
        };
        assert_eq!(
            (&*conflict.ours, &*conflict.theirs),
            ("(deleted)", "theirs")
        );
        let mut document = Document::new();
        document.subs.set_shared(result.content.lines.clone());
        assert!(!conflict.take(&mut document, None));
        assert!(conflict.take(&mut document, conflict.index));
        let got: Vec<&str> = document.subs.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(got, ["line 0", "theirs", "line 2", "line 3"]);
    }

    #[test]
    fn line_deleted_on_disk_unchanged_here_goes() {
        let ours = changed(|c| Arc::make_mut(&mut c.lines[3]).text = "mine".into());
        let theirs = changed(|c| {
            c.lines.remove(1);
        });
        let result = run(&ours, &theirs);
        assert_eq!(texts(&result.content), ["line 0", "line 2", "mine"]);
        assert_eq!(result.mapping[&1], 1);
        assert!(!result.kept.contains(&1));
        assert_eq!(result.mapping[&3], 2);
    }

    #[test]
    fn a_touched_line_the_file_deletes_stays() {
        let theirs = changed(|c| {
            c.lines.remove(1);
        });
        let touched = HashSet::from([1]);
        let result = merge(&base(), &base(), &theirs, None, &touched);
        assert_eq!(result.content.lines.len(), 4);
        assert_eq!(result.conflicts.len(), 1);
    }

    #[test]
    fn a_text_edited_on_both_sides_is_a_conflict_that_keeps_ours() {
        let ours = changed(|c| Arc::make_mut(&mut c.lines[2]).text = "mine".into());
        let theirs = changed(|c| Arc::make_mut(&mut c.lines[2]).text = "theirs".into());
        let result = run(&ours, &theirs);
        assert_eq!(result.content.lines[2].text, "mine");
        let mut document = Document::new();
        document.subs.set_shared(result.content.lines.clone());
        assert_eq!(result.conflicts[0].label, "text");
        assert!(result.conflicts[0].take(&mut document, Some(2)));
        assert_eq!(document.subs.line(2).text, "theirs");
    }

    #[test]
    fn styles_merge_by_name_field_by_field() {
        let ours = changed(|c| {
            c.styles[0].font_size = 30.0;
            c.styles[1].bold = 1;
        });
        let theirs = changed(|c| {
            c.styles[0].italic = 1;
            c.styles[1].bold = -1;
            c.styles.push(AssStyle {
                name: "Notes".into(),
                ..AssStyle::default()
            });
        });
        let result = run(&ours, &theirs);
        let [default, signs, notes] = &result.content.styles[..] else {
            panic!("three styles");
        };
        assert!((default.font_size - 30.0).abs() < f64::EPSILON);
        assert_eq!(default.italic, 1);
        assert_eq!(signs.bold, 1);
        assert_eq!(notes.name, "Notes");
        let [conflict] = &result.conflicts[..] else {
            panic!("one conflict");
        };
        assert_eq!(
            (&*conflict.label, &*conflict.ours, &*conflict.theirs),
            ("style Signs bold", "1", "-1")
        );
    }

    #[test]
    fn script_info_merges_by_key() {
        let ours = changed(|c| {
            c.script_info.insert("Title", "mine".into());
            c.script_info.insert("PlayResX", "1280".into());
        });
        let theirs = changed(|c| {
            c.script_info.insert("Title", "theirs".into());
            c.script_info.remove("PlayResX");
            c.script_info.insert("PlayResY", "1080".into());
        });
        let result = run(&ours, &theirs);
        let got: Vec<(&str, &str)> = result
            .content
            .script_info
            .iter()
            .map(|(k, v)| (k, v.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("Title", "mine"),
                ("PlayResX", "1280"),
                ("PlayResY", "1080")
            ]
        );
        let labels: Vec<&str> = result.conflicts.iter().map(|c| &*c.label).collect();
        assert_eq!(labels, ["info Title", "info PlayResX"]);
    }

    #[test]
    fn count_changed_lines_counts_changes_comings_and_goings() {
        let theirs = changed(|c| {
            c.lines.remove(0);
            Arc::make_mut(&mut c.lines[0]).text = "x".into();
        });
        assert_eq!(count_changed_lines(&base().lines, &theirs.lines), 2);
    }

    #[test]
    fn opcodes_match_difflib() {
        // difflib: a=abcde b=acdxe -> equal a, delete b, equal cd, replace -> x? (e equal)
        let (a, b): (Vec<char>, Vec<char>) = ("abcde".chars().collect(), "acdxe".chars().collect());
        assert_eq!(
            opcodes(&a, &b),
            [
                (true, 0, 1, 0, 1),
                (false, 1, 2, 1, 1),
                (true, 2, 4, 1, 3),
                (false, 4, 4, 3, 4),
                (true, 4, 5, 4, 5),
            ]
        );
    }

    #[test]
    fn field_conflict_names_the_field_and_takes_theirs() {
        let mut document = Document::new();
        document.subs.set_lines(vec![line("typed", 0)]);
        let conflict = field_conflict(
            0,
            &EditField::Text(String::new()),
            &FieldValue::Text("typed".into()),
            FieldValue::Text("disk".into()),
            None,
        );
        assert_eq!(
            (
                conflict.label.as_str(),
                conflict.ours.as_str(),
                conflict.theirs.as_str()
            ),
            ("text", "typed", "disk")
        );
        assert!(conflict.take(&mut document, Some(0)));
        assert_eq!(document.subs.line(0).text, "disk");
    }
}
