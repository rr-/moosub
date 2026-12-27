//! Port of bubblesub2/document/subtitle.py.
//!
//! Differences from Python: `kind` is a [`LineKind`] enum (a `"Dialogue"`
//! string per line would cost an allocation each); times are `i64`
//! milliseconds only (no `timedelta` properties); `contents()` returns a
//! sorted map where Python's dict keeps insertion order.

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

/// Where a multilingual line's texts are (see `document::languages`): the
/// language in `text`, and the language or note (`"note"`) in `note`.
pub type View = (String, String);

/// A view shared by the document and every line laid out for it, so a
/// line carries a pointer instead of two strings of its own.
pub type SharedView = Arc<View>;

/// Every non-empty text by language, with the note under `"note"`.
pub type Contents = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LineKind {
    #[default]
    Dialogue,
    Comment,
    /// Any other event type of the file, kept verbatim.
    Other(Box<str>),
}

impl LineKind {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Dialogue => "Dialogue",
            Self::Comment => "Comment",
            Self::Other(name) => name,
        }
    }
}

impl From<&str> for LineKind {
    fn from(name: &str) -> Self {
        match name {
            "Dialogue" => Self::Dialogue,
            "Comment" => Self::Comment,
            other => Self::Other(other.into()),
        }
    }
}

/// The line's rarely used strings: empty on nearly every line, so they
/// live behind one pointer ([`SubtitleLine::extras`]) instead of making
/// every line 112 bytes bigger.
#[derive(Debug, Clone, Default)]
pub struct LineExtras {
    pub effect: String,
    /// A function of the document's scripts that turns the line into the
    /// events shown and exported, as a call.
    pub postprocess: String,
    /// Which languages the line's text is already on screen in,
    /// overriding the document's header: `"ja"`, `"ja, en"`, or `"-"` for
    /// none; empty: the header decides.
    pub burned: String,
    /// Another .bsub whose lines this one stands for, shifted to its
    /// start and cut at its end; and per-edge corrections to that shift.
    pub include: String,
    pub snap: String,
}

impl PartialEq for LineExtras {
    fn eq(&self, other: &Self) -> bool {
        same_str(&self.effect, &other.effect)
            && same_str(&self.postprocess, &other.postprocess)
            && same_str(&self.burned, &other.burned)
            && same_str(&self.include, &other.include)
            && same_str(&self.snap, &other.snap)
    }
}

impl Eq for LineExtras {}

/// `a == b`, without calling `memcmp` for two empty strings.
///
/// An empty `String` points at the dangling address `0x1`, and glibc's
/// AVX-512 `memcmp` reads its operands with masked loads even for a
/// length of 0. A masked load from the unmapped first page takes a slow
/// microcode assist: about 90 ns a compare on Zen 4, which made comparing
/// two 10k-line documents take 6 ms, 4.5 of them in `LineExtras`' five
/// empty strings (measured; `memcmp` on an empty heap-backed string is
/// 3 ns). Most of a line's strings are empty, so the length goes first.
fn same_str(a: &str, b: &str) -> bool {
    a.len() == b.len() && (a.is_empty() || a == b)
}

static NO_EXTRAS: LazyLock<LineExtras> = LazyLock::new(LineExtras::default);
static DEFAULT_STYLE: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("Default"));

/// Which line a [`SubtitleLine`] is, across edits: Python follows a line
/// by the object itself (`is`), which an in-place edit keeps and a copy
/// does not. A line here is copied on write (`Arc::make_mut`), so the copy
/// carries the id along and an edited line stays the same line.
///
/// Every line made (`SubtitleLine::default()`, a parsed file, a struct
/// literal with `..SubtitleLine::default()`) draws a new id;
/// [`SubtitleLine::duplicate`] makes a new line from an old one. `Clone`
/// copies the id, so a clone put into the document next to its original
/// is the same line twice: duplicate instead. Ids are not saved in any
/// file format and play no part in equality.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LineId(NonZeroU64);

impl LineId {
    /// A new id, unique in the process.
    pub fn fresh() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        // 2^64 lines made would take centuries at a billion a second
        Self(NonZeroU64::new(id).expect("line ids ran out"))
    }
}

