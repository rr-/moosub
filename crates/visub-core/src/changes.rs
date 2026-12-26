//! Port of bubblesub2/changes.py: what changed, announced to the
//! frontends.
//!
//! A frontend that redraws on every poll does the work whether or not
//! anything happened. [`ChangeBus`] lets the core say what changed
//! instead, in a few coarse [`Topic`]s, so a frontend can refresh just
//! those parts once per turn of its event loop. It is an
//! [`EventHook`] carrying a `Topic` set, nothing more.
//!
//! Python's `notify` may be called from any thread. Here the hook's
//! callbacks are `Send`, so a bus shared as `Arc<Mutex<ChangeBus>>` works
//! the same way: a subscriber must only note the topics and wake its own
//! thread.
//!
//! `Topic` is a hand-rolled flag set (a `u16` newtype) instead of the
//! `bitflags` crate: nine flags and four operators don't earn a
//! dependency.

use std::ops::{BitAnd, BitOr, BitOrAssign};

use crate::event_hook::EventHook;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Topic(u16);

impl Topic {
    pub const NONE: Self = Self(0);
    /// Lines, styles, script info: what undo records.
    pub const DOCUMENT: Self = Self(1 << 0);
    /// The current line, the selection, the open document, the tabs.
    pub const CURSOR: Self = Self(1 << 1);
    /// Mode, pending keys, command line, field edit, overlay, search.
    pub const MODE: Self = Self(1 << 2);
    /// Which lines the grid shows, the waveform's span and scroll.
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

    /// Every topic.
    pub const ALL: Self = Self((1 << 9) - 1);
    /// What one key press or command may touch.
    pub const INPUT: Self =
        Self(Self::DOCUMENT.0 | Self::CURSOR.0 | Self::MODE.0 | Self::VIEWPORT.0 | Self::FLASH.0);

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

impl BitOrAssign for Topic {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

#[derive(Debug, Default)]
pub struct ChangeBus {
    pub changed: EventHook<Topic>,
}

impl ChangeBus {
    pub fn notify(&mut self, topics: Topic) {
        self.changed.emit(&topics);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn topics_combine_like_flags() {
        let both = Topic::DOCUMENT | Topic::CURSOR;
        assert!(both.contains(Topic::DOCUMENT));
        assert!(!both.contains(Topic::MODE));
        assert!(both.intersects(Topic::INPUT));
        assert!(!both.intersects(Topic::MEDIA));
        assert_eq!(both & Topic::CURSOR, Topic::CURSOR);
        assert!((both & Topic::MEDIA).is_empty());
    }

    #[test]
    fn all_holds_every_topic_and_input_a_subset() {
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
        ];
        let folded = each.iter().fold(Topic::NONE, |acc, topic| acc | *topic);
        assert_eq!(folded, Topic::ALL);
        assert!(Topic::ALL.contains(Topic::INPUT));
        assert!(!Topic::INPUT.contains(Topic::MEDIA));
        assert!(!Topic::INPUT.contains(Topic::SETTINGS));
    }

    #[test]
    fn notify_reaches_subscribers_with_the_topics() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let mut bus = ChangeBus::default();
        bus.changed
            .subscribe(move |topics| sink.lock().unwrap().push(*topics));
        bus.notify(Topic::FLASH);
        bus.notify(Topic::DOCUMENT | Topic::MODE);
        assert_eq!(
            *seen.lock().unwrap(),
            [Topic::FLASH, Topic::DOCUMENT | Topic::MODE]
        );
    }
}
