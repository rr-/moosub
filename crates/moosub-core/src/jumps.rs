//! The jump list (vim's `<c-o>` and `<c-i>`): the lines jumping motions
//! left, oldest first.
//!
//! A jump is a motion whose spec [`jumps`](crate::cmd::Spec::jumps)
//! (`gg`, `G`, `n`, `*`, `` `a ``) or a line number on the command line,
//! when it lands on another line. Entries are [`LineId`]s, so they follow
//! their lines through edits; a deleted line, or one of another document,
//! is skipped on the way back.
//!
//! As in vim, a jump from the middle of the list keeps the newer entries,
//! moving the line it left to the end, and going back from the newest
//! entry first remembers where it went from, so `<c-i>` returns there.

use crate::cmd::Moves;
use crate::document::{LineId, SubsNamespace};

/// How many lines the list keeps (vim keeps 100).
const CAPACITY: usize = 100;

/// The line a move to row `target` leaves, when the move is a jump
/// and goes to another line.
pub fn jump_from(subs: &SubsNamespace, target: usize, moves: Moves) -> Option<LineId> {
    let current = subs.current_sub()?;
    (moves == Moves::Jump && current != target).then(|| subs.line(current).id)
}

#[derive(Debug, Default)]
pub struct JumpList {
    entries: Vec<LineId>,
    /// Where `jump_older` and `jump_newer` stand: `entries.len()` while
    /// not walking the list.
    index: usize,
}

impl JumpList {
    /// The lines jumped from, oldest first.
    pub fn entries(&self) -> &[LineId] {
        &self.entries
    }

    /// A jump left `line`.
    pub fn push(&mut self, line: LineId) {
        self.entries.retain(|&entry| entry != line);
        self.entries.push(line);
        if self.entries.len() > CAPACITY {
            self.entries.remove(0);
        }
        self.index = self.entries.len();
    }

    /// The line `count` jumps back (`older`) or forward from `current`
    /// that is still in `subs`, its index there; `None` past either end.
    /// Lines no longer in `subs` are dropped on the way.
    pub fn step(
        &mut self,
        subs: &SubsNamespace,
        current: Option<LineId>,
        older: bool,
        count: usize,
    ) -> Option<usize> {
        if older
            && self.index == self.entries.len()
            && let Some(current) = current
        {
            self.push(current);
            self.index = self.entries.len() - 1;
        }
        let mut left = count;
        let mut index = self.index;
        loop {
            index = if older {
                index.checked_sub(1)?
            } else {
                Some(index + 1).filter(|&next| next < self.entries.len())?
            };
            let entry = self.entries[index];
            let Some(row) = subs.iter().position(|line| line.id == entry) else {
                continue;
            };
            if Some(entry) == current {
                continue;
            }
            left -= 1;
            if left == 0 {
                self.index = index;
                return Some(row);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::SubtitleLine;

    fn subs(lines: usize) -> SubsNamespace {
        SubsNamespace::new(
            (0..lines)
                .map(|i| SubtitleLine::with_text(&i.to_string()))
                .collect(),
        )
    }

    fn id(subs: &SubsNamespace, row: usize) -> LineId {
        subs.line(row).id
    }

    #[test]
    fn going_back_and_forth_walks_the_jumps() {
        let subs = subs(5);
        let mut jumps = JumpList::default();
        jumps.push(id(&subs, 0));
        jumps.push(id(&subs, 2));
        // standing on 4, the newest jump went from 2
        let at = |row| Some(id(&subs, row));
        assert_eq!(jumps.step(&subs, at(4), true, 1), Some(2));
        assert_eq!(jumps.step(&subs, at(2), true, 1), Some(0));
        assert_eq!(jumps.step(&subs, at(0), true, 1), None);
        assert_eq!(jumps.step(&subs, at(0), false, 1), Some(2));
        assert_eq!(jumps.step(&subs, at(2), false, 1), Some(4));
        assert_eq!(jumps.step(&subs, at(4), false, 1), None);
        assert_eq!(jumps.step(&subs, at(4), true, 2), Some(0));
    }

    #[test]
    fn lines_gone_from_the_document_are_skipped() {
        let mut lines = subs(4);
        let mut jumps = JumpList::default();
        jumps.push(id(&lines, 0));
        jumps.push(id(&lines, 1));
        let current = Some(id(&lines, 3));
        lines.remove(1);
        assert_eq!(jumps.step(&lines, current, true, 1), Some(0));
    }

    #[test]
    fn a_line_jumped_from_again_moves_to_the_end() {
        let subs = subs(3);
        let mut jumps = JumpList::default();
        jumps.push(id(&subs, 0));
        jumps.push(id(&subs, 1));
        jumps.push(id(&subs, 0));
        assert_eq!(jumps.entries, [id(&subs, 1), id(&subs, 0)]);
    }
}
