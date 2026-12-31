//! What changed, announced to the frontends.
//!
//! A frontend that redraws on every poll does the work whether or not
//! anything happened. [`ChangeBus`] lets the core say what changed
//! instead, in a few coarse [`Topic`]s, so a frontend can refresh just
//! those parts once per turn of its event loop.
//!
//! Python calls subscribers from whatever thread called `notify`. Here
//! `notify` only ORs the topics into a pending set; the frontend calls
//! [`ChangeBus::take`] once per frame or loop turn, on its own thread. A
//! worker thread owns a `Sender<Topic>` instead and the owner moves what
//! arrived into the bus with [`ChangeBus::receive`]; the only `Send`
//! piece is a waker such as egui's `request_repaint`.
//!
//! `Topic` is a hand-rolled flag set (a `u16` newtype) instead of the
//! `bitflags` crate: nine flags and four operators don't earn a
//! dependency.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::{BitAnd, BitOr, BitOrAssign, Not};

use std::sync::mpsc::Receiver;

use crate::document::languages::column_keys;
use crate::document::{LineId, SubsNamespace};
use crate::registers::RegisterName;
use crate::session::Core;
use crate::spellcheck::SpellChecker;
use crate::state::{ViewportState, VimMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Topic(u16);

impl Topic {
    pub const NONE: Self = Self(0);
    /// Lines, styles, script info: what undo records.
    pub const DOCUMENT: Self = Self(1 << 0);
    /// The current line, the selection, the open document, the tabs.
    pub const CURSOR: Self = Self(1 << 1);
    /// The mode, the pending keys and the count: the footer's sign.
    pub const MODE: Self = Self(1 << 2);
    /// Which lines the grid shows, the waveform's span and scroll, the
    /// document's view and columns, the search query that is highlighted.
    pub const VIEWPORT: Self = Self(1 << 3);
    /// Settings and theme.
    pub const SETTINGS: Self = Self(1 << 4);
    /// The playhead, play/pause, speed.
    pub const PLAYBACK: Self = Self(1 << 5);
    /// Video, audio, spectrogram and video band got loaded or changed.
    pub const MEDIA: Self = Self(1 << 6);
    /// Background jobs started, moved on or finished.
    pub const JOBS: Self = Self(1 << 7);
    /// The footer message.
    pub const FLASH: Self = Self(1 << 8);
    /// What is typed into: a popup, the command line, the field edit.
    pub const OVERLAY: Self = Self(1 << 9);

    /// Every topic.
    pub const ALL: Self = Self((1 << 10) - 1);

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether every topic of `other` is in `self`.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether `self` and `other` share a topic.
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

impl BitOr for Topic {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitAnd for Topic {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl Not for Topic {
    type Output = Self;
    fn not(self) -> Self {
        Self(!self.0 & Self::ALL.0)
    }
}

impl BitOrAssign for Topic {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

#[derive(Debug, Default)]
pub struct ChangeBus {
    pending: Topic,
}

impl ChangeBus {
    pub fn notify(&mut self, topics: Topic) {
        self.pending |= topics;
    }

    /// The topics noted since the last call, which are cleared.
    pub fn take(&mut self) -> Topic {
        std::mem::take(&mut self.pending)
    }

    /// Notes every topic that worker threads have sent so far.
    pub fn receive(&mut self, from_threads: &Receiver<Topic>) {
        while let Ok(topics) = from_threads.try_recv() {
            self.notify(topics);
        }
    }
}

/// What [`Snapshot::announce`] compares: a few copyable facts of the
/// core that a key press or a command can change, taken before it runs
/// and again after. Comparing them is what makes a topic mean something:
/// a motion that only moves the cursor announces [`Topic::CURSOR`] and
/// the viewport it scrolled, not a changed document.
///
/// What the editor announces itself as it happens (the flash, a
/// viewport top, the mode) is left to it; this catches the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    /// The active document and its edit count ([`Core::content_version`]).
    content: u64,
    document: Option<usize>,
    /// Every open document's path and unsaved mark, folded: what the tabs
    /// and the title show, which a save or a save-as changes without
    /// touching the content.
    files: u64,
    current: Option<usize>,
    /// The selection's anchor, active end and size.
    selection: Option<(usize, usize, usize)>,
    karaoke_boundary: Option<(LineId, usize)>,
    viewport: ViewportState,
    mode: VimMode,
    /// The lengths of the half typed keys, the counts, the pending
    /// operator and the macro recording, folded.
    pending: u64,
    /// Whether the mode is not plain normal mode: then the line being
    /// typed, the field or the popup may have changed in ways the
    /// editor does not compare, so the overlay is announced whatever
    /// else is seen.
    modal: bool,
    /// The search query, hashed.
    search: u64,
    /// The active document's view and text columns, hashed.
    view: u64,
    /// The spell checker's
    /// [`version`](crate::spellcheck::SpellChecker::version): the word
    /// lists and the dictionary.
    spell: Option<u64>,
}

fn hashed(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// A hash of each open document's source path and unsaved mark.
fn files_fingerprint(core: &Core) -> u64 {
    let mut hasher = DefaultHasher::new();
    for open in core.documents.iter() {
        open.document.source_path.hash(&mut hasher);
        open.history.is_modified().hash(&mut hasher);
    }
    hasher.finish()
}

impl Snapshot {
    pub fn take(core: &Core) -> Self {
        let editor = &core.editor;
        let input = &editor.modal.input;
        let open = core.documents.active();
        let subs = open.map(|open| &open.document.subs);
        Self {
            content: core.content_version(),
            document: core.documents.active_index(),
            files: files_fingerprint(core),
            current: subs.and_then(SubsNamespace::current_sub),
            selection: subs
                .and_then(|subs| subs.selection.as_ref())
                .map(|selection| (selection.anchor, selection.active, selection.len())),
            karaoke_boundary: editor.karaoke_boundary,
            viewport: editor.viewport,
            mode: editor.modal.mode,
            pending: hashed((
                input.keys.as_slice().len(),
                input.count,
                input.mid_count,
                input.operator.command,
                input.register.map(RegisterName::as_char),
                input.register_prompt,
                input.operator.count,
                input.operator.trigger.as_slice().len(),
                editor.modal.macros.recording(),
            )),
            modal: editor.modal.mode != VimMode::Normal,
            search: hashed(editor.search.highlighted()),
            view: open.map_or(0, |open| {
                hashed((&open.document.view, column_keys(&open.document)))
            }),
            spell: editor
                .services
                .spell
                .try_borrow()
                .ok()
                .and_then(|spell| spell.get().map(SpellChecker::version)),
        }
    }

    /// The topics in which `self` and `after` differ.
    pub fn topics_to(&self, after: &Self) -> Topic {
        let mut topics = Topic::NONE;
        if self.content != after.content
            || self.document != after.document
            || self.files != after.files
        {
            topics |= Topic::DOCUMENT;
        }
        if self.document != after.document
            || self.current != after.current
            || self.selection != after.selection
            || self.karaoke_boundary != after.karaoke_boundary
        {
            topics |= Topic::CURSOR;
        }
        if self.viewport != after.viewport {
            topics |= Topic::VIEWPORT;
        }
        if self.search != after.search || self.view != after.view {
            topics |= Topic::VIEWPORT;
        }
        if self.spell != after.spell {
            topics |= Topic::DOCUMENT;
        }
        if self.mode != after.mode || self.pending != after.pending {
            topics |= Topic::MODE;
        }
        if self.modal || after.modal {
            topics |= Topic::OVERLAY;
        }
        topics
    }

    /// Notes on the editor's bus what changed since `self`.
    pub fn announce(&self, core: &mut Core) {
        let topics = self.topics_to(&Self::take(core));
        core.editor.changes.notify(topics);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn topics_combine_like_flags() {
        let both = Topic::DOCUMENT | Topic::CURSOR;
        assert!(both.contains(Topic::DOCUMENT));
        assert!(!both.contains(Topic::MODE));
        assert!(both.intersects(Topic::CURSOR));
        assert!(!both.intersects(Topic::MEDIA));
        assert_eq!(both & Topic::CURSOR, Topic::CURSOR);
        assert!((both & Topic::MEDIA).is_empty());
    }

    #[test]
    fn all_holds_every_topic() {
        let each = [
            Topic::DOCUMENT,
            Topic::CURSOR,
            Topic::MODE,
            Topic::VIEWPORT,
            Topic::SETTINGS,
            Topic::PLAYBACK,
            Topic::MEDIA,
            Topic::JOBS,
            Topic::FLASH,
            Topic::OVERLAY,
        ];
        let folded = each.iter().fold(Topic::NONE, |acc, topic| acc | *topic);
        assert_eq!(folded, Topic::ALL);
    }

    #[test]
    fn take_returns_the_noted_topics_once() {
        let mut bus = ChangeBus::default();
        assert!(bus.take().is_empty());
        bus.notify(Topic::FLASH);
        bus.notify(Topic::DOCUMENT | Topic::MODE);
        assert_eq!(bus.take(), Topic::FLASH | Topic::DOCUMENT | Topic::MODE);
        assert!(bus.take().is_empty());
    }

    #[test]
    fn worker_threads_send_topics_over_a_channel() {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            sender.send(Topic::JOBS).unwrap();
            sender.send(Topic::MEDIA).unwrap();
        })
        .join()
        .unwrap();
        let mut bus = ChangeBus::default();
        bus.receive(&receiver);
        assert_eq!(bus.take(), Topic::JOBS | Topic::MEDIA);
    }

    /// What `line` announces, run in a fresh 5-line document.
    fn topics_of(line: &str) -> Topic {
        let (mut core, registry) = crate::cmd::testing::setup(5);
        core.editor.changes.take();
        crate::cmd::testing::ex(&mut core, &registry, line);
        core.editor.changes.take()
    }

    #[test]
    fn a_motion_announces_the_cursor_not_the_document() {
        let topics = topics_of("goto_absolute");
        assert!(topics.contains(Topic::CURSOR));
        assert!((topics & !(Topic::CURSOR | Topic::VIEWPORT)).is_empty());
    }

    #[test]
    fn an_edit_announces_the_document() {
        assert!(topics_of("sub_delete").contains(Topic::DOCUMENT));
    }

    #[test]
    fn a_command_that_changes_nothing_announces_nothing() {
        assert!(topics_of("goto_first").is_empty());
    }

    #[test]
    fn a_new_search_query_announces_the_viewport() {
        let (mut core, _registry) = crate::cmd::testing::setup(5);
        let before = Snapshot::take(&core);
        core.editor.search.query = "line".to_owned();
        assert_eq!(before.topics_to(&Snapshot::take(&core)), Topic::VIEWPORT);
    }

    #[test]
    fn a_new_view_announces_the_viewport() {
        let (mut core, _registry) = crate::cmd::testing::setup(5);
        let before = Snapshot::take(&core);
        core.documents.active_mut().unwrap().document.view =
            Some(("ja".to_owned(), "en".to_owned()).into());
        assert!(
            before
                .topics_to(&Snapshot::take(&core))
                .contains(Topic::VIEWPORT)
        );
    }

    #[test]
    fn a_pending_key_announces_the_mode_not_the_overlay() {
        let (mut core, _registry) = crate::cmd::testing::setup(5);
        let before = Snapshot::take(&core);
        core.editor.modal.input.keys.push("g");
        assert_eq!(before.topics_to(&Snapshot::take(&core)), Topic::MODE);
    }
}