/// Equality is by content, see [`SubtitleLine::eq`]; there is no `Hash`.
/// The [`id`](SubtitleLine::id) is not content: it says which line this
/// is, not what it holds.
#[derive(Debug, Clone)]
pub struct SubtitleLine {
    /// Which line this is (see [`LineId`]): kept by `Clone` and by edits,
    /// new for [`SubtitleLine::duplicate`]. Public only so
    /// `..SubtitleLine::default()` works; don't assign it.
    pub id: LineId,
    pub kind: LineKind,
    pub layer: i32,
    /// Shared by the lines that use it: a style name is a few bytes
    /// said thousands of times.
    pub style: Arc<str>,
    pub actor: String,
    pub margin_l: i32,
    pub margin_r: i32,
    pub margin_v: i32,
    /// Use [`SubtitleLine::extras`] and [`SubtitleLine::extras_mut`]; public
    /// only so `..SubtitleLine::default()` works.
    pub extras: Option<Box<LineExtras>>,
    pub note: String,
    pub text: String,
    pub start_time_ms: i64,
    pub end_time_ms: i64,
    /// A multilingual document's other texts, by language (or `"note"`),
    /// sorted and without empty ones.
    pub texts: Vec<(String, String)>,
    /// Which texts are in `text` and `note`; `None` in a single-language
    /// document (and for a line just made, until it joins one).
    pub view: Option<SharedView>,
}

impl Default for SubtitleLine {
    fn default() -> Self {
        Self {
            id: LineId::fresh(),
            kind: LineKind::Dialogue,
            layer: 0,
            style: Arc::clone(&DEFAULT_STYLE),
            actor: String::new(),
            margin_l: 0,
            margin_r: 0,
            margin_v: 0,
            extras: None,
            note: String::new(),
            text: String::new(),
            start_time_ms: 0,
            end_time_ms: 5000,
            texts: Vec::new(),
            view: None,
        }
    }
}

impl SubtitleLine {
    /// The rarely used strings; all empty on a line that has none.
    pub fn extras(&self) -> &LineExtras {
        self.extras.as_deref().unwrap_or(&NO_EXTRAS)
    }

    /// The rarely used strings, to edit; allocates them on first use.
    pub fn extras_mut(&mut self) -> &mut LineExtras {
        self.extras.get_or_insert_with(Box::default)
    }

    /// A new line with the same content: Python's `copy.copy` or
    /// `dataclasses.replace` of a line, for paste, split and the like.
    /// [`Clone`] would keep the id and so make the same line twice.
    #[must_use]
    pub fn duplicate(&self) -> Self {
        Self {
            id: LineId::fresh(),
            ..self.clone()
        }
    }

    /// A default line holding `text`.
    pub fn with_text(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            ..Self::default()
        }
    }

    /// Every non-empty text by language, with the note under `"note"`;
    /// for a single-language line, its text under `""` and its note.
    /// Owned; [`SubtitleLine::entries`] borrows.
    pub fn contents(&self) -> Contents {
        self.entries()
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect()
    }

    /// The pairs of [`SubtitleLine::contents`], borrowed and unsorted.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        let (active, side) = self.active_and_side();
        self.texts
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .chain([(active, self.text.as_str()), (side, self.note.as_str())])
            .filter(|(_, value)| !value.is_empty())
    }

    /// The line's text in language `key` (or its note, for `"note"`);
    /// empty if it has none.
    pub fn text_in(&self, key: &str) -> &str {
        if key.is_empty() && self.view.is_some() {
            return "";
        }
        let (active, side) = self.active_and_side();
        if key == side {
            &self.note
        } else if key == active {
            &self.text
        } else {
            self.texts
                .iter()
                .find_map(|(name, text)| (name == key).then_some(text.as_str()))
                .unwrap_or("")
        }
    }

    /// The keys `text` and `note` stand for.
    pub fn active_and_side(&self) -> (&str, &str) {
        self.view
            .as_ref()
            .map_or(("", "note"), |view| (view.0.as_str(), view.1.as_str()))
    }

    fn same_fields(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.layer == other.layer
            && (Arc::ptr_eq(&self.style, &other.style) || same_str(&self.style, &other.style))
            && same_str(&self.actor, &other.actor)
            && self.margin_l == other.margin_l
            && self.margin_r == other.margin_r
            && self.margin_v == other.margin_v
            && self.start_time_ms == other.start_time_ms
            && self.end_time_ms == other.end_time_ms
            && match (&self.extras, &other.extras) {
                (None, None) => true,
                _ => self.extras() == other.extras(),
            }
    }
}

