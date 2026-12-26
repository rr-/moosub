//! Port of bubblesub2/document/subtitle.py.
//!
//! Differences from Python: `kind` is a [`LineKind`] enum (a `"Dialogue"`
//! string per line would cost an allocation each); times are `i64`
//! milliseconds only (no `timedelta` properties); `contents()` returns a
//! sorted map where Python's dict keeps insertion order.

use std::collections::BTreeMap;

/// Where a multilingual line's texts are (see `document::languages`): the
/// language in `text`, and the language or note (`"note"`) in `note`.
pub type View = (String, String);

/// Every non-empty text by language, with the note under `"note"`.
pub type Contents = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LineKind {
    #[default]
    Dialogue,
    Comment,
    /// Any other event type of the file, kept verbatim.
    Other(String),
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
            other => Self::Other(other.to_owned()),
        }
    }
}

/// Equality is by content, see [`SubtitleLine::eq`]; there is no `Hash`.
#[derive(Debug, Clone)]
pub struct SubtitleLine {
    pub kind: LineKind,
    pub layer: i32,
    pub style: String,
    pub actor: String,
    pub margin_l: i32,
    pub margin_r: i32,
    pub margin_v: i32,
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
    pub note: String,
    pub text: String,
    pub start_time_ms: i64,
    pub end_time_ms: i64,
    /// A multilingual document's other texts, by language (or `"note"`),
    /// sorted and without empty ones.
    pub texts: Vec<(String, String)>,
    /// Which texts are in `text` and `note`; `None` in a single-language
    /// document (and for a line just made, until it joins one).
    pub view: Option<View>,
}

impl Default for SubtitleLine {
    fn default() -> Self {
        Self {
            kind: LineKind::Dialogue,
            layer: 0,
            style: "Default".to_owned(),
            actor: String::new(),
            margin_l: 0,
            margin_r: 0,
            margin_v: 0,
            effect: String::new(),
            postprocess: String::new(),
            burned: String::new(),
            include: String::new(),
            snap: String::new(),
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
            .map_or(("", "note"), |(active, side)| (active, side))
    }

    fn same_fields(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.layer == other.layer
            && self.style == other.style
            && self.actor == other.actor
            && self.margin_l == other.margin_l
            && self.margin_r == other.margin_r
            && self.margin_v == other.margin_v
            && self.effect == other.effect
            && self.postprocess == other.postprocess
            && self.burned == other.burned
            && self.include == other.include
            && self.snap == other.snap
            && self.start_time_ms == other.start_time_ms
            && self.end_time_ms == other.end_time_ms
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
            return self.text == other.text && self.note == other.note && self.texts == other.texts;
        }
        let covered_by =
            |one: &Self, two: &Self| one.entries().all(|(key, value)| two.text_in(key) == value);
        covered_by(self, other) && covered_by(other, self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[expect(
        clippy::unnecessary_wraps,
        reason = "builds the Option the view field holds"
    )]
    fn view(active: &str, side: &str) -> Option<View> {
        Some((active.to_owned(), side.to_owned()))
    }

    fn pair(key: &str, value: &str) -> (String, String) {
        (key.to_owned(), value.to_owned())
    }

    #[test]
    fn defaults_match_python() {
        let line = SubtitleLine::default();
        assert_eq!(line.kind.as_str(), "Dialogue");
        assert_eq!(line.style, "Default");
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
            |l| l.snap = "s".into(),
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
