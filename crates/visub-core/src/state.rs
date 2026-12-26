//! Port of bubblesub2/state.py: the editor's input modes and small view
//! states.
//!
//! Differences from Python: [`VimMode`] is the editor's mode only; the
//! keymap's own [`Mode`] adds `any` and `text_operator`, which are
//! binding sections, not modes, and [`VimMode::keymap_mode`] maps one onto
//! the other. A pending operator holds the operator's registry id, not
//! its name (see [`CommandId`](crate::cmd::CommandId)); its trigger
//! keys live in the input state's reused buffer.

use crate::keymap::Mode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum VimMode {
    #[default]
    Normal,
    Timing,
    Visual,
    OpPending,
    CommandLine,
    TextNormal,
    TextInsert,
    TextVisual,
    Overlay,
}

impl VimMode {
    pub const fn keymap_mode(self) -> Mode {
        match self {
            Self::Normal => Mode::Normal,
            Self::Timing => Mode::Timing,
            Self::Visual => Mode::Visual,
            Self::OpPending => Mode::OpPending,
            Self::CommandLine => Mode::CommandLine,
            Self::TextNormal => Mode::TextNormal,
            Self::TextInsert => Mode::TextInsert,
            Self::TextVisual => Mode::TextVisual,
            Self::Overlay => Mode::Overlay,
        }
    }

    /// As Python's `VimMode` values spell it (the bindings file's names).
    pub fn name(self) -> &'static str {
        self.keymap_mode().name()
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.name() == name)
    }

    pub const ALL: [Self; 9] = [
        Self::Normal,
        Self::Timing,
        Self::Visual,
        Self::OpPending,
        Self::CommandLine,
        Self::TextNormal,
        Self::TextInsert,
        Self::TextVisual,
        Self::Overlay,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewportState {
    pub top: usize,
    pub height: usize,
}

impl Default for ViewportState {
    fn default() -> Self {
        Self { top: 0, height: 24 }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchState {
    pub query: String,
    /// The last search went up (`?`, `#`): `n` goes on up, `N` down.
    pub backward: bool,
}

/// `times` as the time selection holds them: in order, and `None` when
/// empty.
pub fn as_time_selection(times: Option<(i64, i64)>) -> Option<(i64, i64)> {
    let (a, b) = times?;
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    (start != end).then_some((start.max(0), end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vim_mode_values_are_stable_strings() {
        let names: Vec<&str> = VimMode::ALL.iter().map(|mode| mode.name()).collect();
        assert_eq!(
            names,
            [
                "normal",
                "timing",
                "visual",
                "op_pending",
                "command_line",
                "text_normal",
                "text_insert",
                "text_visual",
                "overlay"
            ]
        );
        assert_eq!(VimMode::from_name("visual"), Some(VimMode::Visual));
        assert_eq!(VimMode::from_name("any"), None);
    }

    #[test]
    fn viewport_and_search_defaults() {
        assert_eq!(
            ViewportState::default(),
            ViewportState { top: 0, height: 24 }
        );
        let search = SearchState::default();
        assert!(search.query.is_empty() && !search.backward);
    }

    #[test]
    fn time_selection_is_ordered_and_empty_is_none() {
        assert_eq!(as_time_selection(Some((500, 100))), Some((100, 500)));
        assert_eq!(as_time_selection(Some((-5, 100))), Some((0, 100)));
        assert_eq!(as_time_selection(Some((7, 7))), None);
        assert_eq!(as_time_selection(None), None);
    }
}