/// Equal when they hold the same content, wherever each keeps its texts:
/// switching language moves texts around without editing them.
impl PartialEq for SubtitleLine {
    fn eq(&self, other: &Self) -> bool {
        if !self.same_fields(other) {
            return false;
        }
        if self.view == other.view {
            return same_str(&self.text, &other.text)
                && same_str(&self.note, &other.note)
                && self.texts.len() == other.texts.len()
                && self
                    .texts
                    .iter()
                    .zip(&other.texts)
                    .all(|((ka, va), (kb, vb))| same_str(ka, kb) && same_str(va, vb));
        }
        let covered_by =
            |one: &Self, two: &Self| one.entries().all(|(key, value)| two.text_in(key) == value);
        covered_by(self, other) && covered_by(other, self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clone_is_the_same_line_and_a_duplicate_another_equal_one() {
        let line = SubtitleLine::with_text("a");
        let (clone, duplicate) = (line.clone(), line.duplicate());
        assert_eq!(clone.id, line.id);
        assert_ne!(duplicate.id, line.id);
        assert_eq!(duplicate, line);
        assert_ne!(SubtitleLine::default().id, SubtitleLine::default().id);
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "builds the Option the view field holds"
    )]
    fn view(active: &str, side: &str) -> Option<SharedView> {
        Some(Arc::new((active.to_owned(), side.to_owned())))
    }

    fn pair(key: &str, value: &str) -> (String, String) {
        (key.to_owned(), value.to_owned())
    }

    #[test]
    fn defaults_match_python() {
        let line = SubtitleLine::default();
        assert_eq!(line.kind.as_str(), "Dialogue");
        assert_eq!(&*line.style, "Default");
        assert_eq!((line.start_time_ms, line.end_time_ms), (0, 5000));
        assert_eq!(line.view, None);
    }

    #[test]
    fn kind_round_trips_through_its_name() {
        for name in ["Dialogue", "Comment", "Picture"] {
            assert_eq!(LineKind::from(name).as_str(), name);
        }
    }

    #[test]
    fn contents_of_a_single_language_line() {
        let mut line = SubtitleLine::with_text("hi");
        assert_eq!(line.contents(), Contents::from([pair("", "hi")]));
        line.note = "n".into();
        assert_eq!(
            line.contents(),
            Contents::from([pair("", "hi"), pair("note", "n")])
        );
        assert!(SubtitleLine::default().contents().is_empty());
    }

    #[test]
    fn contents_of_a_multilingual_line() {
        let line = SubtitleLine {
            text: "english".into(),
            note: "polish".into(),
            texts: vec![pair("ja", "nihongo"), pair("note", "a shout")],
            view: view("en", "pl"),
            ..SubtitleLine::default()
        };
        assert_eq!(
            line.contents(),
            Contents::from([
                pair("en", "english"),
                pair("pl", "polish"),
                pair("ja", "nihongo"),
                pair("note", "a shout"),
            ])
        );
    }

    #[test]
    fn equality_is_by_content_across_views() {
        let one = SubtitleLine {
            text: "en".into(),
            note: "pl".into(),
            texts: vec![pair("ja", "ja")],
            view: view("en", "pl"),
            ..SubtitleLine::default()
        };
        let moved = SubtitleLine {
            text: "pl".into(),
            note: "ja".into(),
            texts: vec![pair("en", "en")],
            view: view("pl", "ja"),
            ..SubtitleLine::default()
        };
        assert_eq!(one, moved);
        let edited = SubtitleLine {
            text: "PL".into(),
            ..moved
        };
        assert_ne!(one, edited);
    }

    #[test]
    fn equality_compares_every_plain_field() {
        let base = SubtitleLine::default();
        let edits: [fn(&mut SubtitleLine); 8] = [
            |l| l.kind = LineKind::Comment,
            |l| l.layer = 1,
            |l| l.style = "Sign".into(),
            |l| l.actor = "A".into(),
            |l| l.margin_v = 3,
            |l| l.extras_mut().snap = "s".into(),
            |l| l.end_time_ms = 1,
            |l| l.text = "x".into(),
        ];
        for edit in edits {
            let mut other = base.clone();
            edit(&mut other);
            assert_ne!(base, other);
        }
        assert_eq!(base, base.clone());
    }
}
