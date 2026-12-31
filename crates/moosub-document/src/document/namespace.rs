//! The document's subtitle namespace: its lines, the current line and the
//! selection.
//!
//! `current_sub` is private and read through [`SubsNamespace::current_sub`]:
//! every change goes through one setter that records a
//! [`SubsEvent::CurrentSubChanged`] in the namespace's [`Outbox`], which
//! Python only enforced by convention. The owner drains the outbox with
//! an `EventBus` (see `event_hook`); nothing is called from in here.
//!
//! `move_indices` finds the current line and the selected lines again
//! after the swaps by tracking where each original position ends up,
//! instead of searching for the line objects by identity as Python does:
//! positions need no search, and the result is the same (equal-looking
//! lines are never confused).
//!
//! Lines are shared, as Python's list shares its line objects: the
//! namespace holds `Arc<SubtitleLine>`s, so the undo mirror, undo steps,
//! the disk base and crash-recovery snapshots copy pointers instead of
//! lines. The list is private: reads go through [`SubsNamespace::lines`],
//! [`SubsNamespace::iter`] and [`SubsNamespace::line`]; an edit through
//! [`SubsNamespace::line_mut`] copies the line first only if something
//! else still holds it (`Arc::make_mut`), which also gives the edited line
//! a new pointer, so a holder can tell an edited line by `Arc::ptr_eq`.

use std::ops::RangeBounds;
use std::sync::Arc;

use crate::document::selection::Selection;
use crate::document::subtitle::SubtitleLine;
use moosub_base::event_hook::Outbox;

/// What a [`SubsNamespace`] mutator records for its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubsEvent {
    /// The current line changed to this one.
    CurrentSubChanged(Option<usize>),
}

#[derive(Debug, Default)]
pub struct SubsNamespace {
    lines: Vec<Arc<SubtitleLine>>,
    pub selection: Option<Selection>,
    /// The selection the lines' visual mode last ended with, for `gv`
    /// (`reselect_visual`): leaving visual mode clears
    /// [`selection`](Self::selection), as neovim does.
    pub last_visual: Option<Selection>,
    current_sub: Option<usize>,
    /// Events recorded since the owner last drained it.
    pub outbox: Outbox<SubsEvent>,
}

impl SubsNamespace {
    /// A namespace over `lines`, on the first one if there is any.
    pub fn new(lines: Vec<SubtitleLine>) -> Self {
        // not `collect()`: that would reuse `lines`' buffer, 184 B a slot,
        // for 8-byte pointers and keep it whole
        let mut shared = Vec::with_capacity(lines.len());
        shared.extend(lines.into_iter().map(Arc::new));
        Self::from_shared(shared)
    }

    /// A namespace over lines that may be held elsewhere too.
    pub fn from_shared(lines: Vec<Arc<SubtitleLine>>) -> Self {
        let mut subs = Self {
            lines,
            ..Self::default()
        };
        if !subs.is_empty() {
            subs.set_current_sub(Some(0));
        }
        subs
    }

    pub const fn current_sub(&self) -> Option<usize> {
        self.current_sub
    }

    fn set_current_sub(&mut self, value: Option<usize>) {
        let changed = value != self.current_sub;
        self.current_sub = value;
        if !changed {
            return;
        }
        // The event carries state, not history: a newer one replaces an
        // undrained older one, so the outbox stays bounded.
        match self.outbox.last_mut() {
            Some(SubsEvent::CurrentSubChanged(queued)) => *queued = value,
            None => self.outbox.push(SubsEvent::CurrentSubChanged(value)),
        }
    }

