//! Port of bubblesub2/document/selection.py.
//!
//! `indices` is a sorted, duplicate-free, non-empty `Vec<usize>` rather
//! than Python's `set`: `ordered_indices` borrows it with no work, and a
//! selection of n lines costs 8n bytes instead of a tree node each. The
//! price is an O(n) insert/remove, paid only by `toggle`. Because the
//! invariant (non-empty, sorted) matters, the field is private.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub active: usize,
    indices: Vec<usize>,
}

impl Selection {
    /// The visual range between `anchor` and `active`, both included.
    pub fn range(anchor: usize, active: usize) -> Self {
        let mut selection = Self {
            anchor,
            active,
            indices: Vec::new(),
        };
        selection.rebuild_visual_range();
        selection
    }

    /// A selection of exactly `indices` (any order, duplicates dropped);
    /// when none are given, the range between `anchor` and `active`, like
    /// Python's `__post_init__`.
    pub fn with_indices(
        anchor: usize,
        active: usize,
        indices: impl IntoIterator<Item = usize>,
    ) -> Self {
        let mut indices: Vec<usize> = indices.into_iter().collect();
        indices.sort_unstable();
        indices.dedup();
        if indices.is_empty() {
            return Self::range(anchor, active);
        }
        Self {
            anchor,
            active,
            indices,
        }
    }

    pub fn start(&self) -> usize {
        self.indices[0]
    }

    pub fn end(&self) -> usize {
        self.indices[self.indices.len() - 1]
    }

    pub fn normalized(&self) -> (usize, usize) {
        (self.start(), self.end())
    }

    pub fn contains(&self, index: usize) -> bool {
        self.indices.binary_search(&index).is_ok()
    }

    pub fn ordered_indices(&self) -> &[usize] {
        &self.indices
    }

    pub fn len(&self) -> usize {
        self.indices.len()
    }

    /// Never true: a selection holds at least one line.
    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn swap_ends(&mut self) {
        std::mem::swap(&mut self.anchor, &mut self.active);
        self.rebuild_visual_range();
    }

    pub fn rebuild_visual_range(&mut self) {
        let start = self.anchor.min(self.active);
        let end = self.anchor.max(self.active);
        self.indices.clear();
        self.indices.extend(start..=end);
    }

    /// Adds `index` if absent, removes it if present. Returns the new
    /// selection, `None` when it would be empty. Anchor and active become
    /// the lowest and highest index, like Python's toggle.
    pub fn toggled(mut self, index: usize) -> Option<Self> {
        match self.indices.binary_search(&index) {
            Ok(at) => {
                self.indices.remove(at);
            }
            Err(at) => self.indices.insert(at, index),
        }
        if self.indices.is_empty() {
            return None;
        }
        self.anchor = self.start();
        self.active = self.end();
        Some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_is_inclusive_whichever_end_is_first() {
        assert_eq!(Selection::range(1, 3).ordered_indices(), [1, 2, 3]);
        assert_eq!(Selection::range(3, 1).ordered_indices(), [1, 2, 3]);
        assert_eq!(Selection::range(2, 2).ordered_indices(), [2]);
    }

    #[test]
    fn explicit_indices_win_over_the_range() {
        let selection = Selection::with_indices(0, 9, [5, 1, 5]);
        assert_eq!(selection.ordered_indices(), [1, 5]);
        assert_eq!(selection.normalized(), (1, 5));
        assert!(selection.contains(5));
        assert!(!selection.contains(2));
    }

    #[test]
    fn no_indices_falls_back_to_the_range() {
        let selection = Selection::with_indices(4, 2, []);
        assert_eq!(selection.ordered_indices(), [2, 3, 4]);
    }

    #[test]
    fn swap_ends_keeps_the_range() {
        let mut selection = Selection::range(1, 3);
        selection.swap_ends();
        assert_eq!((selection.anchor, selection.active), (3, 1));
        assert_eq!(selection.ordered_indices(), [1, 2, 3]);
    }

    #[test]
    fn moving_the_active_end_needs_a_rebuild() {
        let mut selection = Selection::range(2, 2);
        selection.active = 4;
        assert_eq!(selection.ordered_indices(), [2]);
        selection.rebuild_visual_range();
        assert_eq!(selection.ordered_indices(), [2, 3, 4]);
    }

    #[test]
    fn toggled_adds_removes_and_empties() {
        let selection = Selection::range(1, 2).toggled(5).unwrap();
        assert_eq!(selection.ordered_indices(), [1, 2, 5]);
        assert_eq!((selection.anchor, selection.active), (1, 5));
        let selection = selection.toggled(1).unwrap();
        assert_eq!(selection.ordered_indices(), [2, 5]);
        assert_eq!(Selection::range(3, 3).toggled(3), None);
    }
}