    pub fn count(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// The lines as shared pointers, to keep or compare by pointer.
    pub fn lines(&self) -> &[Arc<SubtitleLine>] {
        &self.lines
    }

    /// The lines, in order.
    pub fn iter(
        &self,
    ) -> impl DoubleEndedIterator<Item = &SubtitleLine> + ExactSizeIterator + Clone {
        self.lines.iter().map(|line| &**line)
    }

    /// The line at `index`.
    ///
    /// # Panics
    ///
    /// If `index` is out of range, as slice indexing does.
    pub fn line(&self, index: usize) -> &SubtitleLine {
        &self.lines[index]
    }

    pub fn get(&self, index: usize) -> Option<&SubtitleLine> {
        self.lines.get(index).map(|line| &**line)
    }

    /// The line at `index`, to edit; copied first if it is shared.
    ///
    /// # Panics
    ///
    /// If `index` is out of range, as slice indexing does.
    pub fn line_mut(&mut self, index: usize) -> &mut SubtitleLine {
        Arc::make_mut(&mut self.lines[index])
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut SubtitleLine> {
        self.lines.get_mut(index).map(Arc::make_mut)
    }

    /// Every line, to edit: copies each shared one, so prefer
    /// [`SubsNamespace::line_mut`] on the lines that change.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut SubtitleLine> {
        self.lines.iter_mut().map(Arc::make_mut)
    }

    pub fn push(&mut self, line: SubtitleLine) {
        self.lines.push(Arc::new(line));
    }

    /// Inserts `line` as it is at `index`; leaves the current line and
    /// the selection (see [`SubsNamespace::insert_line`] for the command).
    ///
    /// # Panics
    ///
    /// If `index` is past the end, as `Vec::insert` does.
    pub fn insert(&mut self, index: usize, line: SubtitleLine) {
        self.lines.insert(index, Arc::new(line));
    }

    /// Removes the line at `index`; leaves the current line and the
    /// selection.
    ///
    /// # Panics
    ///
    /// If `index` is out of range, as `Vec::remove` does.
    pub fn remove(&mut self, index: usize) -> Arc<SubtitleLine> {
        self.lines.remove(index)
    }

    /// The list itself, for the undo history, which moves lines between
    /// the document and its steps without looking into them.
    pub(crate) const fn shared_mut(&mut self) -> &mut Vec<Arc<SubtitleLine>> {
        &mut self.lines
    }

    /// The lines, moved out.
    pub fn into_lines(self) -> Vec<Arc<SubtitleLine>> {
        self.lines
    }

    /// Replaces every line; leaves the current line and the selection.
    pub fn set_lines(&mut self, lines: impl IntoIterator<Item = SubtitleLine>) {
        self.lines.clear();
        self.lines.extend(lines.into_iter().map(Arc::new));
    }

    /// [`set_lines`](Self::set_lines) with lines shared with someone else
    /// (a disk base, the undo history), which stay shared.
    pub fn set_shared(&mut self, lines: Vec<Arc<SubtitleLine>>) {
        self.lines = lines;
    }

    pub fn reserve_exact(&mut self, additional: usize) {
        self.lines.reserve_exact(additional);
    }

    /// Replaces `range` with `with`, returning the lines taken out; leaves
    /// the current line and the selection.
    pub fn splice(
        &mut self,
        range: impl RangeBounds<usize>,
        with: impl IntoIterator<Item = Arc<SubtitleLine>>,
    ) -> Vec<Arc<SubtitleLine>> {
        self.lines.splice(range, with).collect()
    }

    pub fn clamp_index(&self, index: usize) -> usize {
        index.min(self.lines.len().saturating_sub(1))
    }

    pub fn effective_range(&self) -> Option<(usize, usize)> {
        if let Some(selection) = &self.selection {
            return Some(selection.normalized());
        }
        if self.lines.is_empty() {
            return None;
        }
        let current = self.clamp_index(self.current_sub?);
        Some((current, current))
    }

    /// The lines a command works on: the selected ones, else the current
    /// one (none on an empty document).
    pub fn target_indices(&self) -> Vec<usize> {
        if let Some(selection) = &self.selection {
            return selection.ordered_indices().to_vec();
        }
        match self.current_sub {
            Some(current) if !self.lines.is_empty() => vec![self.clamp_index(current)],
            _ => Vec::new(),
        }
    }

    pub fn set_current(&mut self, index: Option<usize>) {
        match index {
            Some(index) if !self.lines.is_empty() => {
                self.set_current_sub(Some(self.clamp_index(index)));
            }
            _ => self.set_current_sub(None),
        }
    }

    /// Moves the current line by `delta`, clamped; `None` on an empty
    /// document. Python's `index + delta` may be negative, hence `isize`.
    pub fn move_current(&mut self, delta: isize) -> Option<usize> {
        if self.lines.is_empty() {
            self.set_current_sub(None);
            return None;
        }
        let base = self.current_sub.unwrap_or(0);
        let target = base.saturating_add_signed(delta);
        self.set_current_sub(Some(self.clamp_index(target)));
        self.current_sub
    }

    pub fn goto(&mut self, index: usize) -> Option<usize> {
        if self.lines.is_empty() {
            self.set_current_sub(None);
            return None;
        }
        self.set_current_sub(Some(self.clamp_index(index)));
        self.current_sub
    }

    /// Inserts `line` (or a fresh one) at `index`, clamped, timed to fit
    /// between its neighbours; makes it current and drops the selection.
    pub fn insert_line(&mut self, index: usize, line: Option<SubtitleLine>) -> usize {
        let insert_at = index.min(self.lines.len());
        let mut line = line.unwrap_or_default();
        (line.start_time_ms, line.end_time_ms) = self.timing_for_insert(insert_at);
        self.lines.insert(insert_at, Arc::new(line));
        self.set_current_sub(Some(insert_at));
        self.selection = None;
        insert_at
    }

    fn timing_for_insert(&self, insert_at: usize) -> (i64, i64) {
        let start = insert_at
            .checked_sub(1)
            .map_or(0, |before| self.lines[before].end_time_ms);
        let mut end = start + 5000;
        if let Some(after) = self.lines.get(insert_at) {
            end = end.min(after.start_time_ms);
        }
        (start, end.max(start))
    }

    /// Deletes `start..=end` (either order, both clamped).
    pub fn delete_range(&mut self, start: usize, end: usize) {
        if self.lines.is_empty() {
            self.set_current_sub(None);
            self.selection = None;
            return;
        }
        let (a, b) = (self.clamp_index(start), self.clamp_index(end));
        let (first, last) = (a.min(b), a.max(b));
        // one drain, not a list of the lines to remove: `d5000j` is not
        // 5000 numbers
        self.lines.drain(first..=last);
        self.selection = None;
        if self.lines.is_empty() {
            self.set_current_sub(None);
        } else {
            self.set_current_sub(Some(first.min(self.lines.len() - 1)));
        }
    }

    /// Deletes the lines at `indices` (out-of-range ones are ignored),
    /// drops the selection, and leaves the current line at the first
    /// deleted position, or the last line if that is gone.
    pub fn delete_indices(&mut self, indices: impl IntoIterator<Item = usize>) {
        if self.lines.is_empty() {
            self.set_current_sub(None);
            self.selection = None;
            return;
        }
        let mut doomed: Vec<usize> = indices
            .into_iter()
            .filter(|&index| index < self.lines.len())
            .collect();
        doomed.sort_unstable();
        doomed.dedup();
        let Some(&lowest) = doomed.first() else {
            return;
        };
        let mut position = 0;
        let mut next_doomed = doomed.iter().copied().peekable();
        self.lines.retain(|_| {
            let keep = next_doomed.next_if_eq(&position).is_none();
            position += 1;
            keep
        });
        self.selection = None;
        if self.lines.is_empty() {
            self.set_current_sub(None);
            return;
        }
        // Python subtracts "deleted at or before the lowest" minus one,
        // which is always zero: the lowest is the only one at or before it.
        self.set_current_sub(Some(lowest.min(self.lines.len() - 1)));
    }

    /// Moves the given lines up (`direction = -1`) or down (`1`) by
    /// exactly one slot each, preserving their relative order and swapping
    /// past whichever single line currently occupies that slot.
    ///
    /// Only reorders `lines`; each moved line keeps its own start/end
    /// times, as `sub-move` does. Returns whether anything
    /// moved (a no-op at either edge returns `false`). The current line
    /// and the selection follow their lines.
    pub fn move_indices(
        &mut self,
        indices: impl IntoIterator<Item = usize>,
        direction: i32,
    ) -> bool {
        let count = self.lines.len();
        if count == 0 || !matches!(direction, -1 | 1) {
            return false;
        }
        let mut ordered: Vec<usize> = indices.into_iter().filter(|&i| i < count).collect();
        ordered.sort_unstable();
        ordered.dedup();
        let (Some(&first), Some(&last)) = (ordered.first(), ordered.last()) else {
            return false;
        };
        if (direction < 0 && first == 0) || (direction > 0 && last == count - 1) {
            return false;
        }
        // origin[new position] = the position the line there started at
        let mut origin: Vec<usize> = (0..count).collect();
        if direction > 0 {
            // later lines first, so a block doesn't trample itself
            ordered.reverse();
        }
        for &index in &ordered {
            let target = index.wrapping_add_signed(direction as isize);
            self.lines.swap(index, target);
            origin.swap(index, target);
        }
        let mut now_at = vec![0; count];
        for (new, &old) in origin.iter().enumerate() {
            now_at[old] = new;
        }
        if let Some(current) = self.current_sub.filter(|&c| c < count) {
            self.set_current_sub(Some(now_at[current]));
        }
        if let Some(selection) = &self.selection {
            let moved: Vec<usize> = selection
                .ordered_indices()
                .iter()
                .map(|&old| now_at[old])
                .collect();
            let low = moved.iter().copied().min().unwrap_or(0);
            let high = moved.iter().copied().max().unwrap_or(0);
            self.selection = Some(Selection::with_indices(low, high, moved));
        }
        true
    }

    pub fn set_visual_active(&mut self, index: usize) {
        match &mut self.selection {
            None => self.selection = Some(Selection::range(index, index)),
            Some(selection) => {
                selection.active = index;
                selection.rebuild_visual_range();
            }
        }
    }

    pub fn toggle_current_in_selection(&mut self) {
        let Some(current) = self.current_sub else {
            return;
        };
        if self.lines.is_empty() {
            return;
        }
        let current = self.clamp_index(current);
        self.selection = match self.selection.take() {
            None => Some(Selection::range(current, current)),
            Some(selection) => selection.toggled(current),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    use moosub_base::event_hook::EventBus;

    fn lines(labels: &[&str]) -> Vec<SubtitleLine> {
        labels
            .iter()
            .map(|label| SubtitleLine::with_text(label))
            .collect()
    }

    fn texts(subs: &SubsNamespace) -> Vec<&str> {
        subs.iter().map(|line| line.text.as_str()).collect()
    }

    #[test]
    fn move_indices_swaps_single_line_down() {
        let mut subs = SubsNamespace::new(lines(&["a", "b", "c"]));
        subs.set_current(Some(0));
        assert!(subs.move_indices([0], 1));
        assert_eq!(texts(&subs), ["b", "a", "c"]);
        assert_eq!(subs.current_sub(), Some(1));
    }

    #[test]
    fn move_indices_swaps_single_line_up() {
        let mut subs = SubsNamespace::new(lines(&["a", "b", "c"]));
        subs.set_current(Some(2));
        assert!(subs.move_indices([2], -1));
        assert_eq!(texts(&subs), ["a", "c", "b"]);
        assert_eq!(subs.current_sub(), Some(1));
    }

    #[test]
    fn move_indices_is_a_noop_at_the_edges() {
        for (index, direction) in [(0, -1), (2, 1)] {
            let mut subs = SubsNamespace::new(lines(&["a", "b", "c"]));
            assert!(!subs.move_indices([index], direction));
            assert_eq!(texts(&subs), ["a", "b", "c"]);
        }
    }

    #[test]
    fn move_indices_keeps_contiguous_block_together_and_tracks_selection() {
        let mut subs = SubsNamespace::new(lines(&["a", "b", "c", "d"]));
        subs.set_visual_active(0);
        subs.selection.as_mut().unwrap().active = 1;
        subs.selection.as_mut().unwrap().rebuild_visual_range();
        assert!(subs.move_indices([0, 1], 1));
        assert_eq!(texts(&subs), ["c", "a", "b", "d"]);
        assert_eq!(subs.selection.as_ref().unwrap().ordered_indices(), [1, 2]);
    }

    #[test]
    fn move_indices_moves_non_contiguous_selection_independently() {
        let mut subs = SubsNamespace::new(lines(&["a", "b", "c", "d"]));
        assert!(subs.move_indices([0, 2], 1));
        assert_eq!(texts(&subs), ["b", "a", "d", "c"]);
    }

    #[test]
    fn move_indices_does_not_change_line_timings() {
        let mut first = SubtitleLine::with_text("a");
        (first.start_time_ms, first.end_time_ms) = (0, 1000);
        let mut second = SubtitleLine::with_text("b");
        (second.start_time_ms, second.end_time_ms) = (1000, 2000);
        let mut subs = SubsNamespace::new(vec![first, second]);
        subs.move_indices([0], 1);
        let timings: Vec<_> = subs
            .iter()
            .map(|l| (l.text.as_str(), l.start_time_ms, l.end_time_ms))
            .collect();
        assert_eq!(timings, [("b", 1000, 2000), ("a", 0, 1000)]);
    }

    #[test]
    fn move_indices_tells_identical_lines_apart() {
        // three blank lines: current follows its own line, not an equal one
        let mut subs = SubsNamespace::new(lines(&["", "", ""]));
        subs.set_current(Some(1));
        subs.move_indices([0], 1);
        assert_eq!(subs.current_sub(), Some(0));
    }

    #[test]
    fn move_indices_rejects_bad_input() {
        let mut subs = SubsNamespace::new(lines(&["a", "b"]));
        assert!(!subs.move_indices([0], 0));
        assert!(!subs.move_indices([], 1));
        assert!(!subs.move_indices([9], 1));
        assert!(!SubsNamespace::default().move_indices([0], 1));
    }

    #[test]
    fn new_starts_on_the_first_line() {
        assert_eq!(SubsNamespace::new(lines(&["a"])).current_sub(), Some(0));
        assert_eq!(SubsNamespace::default().current_sub(), None);
    }

    #[test]
    fn current_sub_changed_fires_only_on_change() {
        let mut subs = SubsNamespace::new(lines(&["a", "b", "c"]));
        let mut bus = EventBus::<SubsNamespace, SubsEvent>::new();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&seen);
        bus.subscribe(move |_, SubsEvent::CurrentSubChanged(value)| sink.borrow_mut().push(*value));
        bus.dispatch(&mut subs, |subs| &mut subs.outbox).unwrap(); // the initial move to 0
        seen.borrow_mut().clear();
        subs.set_current(Some(0)); // unchanged
        bus.dispatch(&mut subs, |subs| &mut subs.outbox).unwrap();
        assert!(seen.borrow().is_empty());
        subs.goto(2);
        bus.dispatch(&mut subs, |subs| &mut subs.outbox).unwrap();
        subs.move_current(-1);
        bus.dispatch(&mut subs, |subs| &mut subs.outbox).unwrap();
        subs.move_current(-9);
        bus.dispatch(&mut subs, |subs| &mut subs.outbox).unwrap();
        subs.set_current(None);
        bus.dispatch(&mut subs, |subs| &mut subs.outbox).unwrap();
        assert_eq!(*seen.borrow(), [Some(2), Some(1), Some(0), None]);
    }

    #[test]
    fn undrained_current_sub_events_coalesce() {
        let mut subs = SubsNamespace::new(lines(&["a", "b", "c"]));
        for _ in 0..1000 {
            subs.goto(2);
            subs.goto(1);
        }
        assert_eq!(subs.outbox.len(), 1);
        assert_eq!(
            subs.outbox.as_slice(),
            [SubsEvent::CurrentSubChanged(Some(1))]
        );
    }

    #[test]
    fn navigation_clamps_and_survives_empty_documents() {
        let mut subs = SubsNamespace::new(lines(&["a", "b", "c"]));
        assert_eq!(subs.goto(99), Some(2));
        assert_eq!(subs.move_current(5), Some(2));
        assert_eq!(subs.move_current(-1), Some(1));
        subs.set_current(Some(50));
        assert_eq!(subs.current_sub(), Some(2));
        let mut empty = SubsNamespace::default();
        assert_eq!(empty.goto(3), None);
        assert_eq!(empty.move_current(1), None);
        empty.set_current(Some(0));
        assert_eq!(empty.current_sub(), None);
        assert_eq!(empty.clamp_index(7), 0);
    }

    #[test]
    fn effective_range_and_targets() {
        let mut subs = SubsNamespace::new(lines(&["a", "b", "c", "d"]));
        assert_eq!(subs.effective_range(), Some((0, 0)));
        assert_eq!(subs.target_indices(), [0]);
        subs.selection = Some(Selection::with_indices(1, 3, [1, 3]));
        assert_eq!(subs.effective_range(), Some((1, 3)));
        assert_eq!(subs.target_indices(), [1, 3]);
        let empty = SubsNamespace::default();
        assert_eq!(empty.effective_range(), None);
        assert!(empty.target_indices().is_empty());
    }

    #[test]
    fn insert_line_times_it_between_its_neighbours() {
        let mut first = SubtitleLine::with_text("a");
        first.end_time_ms = 1000;
        let mut second = SubtitleLine::with_text("b");
        second.start_time_ms = 1200;
        let mut subs = SubsNamespace::new(vec![first, second]);
        subs.selection = Some(Selection::range(0, 1));
        let at = subs.insert_line(1, Some(SubtitleLine::with_text("new")));
        assert_eq!(at, 1);
        assert_eq!(
            (subs.line(1).start_time_ms, subs.line(1).end_time_ms),
            (1000, 1200)
        );
        assert_eq!(subs.current_sub(), Some(1));
        assert!(subs.selection.is_none());
    }

    #[test]
    fn insert_line_at_the_ends() {
        let mut subs = SubsNamespace::default();
        subs.insert_line(7, None);
        assert_eq!(
            (subs.line(0).start_time_ms, subs.line(0).end_time_ms),
            (0, 5000)
        );
        let last = SubtitleLine {
            end_time_ms: 9000,
            ..SubtitleLine::default()
        };
        *subs.line_mut(0) = last;
        subs.insert_line(99, None);
        assert_eq!(
            (subs.line(1).start_time_ms, subs.line(1).end_time_ms),
            (9000, 14000)
        );
        // before a line that starts earlier than the room allows
        subs.line_mut(0).start_time_ms = 0;
        subs.insert_line(0, None);
        assert_eq!(
            (subs.line(0).start_time_ms, subs.line(0).end_time_ms),
            (0, 0)
        );
    }

    #[test]
    fn delete_indices_picks_the_next_current_line() {
        let cases: [(&[usize], &[&str], Option<usize>); 5] = [
            (&[1], &["a", "c", "d"], Some(1)),
            (&[3], &["a", "b", "c"], Some(2)),
            (&[0, 2], &["b", "d"], Some(0)),
            (&[9], &["a", "b", "c", "d"], Some(0)),
            (&[0, 1, 2, 3], &[], None),
        ];
        for (doomed, left, current) in cases {
            let mut subs = SubsNamespace::new(lines(&["a", "b", "c", "d"]));
            subs.selection = Some(Selection::range(0, 1));
            subs.delete_indices(doomed.iter().copied());
            assert_eq!(texts(&subs), left, "{doomed:?}");
            assert_eq!(subs.current_sub(), current, "{doomed:?}");
            // an out-of-range-only delete changes nothing, selection included
            assert_eq!(subs.selection.is_some(), doomed == [9], "{doomed:?}");
        }
    }

    #[test]
    fn delete_range_takes_either_order_and_clamps() {
        let mut subs = SubsNamespace::new(lines(&["a", "b", "c", "d"]));
        subs.delete_range(2, 1);
        assert_eq!(texts(&subs), ["a", "d"]);
        subs.delete_range(1, 50);
        assert_eq!(texts(&subs), ["a"]);
        subs.delete_range(0, 0);
        assert!(subs.is_empty());
        subs.delete_range(0, 0);
        assert_eq!(subs.current_sub(), None);
    }

    #[test]
    fn visual_selection_and_toggling() {
        let mut subs = SubsNamespace::new(lines(&["a", "b", "c", "d"]));
        subs.toggle_current_in_selection();
        assert_eq!(subs.selection.as_ref().unwrap().ordered_indices(), [0]);
        subs.goto(2);
        subs.toggle_current_in_selection();
        assert_eq!(subs.selection.as_ref().unwrap().ordered_indices(), [0, 2]);
        subs.toggle_current_in_selection();
        subs.goto(0);
        subs.toggle_current_in_selection();
        assert!(subs.selection.is_none());
        subs.set_visual_active(1);
        assert_eq!(subs.selection.as_ref().unwrap().ordered_indices(), [1]);
        subs.set_visual_active(3);
        assert_eq!(
            subs.selection.as_ref().unwrap().ordered_indices(),
            [1, 2, 3]
        );
    }
}
