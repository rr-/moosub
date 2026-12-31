//! The undo stack.
//!
//! A simple design snapshots the whole document before and after every command
//! (a shallow copy of every line) and keeps the diff. Here the history
//! keeps one **mirror** of the document as of the last command it saw and
//! compares the live document with it. Lines are shared
//! (`Arc<SubtitleLine>`, see `document::namespace`), so the mirror is a
//! list of pointers, as a snapshot would be, and nothing is ever copied
//! but pointers:
//!
//! - the document and the mirror are compared by pointer first: an edit
//!   gives a line a new pointer (`Arc::make_mut` copies it, since the
//!   mirror holds the old one), so only lines whose pointer changed are
//!   compared by value, and a copy that compares equal (an edit that
//!   changed nothing) is dropped for the mirror's pointer. A command that
//!   changes nothing costs a pass over the pointers (about 17 µs on 10k
//!   lines in release; 140 µs in a multilingual document, where `settle`
//!   checks every line's layout) and allocates nothing;
//! - a step holds [`Hunk`]s, the old lines of each changed run, moved out
//!   of the mirror as pointers;
//! - a command that edits lines in place yields one hunk per run of
//!   changed lines; one that inserts or deletes in several places has the
//!   run between the first and the last difference aligned by pointer
//!   (patience diff, see [`diff_lines`]), which also yields one hunk per
//!   changed run, where Python's `diff_list` keeps the whole span;
//! - an undo or redo moves the hunks' pointers between the stacks, the
//!   mirror and the document.
//!
//! The comparison before the command's body (taking in edits made outside
//! a `dispatch`) is kept: it is a pointer pass, and without it such an
//! edit would become part of the next command's step.
//!
//! Differences from Python:
//!
//! - One [`UndoHistory`] per document, owned next to it (Python's
//!   `UndoManager` keys histories by `id(document)`, and `forget` is
//!   dropping the history). Version numbers come from the history, so
//!   they are only comparable within one document.
//! - No nesting counter; instead a contract the command framework keeps:
//!   - only the top level calls [`UndoHistory::dispatch`], once per
//!     command it runs; a command running another calls the inner one's
//!     body directly, which becomes part of the outer step (`dispatch`
//!     takes `&mut self` and the body gets only the document, so a body
//!     cannot reach the history to nest a step);
//!   - `:undo` and `:redo` run outside any `dispatch`, as
//!     [`UndoHistory::undo`] and [`UndoHistory::redo`], so there is no
//!     restore counter either;
//!   - an undo or redo requested from inside a command (a command running
//!     `:undo`) goes to the [`InCommand`] its body got from
//!     [`UndoHistory::dispatch_with`], which refuses it with
//!     [`UndoError::InsideCommand`] and changes nothing. Python would
//!     restore mid-command and then record the restored lines as part of
//!     the running step.
//! - Changes made to the document outside a `dispatch` are absorbed into
//!   the mirror at the next one (as Python's per-command snapshot does)
//!   and never become a step.
//! - `ChangeBus::notify(INPUT)` after a command is the caller's.
//! - The "before" content of a run of nudges is the first step's old
//!   lines, so no second snapshot is kept.
//! - Python finds a line again after edits by identity (`line is ...`).
//!   A pointer alone is no identity here (an edit replaces it), so a
//!   holder that must follow a line (the conflicts of `disk_sync`) asks
//!   the history for an [`AnchorId`]: the history, which sees every
//!   change (a command, an undo, a disk merge, an edit made outside a
//!   command), keeps the index current. It finds a line in a changed
//!   run by its pointer, so a moved line is followed as `is` would;
//!   only a line whose pointer is gone (edited) is paired by position.
//!   A line that was deleted stays gone, also when an undo brings it
//!   back (Python finds it again then).

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::document::languages::{NOTE, apply_view, settle};
use crate::document::{AssStyle, Document, OrderedMap, Selection, SubtitleLine};

/// Changes kept per document, as vim's `undolevels`.
pub const DEFAULT_UNDO_LEVELS: usize = 1000;

/// A run of lines the patch puts back: `new_len` lines at `start` (in the
/// document the patch applies to) become `old`.
#[derive(Debug, Clone, PartialEq)]
pub struct Hunk<T> {
    pub start: usize,
    pub old: Vec<T>,
    pub new_len: usize,
}

/// The hunks that turn the new list back into the old one, ascending.
#[derive(Debug, Clone, PartialEq)]
pub struct ListPatch<T> {
    pub hunks: Vec<Hunk<T>>,
}

impl<T> ListPatch<T> {
    /// How many old items the patch holds.
    pub fn old_len(&self) -> usize {
        self.hunks.iter().map(|hunk| hunk.old.len()).sum()
    }
}

/// Old values of changed or removed keys; `None` means the key did not
/// exist before.
pub type DictPatch<V> = Vec<(String, Option<V>)>;

/// Brings `mirror` to `live`, and returns the patch that turns `live`
/// back into what `mirror` held (`None` when they are equal). Only the
/// changed items are cloned; an insertion or deletion keeps the whole
/// span between the first and the last difference, as Python's does,
/// which is cheap for the short lists it serves (styles, Script Info
/// comments). Lines go through [`diff_lines`].
pub fn diff_list<T: PartialEq + Clone>(mirror: &mut Vec<T>, live: &[T]) -> Option<ListPatch<T>> {
    let shortest = mirror.len().min(live.len());
    let start = mirror
        .iter()
        .zip(live)
        .take_while(|(old, new)| old == new)
        .count();
    let tail = mirror[start..]
        .iter()
        .rev()
        .zip(live[start..].iter().rev())
        .take_while(|(old, new)| old == new)
        .count()
        .min(shortest - start);
    let (old_end, new_end) = (mirror.len() - tail, live.len() - tail);
    if start == old_end && start == new_end {
        return None;
    }
    let mut hunks = Vec::new();
    if old_end == new_end {
        // edited in place: one hunk per run of changed lines
        let mut at = start;
        while at < new_end {
            if mirror[at] == live[at] {
                at += 1;
                continue;
            }
            let run = (at..new_end).take_while(|&i| mirror[i] != live[i]).count();
            let old = mirror[at..at + run].to_vec();
            mirror[at..at + run].clone_from_slice(&live[at..at + run]);
            hunks.push(Hunk {
                start: at,
                old,
                new_len: run,
            });
            at += run;
        }
    } else {
        let old: Vec<T> = mirror
            .splice(start..old_end, live[start..new_end].iter().cloned())
            .collect();
        hunks.push(Hunk {
            start,
            old,
            new_len: new_end - start,
        });
    }
    Some(ListPatch { hunks })
}

/// Lines as the document and the history share them.
pub type SharedLine = Arc<SubtitleLine>;

#[cfg(test)]
thread_local! {
    /// How many lines [`same_line`] compared by value, for the tests that
    /// pin a no-op command to pointer compares.
    static VALUE_COMPARES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether `live` still holds what `old` held. Pointers first: an edit
/// gives a line a new pointer (`Arc::make_mut`), so only a line whose
/// pointer changed is compared by value, and one that compares equal (a
/// copy made by an edit that changed nothing) is dropped for the old
/// pointer, so the document shares it again. A line that holds the same
/// laid out for another language view (`:language` switched it) is no
/// change either, but the document keeps its layout: the mirror takes the
/// live pointer, so the next command finds it shared and settled.
fn same_line(old: &mut SharedLine, live: &mut SharedLine) -> bool {
    if Arc::ptr_eq(old, live) {
        return true;
    }
    #[cfg(test)]
    VALUE_COMPARES.with(|count| count.set(count.get() + 1));
    // the same line (an edit keeps the id), holding the same: a copy
    // that changed nothing; a new line holding the same is still new
    if old.id == live.id && **old == **live {
        if old.view == live.view {
            *live = Arc::clone(old);
        } else {
            *old = Arc::clone(live);
        }
        return true;
    }
    false
}

/// [`diff_list`] for the document's lines, comparing them by pointer
/// first (see `same_line`); copies pointers, never lines.
///
/// When the line count changed, the run between the first and the last
/// difference is aligned by pointer (lines a command left alone keep
/// theirs) and each changed run becomes its own hunk, so deleting two
/// lines far apart records those two, not the span between them, which
/// Python's `diff_list` keeps (as pointers). Inside a changed run whose
/// count changed, lines that are edits of each other (same id) are paired
/// (`push_gap`), so anchors (which pair a hunk's lines by position) keep
/// an edited line beside a deleted one. Copies that were left equal count
/// as changed inside that run.
pub fn diff_lines(
    mirror: &mut Vec<SharedLine>,
    live: &mut [SharedLine],
) -> Option<ListPatch<SharedLine>> {
    let shortest = mirror.len().min(live.len());
    let old_len = mirror.len();
    let mut start = 0;
    while start < shortest && same_line(&mut mirror[start], &mut live[start]) {
        start += 1;
    }
    let mut tail = 0;
    while tail < shortest - start
        && same_line(
            &mut mirror[old_len - 1 - tail],
            &mut live[live.len() - 1 - tail],
        )
    {
        tail += 1;
    }
    let (old_end, new_end) = (mirror.len() - tail, live.len() - tail);
    if start == old_end && start == new_end {
        return None;
    }
    let mut hunks = Vec::new();
    if old_end == new_end {
        // edited in place: one hunk per run of changed lines
        let mut at = start;
        while at < new_end {
            if same_line(&mut mirror[at], &mut live[at]) {
                at += 1;
                continue;
            }
            let mut end = at + 1;
            while end < new_end && !same_line(&mut mirror[end], &mut live[end]) {
                end += 1;
            }
            let old = mirror[at..end].to_vec();
            mirror[at..end].clone_from_slice(&live[at..end]);
            hunks.push(Hunk {
                start: at,
                old,
                new_len: end - at,
            });
            at = end;
        }
    } else if start == old_end || start == new_end {
        // one contiguous insertion or deletion
        let old = mirror
            .splice(start..old_end, live[start..new_end].iter().cloned())
            .collect();
        hunks.push(Hunk {
            start,
            old,
            new_len: new_end - start,
        });
    } else {
        let kept = align_by_pointer(&mirror[start..old_end], &live[start..new_end]);
        let old_mirror = std::mem::replace(mirror, Vec::with_capacity(live.len()));
        let mut old_lines = old_mirror.into_iter();
        mirror.extend(old_lines.by_ref().take(start));
        let (mut i, mut j) = (0, 0);
        // each kept pair, then the end of the run, which keeps no line
        let ends = kept.into_iter().map(Some).chain([None]);
        for kept in ends {
            let (ki, kj) = kept.unwrap_or((old_end - start, new_end - start));
            if ki > i || kj > j {
                let old: Vec<SharedLine> = old_lines.by_ref().take(ki - i).collect();
                let new = &live[start + j..start + kj];
                push_gap(&mut hunks, start + j, old, new);
                mirror.extend_from_slice(new);
            }
            if kept.is_some() {
                // the kept line itself, moved over
                mirror.extend(old_lines.next());
            }
            (i, j) = (ki + 1, kj + 1);
        }
        mirror.extend(old_lines);
        debug_assert_eq!(mirror.len(), live.len());
    }
    Some(ListPatch { hunks })
}

/// The most cells [`push_gap`] pairs lines in (old lines times new ones);
/// a wider gap stays one hunk.
const GAP_PAIRING_LIMIT: usize = 4096;

/// Pushes the hunk for a run where `old` became `new` (no pointer shared),
/// split around the lines that are edits of each other (same
/// [`LineId`](crate::document::LineId), in order), so a line edited beside
/// one deleted keeps its place for anchors instead of falling in a replaced
/// run.
fn push_gap(
    hunks: &mut Vec<Hunk<SharedLine>>,
    start: usize,
    old: Vec<SharedLine>,
    new: &[SharedLine],
) {
    let (n, m) = (old.len(), new.len());
    if n == m || n == 0 || m == 0 || n * m > GAP_PAIRING_LIMIT {
        hunks.push(Hunk {
            start,
            old,
            new_len: m,
        });
        return;
    }
    // an edit keeps the line's id; nothing else tells an edit from a
    // replacement
    let alike = |a: &SubtitleLine, b: &SubtitleLine| a.id == b.id;
    // longest[i][j]: the most alike pairs in old[i..] and new[j..]
    let mut longest = vec![0_u16; (n + 1) * (m + 1)];
    let cell = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            longest[cell(i, j)] = if alike(&old[i], &new[j]) {
                longest[cell(i + 1, j + 1)] + 1
            } else {
                longest[cell(i + 1, j)].max(longest[cell(i, j + 1)])
            };
        }
    }
    let mut pairs = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if alike(&old[i], &new[j]) && longest[cell(i, j)] == longest[cell(i + 1, j + 1)] + 1 {
            pairs.push((i, j));
            (i, j) = (i + 1, j + 1);
        } else if longest[cell(i + 1, j)] >= longest[cell(i, j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }
    let mut old = old.into_iter();
    let (mut i, mut j) = (0, 0);
    // each pair (its own one-line hunk), then the end of the run
    for pair in pairs.into_iter().map(Some).chain([None]) {
        let (pi, pj) = pair.unwrap_or((n, m));
        if pi > i || pj > j {
            hunks.push(Hunk {
                start: start + j,
                old: old.by_ref().take(pi - i).collect(),
                new_len: pj - j,
            });
        }
        if pair.is_some() {
            hunks.push(Hunk {
                start: start + pj,
                old: old.next().into_iter().collect(),
                new_len: 1,
            });
        }
        (i, j) = (pi + 1, pj + 1);
    }
}

/// The longest run of lines `old` and `new` share by pointer, in order, as
/// `(index in old, index in new)` pairs (patience diff). A pointer that
/// appears more than once in `new` pairs with its first place only, which
/// can only make the hunks bigger.
fn align_by_pointer(old: &[SharedLine], new: &[SharedLine]) -> Vec<(usize, usize)> {
    let mut in_new: HashMap<*const SubtitleLine, usize> = HashMap::with_capacity(new.len());
    for (j, line) in new.iter().enumerate() {
        in_new.entry(Arc::as_ptr(line)).or_insert(j);
    }
    let pairs: Vec<(usize, usize)> = old
        .iter()
        .enumerate()
        .filter_map(|(i, line)| Some((i, *in_new.get(&Arc::as_ptr(line))?)))
        .collect();
    drop(in_new);
    longest_increasing(&pairs)
}

/// The longest subsequence of `pairs` (ascending by `.0`) whose `.1` also
/// ascends, by patience sorting.
fn longest_increasing(pairs: &[(usize, usize)]) -> Vec<(usize, usize)> {
    // tails[k]: the pair ending the best run of length k + 1 so far
    let mut tails: Vec<usize> = Vec::new();
    let mut previous: Vec<Option<usize>> = Vec::with_capacity(pairs.len());
    for (at, &(_, j)) in pairs.iter().enumerate() {
        let length = tails.partition_point(|&t| pairs[t].1 < j);
        previous.push(length.checked_sub(1).map(|k| tails[k]));
        if length == tails.len() {
            tails.push(at);
        } else {
            tails[length] = at;
        }
    }
    let mut run = Vec::with_capacity(tails.len());
    let mut at = tails.last().copied();
    while let Some(index) = at {
        run.push(pairs[index]);
        at = previous[index];
    }
    run.reverse();
    run
}

/// Applies `patch` to `container` and `mirror` (equal on entry) and
/// returns the inverse patch. The patch's items move into the mirror;
/// the document gets one clone of each.
pub fn apply_list_patch<T: Clone>(
    container: &mut Vec<T>,
    mirror: &mut Vec<T>,
    patch: ListPatch<T>,
) -> ListPatch<T> {
    // where each hunk sits once all the earlier ones are applied
    let mut shift = 0isize;
    let landed: Vec<(usize, usize)> = patch
        .hunks
        .iter()
        .map(|hunk| {
            let at = hunk.start.saturating_add_signed(shift);
            shift += hunk.old.len().cast_signed() - hunk.new_len.cast_signed();
            (at, hunk.old.len())
        })
        .collect();
    let mut inverse: Vec<Hunk<T>> = patch
        .hunks
        .into_iter()
        .zip(landed)
        .rev()
        .map(|(hunk, (start, old_len))| {
            let end = hunk.start + hunk.new_len;
            container.splice(hunk.start..end, hunk.old.iter().cloned());
            let replaced = mirror.splice(hunk.start..end, hunk.old).collect();
            Hunk {
                start,
                old: replaced,
                new_len: old_len,
            }
        })
        .collect();
    inverse.reverse();
    ListPatch { hunks: inverse }
}

/// Old values of the keys of `live` that differ from `mirror`, which is
/// brought to `live`.
pub fn diff_dict<V: PartialEq + Clone>(
    mirror: &mut OrderedMap<V>,
    live: &OrderedMap<V>,
) -> Option<DictPatch<V>> {
    if mirror == live {
        return None;
    }
    let mut changed: DictPatch<V> = mirror
        .iter()
        .filter(|&(key, old)| live.get(key) != Some(old))
        .map(|(key, old)| (key.to_owned(), Some(old.clone())))
        .collect();
    changed.extend(
        live.iter()
            .filter(|&(key, _)| mirror.get(key).is_none())
            .map(|(key, _)| (key.to_owned(), None)),
    );
    mirror.clone_from(live);
    Some(changed)
}

/// Applies `patch`; returns what each of its keys held before.
pub fn apply_dict_patch<V: Clone>(
    container: &mut OrderedMap<V>,
    patch: DictPatch<V>,
) -> DictPatch<V> {
    patch
        .into_iter()
        .map(|(key, old)| {
            let current = match old {
                Some(value) => container.insert(&key, value),
                None => container.remove(&key),
            };
            (key, current)
        })
        .collect()
}

/// One undoable edit. Only the touched parts are set.
#[derive(Debug, Default, PartialEq)]
pub struct DocumentPatch {
    pub lines: Option<ListPatch<Arc<SubtitleLine>>>,
    pub styles: Option<ListPatch<AssStyle>>,
    pub script_info: Option<DictPatch<String>>,
    pub script_info_comments: Option<ListPatch<String>>,
    pub languages: Option<ListPatch<String>>,
    pub extra_sections: Option<DictPatch<Vec<String>>>,
    pub selection: Option<Selection>,
    pub current_sub: Option<usize>,
}

/// The parts of a document an edit can change, as of the last command.
#[derive(Debug)]
struct Mirror {
    lines: Vec<Arc<SubtitleLine>>,
    styles: Vec<AssStyle>,
    script_info: OrderedMap<String>,
    script_info_comments: Vec<String>,
    languages: Vec<String>,
    extra_sections: OrderedMap<Vec<String>>,
}

#[derive(Debug, Default)]
struct Diffed {
    lines: Option<ListPatch<Arc<SubtitleLine>>>,
    styles: Option<ListPatch<AssStyle>>,
    script_info: Option<DictPatch<String>>,
    script_info_comments: Option<ListPatch<String>>,
    languages: Option<ListPatch<String>>,
    extra_sections: Option<DictPatch<Vec<String>>>,
}

impl Mirror {
    fn of(document: &Document) -> Self {
        Self {
            lines: document.subs.lines().to_vec(),
            styles: document.styles.clone(),
            script_info: document.script_info.clone(),
            script_info_comments: document.script_info_comments.clone(),
            languages: document.languages.clone(),
            extra_sections: document.extra_sections.clone(),
        }
    }

    /// Brings the mirror to the document and returns what it held.
    fn catch_up(&mut self, document: &mut Document) -> Diffed {
        Diffed {
            lines: diff_lines(&mut self.lines, document.subs.shared_mut()),
            styles: diff_list(&mut self.styles, &document.styles),
            script_info: diff_dict(&mut self.script_info, &document.script_info),
            script_info_comments: diff_list(
                &mut self.script_info_comments,
                &document.script_info_comments,
            ),
            languages: diff_list(&mut self.languages, &document.languages),
            extra_sections: diff_dict(&mut self.extra_sections, &document.extra_sections),
        }
    }
}

/// What a nudge's step must share with the run's last one to join it:
/// the command, and the lines it changed (no other part of the document).
#[derive(Debug, PartialEq, Eq)]
struct GroupKey {
    command: Box<str>,
    /// `(start, new_len, old_len)` of each hunk.
    shape: Vec<(usize, usize, usize)>,
}

/// A run of nudges that is one undo step so far.
#[derive(Debug)]
struct Group {
    key: GroupKey,
    /// The version its last step landed on; anything else since ends it.
    version: u64,
}

fn group_key(command: Option<&str>, patch: &DocumentPatch) -> Option<GroupKey> {
    let lines = patch.lines.as_ref()?;
    let others = patch.styles.is_some()
        || patch.script_info.is_some()
        || patch.script_info_comments.is_some()
        || patch.languages.is_some()
        || patch.extra_sections.is_some();
    if others {
        return None;
    }
    Some(GroupKey {
        command: command?.into(),
        shape: lines
            .hunks
            .iter()
            .map(|hunk| (hunk.start, hunk.new_len, hunk.old.len()))
            .collect(),
    })
}

/// A line the history follows, from [`UndoHistory::anchor_line`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnchorId {
    slot: usize,
    generation: u32,
}

#[derive(Debug)]
enum AnchorState {
    Free,
    Gone,
    /// The line's index, and the line as the mirror holds it there.
    At(usize, SharedLine),
}

#[derive(Debug)]
struct AnchorSlot {
    generation: u32,
    state: AnchorState,
}

/// What one hunk did, in the coordinates of the list before it and the
/// list after it: `before` (at `before_start`) became `after` (at
/// `after_start`).
#[derive(Clone, Copy)]
struct Change<'a> {
    before_start: usize,
    before: &'a [SharedLine],
    after_start: usize,
    after: &'a [SharedLine],
}

impl Change<'_> {
    fn holds(&self, index: usize) -> bool {
        (self.before_start..self.before_start + self.before.len()).contains(&index)
    }
}

/// The changes of `patch`, first to last, without allocating. `lines` is
/// the list the hunks' starts are in: the list after the change when it
/// records a command (`applying` false; the hunks hold the lines before),
/// the list before it when the patch is about to be applied (the hunks
/// hold the lines to come).
fn changes<'a>(
    patch: &'a ListPatch<SharedLine>,
    lines: &'a [SharedLine],
    applying: bool,
) -> impl Iterator<Item = Change<'a>> + Clone + 'a {
    // net growth of the hunks so far, which separates the two coordinates
    patch.hunks.iter().scan(0_isize, move |shift, hunk| {
        let here = &lines[hunk.start..hunk.start + hunk.new_len];
        let change = if applying {
            Change {
                before_start: hunk.start,
                before: here,
                after_start: hunk.start.saturating_add_signed(*shift),
                after: &hunk.old,
            }
        } else {
            Change {
                before_start: hunk.start.saturating_add_signed(-*shift),
                before: &hunk.old,
                after_start: hunk.start,
                after: here,
            }
        };
        *shift += change.after.len().cast_signed() - change.before.len().cast_signed();
        Some(change)
    })
}

/// The lines being followed, by slot, so an id is an index.
#[derive(Debug, Default)]
struct Anchors {
    slots: Vec<AnchorSlot>,
}

impl Anchors {
    fn add(&mut self, state: AnchorState) -> AnchorId {
        if let Some(slot) = self
            .slots
            .iter()
            .position(|slot| matches!(slot.state, AnchorState::Free))
        {
            self.slots[slot].state = state;
            AnchorId {
                slot,
                generation: self.slots[slot].generation,
            }
        } else {
            self.slots.push(AnchorSlot {
                generation: 0,
                state,
            });
            AnchorId {
                slot: self.slots.len() - 1,
                generation: 0,
            }
        }
    }

    fn live(&self, id: AnchorId) -> Option<&AnchorSlot> {
        self.slots.get(id.slot).filter(|slot| {
            slot.generation == id.generation && !matches!(slot.state, AnchorState::Free)
        })
    }

    fn position(&self, id: AnchorId) -> Option<usize> {
        match self.live(id)?.state {
            AnchorState::At(index, _) => Some(index),
            AnchorState::Free | AnchorState::Gone => None,
        }
    }

    fn release(&mut self, id: AnchorId) {
        if self.live(id).is_some() {
            let slot = &mut self.slots[id.slot];
            slot.state = AnchorState::Free;
            slot.generation = slot.generation.wrapping_add(1);
        }
    }

    /// Follows the lines through a patch (see [`changes`] for `lines` and
    /// `applying`). A line outside the hunks moves by the growth of the
    /// hunks before it. One inside a hunk is looked up in what the hunks
    /// put in place, its own hunk first: by pointer (a moved line keeps
    /// its pointer, as Python's `is` finds it), then by
    /// [`LineId`](crate::document::LineId) (an edited line got a new
    /// pointer from `make_mut` but kept its id). A line found by neither
    /// was deleted or replaced by another line, whatever that one holds,
    /// and is gone.
    ///
    /// Allocates nothing; a line inside a hunk costs a scan of the
    /// patch's hunks, which only conflicts (a handful) pay.
    fn follow(
        &mut self,
        patch: Option<&ListPatch<SharedLine>>,
        lines: &[SharedLine],
        applying: bool,
    ) {
        let Some(patch) = patch else {
            return;
        };
        if self.slots.is_empty() {
            return;
        }
        let changes = changes(patch, lines, applying);
        for slot in &mut self.slots {
            let AnchorState::At(index, line) = &mut slot.state else {
                continue;
            };
            match landing(&changes, *index, line) {
                Some((at, edited)) => {
                    *index = at;
                    if let Some(edited) = edited {
                        *line = Arc::clone(edited);
                    }
                }
                None => slot.state = AnchorState::Gone,
            }
        }
    }
}

/// Where the line `line` at `index` lands through `changes`, and the line
/// that replaced it when it was edited; `None` when it is gone.
fn landing<'a>(
    changes: &(impl Iterator<Item = Change<'a>> + Clone),
    index: usize,
    line: &SharedLine,
) -> Option<(usize, Option<&'a SharedLine>)> {
    let mut shift = 0_isize;
    let mut inside = None;
    for change in changes.clone() {
        if index < change.before_start {
            break;
        }
        if change.holds(index) {
            inside = Some(change);
            break;
        }
        shift += change.after.len().cast_signed() - change.before.len().cast_signed();
    }
    let Some(own) = inside else {
        return Some((index.saturating_add_signed(shift), None));
    };
    // by pointer: the line itself, moved or left alone
    let pointer_in = |change: &Change<'_>| {
        let at = change.after.iter().position(|l| Arc::ptr_eq(l, line))?;
        Some((change.after_start + at, None))
    };
    // by id: the line edited (`make_mut` gave it a new pointer, kept its id)
    let id_in = |change: &Change<'a>| {
        let at = change.after.iter().position(|l| l.id == line.id)?;
        Some((change.after_start + at, Some(&change.after[at])))
    };
    pointer_in(&own)
        .or_else(|| changes.clone().find_map(|c| pointer_in(&c)))
        .or_else(|| id_in(&own))
        .or_else(|| changes.clone().find_map(|c| id_in(&c)))
}

/// Why the history refused a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoError {
    /// An undo or redo asked for while a command runs: it would restore
    /// a document the running step has not recorded yet.
    InsideCommand,
}

impl std::fmt::Display for UndoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InsideCommand => f.write_str("cannot undo or redo inside a command"),
        }
    }
}

impl std::error::Error for UndoError {}

/// What a running command has of the history, made by
/// [`UndoHistory::dispatch_with`] (or, with no document, as
/// [`InCommand::NO_HISTORY`]): undo and redo are refused, as only the top
/// level runs them (see the module doc).
#[derive(Debug)]
pub struct InCommand(());

impl InCommand {
    /// The token of a command that runs with no document open, so with no
    /// history: it refuses the same.
    pub const NO_HISTORY: Self = Self(());

    pub const fn undo(&self) -> Result<bool, UndoError> {
        Err(UndoError::InsideCommand)
    }

    pub const fn redo(&self) -> Result<bool, UndoError> {
        Err(UndoError::InsideCommand)
    }
}

/// One stack entry: the patch to apply, and the version to land on.
#[derive(Debug)]
struct Entry {
    patch: DocumentPatch,
    target_version: u64,
}

/// A document's undo and redo history.
///
/// Versions are never reused: every new edit gets a fresh number, undo
/// and redo only move across numbers already handed out, so a different
/// edit after an undo can never look like the branch it abandoned, which
/// is what [`is_modified`](Self::is_modified) relies on.
#[derive(Debug)]
pub struct UndoHistory {
    undo: VecDeque<Entry>,
    redo: VecDeque<Entry>,
    version: u64,
    saved_version: u64,
    next_version: u64,
    group: Option<Group>,
    mirror: Option<Mirror>,
    anchors: Anchors,
    levels: usize,
    /// Between [`hold`](Self::hold) and [`release`](Self::release): how
    /// many holds are open, and what the step they make starts from.
    held: u32,
    held_from: Option<(Option<Selection>, Option<usize>)>,
}

impl Default for UndoHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl UndoHistory {
    pub const fn new() -> Self {
        Self {
            undo: VecDeque::new(),
            redo: VecDeque::new(),
            version: 0,
            saved_version: 0,
            next_version: 0,
            group: None,
            mirror: None,
            anchors: Anchors { slots: Vec::new() },
            levels: DEFAULT_UNDO_LEVELS,
            held: 0,
            held_from: None,
        }
    }

    /// Changes kept; the oldest go first (`Settings::undolevels`).
    pub fn set_levels(&mut self, levels: usize) {
        self.levels = levels;
        self.trim();
    }

    fn trim(&mut self) {
        let excess = self.undo.len().saturating_sub(self.levels);
        self.undo.drain(..excess);
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    /// Starts following the line at `index` of `document`; an index past
    /// its end gives an anchor that is gone from the start.
    pub fn anchor_line(&mut self, document: &mut Document, index: usize) -> AnchorId {
        let mirror = absorb(&mut self.mirror, &mut self.anchors, document);
        let state = mirror.lines.get(index).map_or(AnchorState::Gone, |line| {
            AnchorState::At(index, Arc::clone(line))
        });
        self.anchors.add(state)
    }

    /// Where the followed line is now; `None` once it was deleted, or the
    /// anchor was released.
    pub fn anchor_position(&self, id: AnchorId) -> Option<usize> {
        self.anchors.position(id)
    }

    /// Stops following; the id is dead afterwards.
    pub fn release_anchor(&mut self, id: AnchorId) {
        self.anchors.release(id);
    }

    /// Identifies the document's current content.
    pub const fn content_version(&self) -> u64 {
        self.version
    }

    /// How many edits were recorded so far: unlike
    /// [`content_version`](Self::content_version), undo and redo leave it,
    /// so a change of it means a new edit.
    pub const fn edit_count(&self) -> u64 {
        self.next_version
    }

    pub const fn mark_saved(&mut self) {
        self.saved_version = self.version;
    }

    pub const fn is_modified(&self) -> bool {
        self.version != self.saved_version
    }

    /// Runs one command's `body` and records what it changed in the
    /// document as one undo step, after laying out lines it brought in
    /// (a paste) for the document's language view.
    ///
    /// `group` names a nudge (`Command::joins_undo`): its steps on the
    /// same lines, one after another, become one undo step.
    ///
    /// Only the top level calls it (see the module doc): a body never
    /// reaches the history, so a command run from inside another is part
    /// of the outer step.
    pub fn dispatch<R>(
        &mut self,
        document: &mut Document,
        group: Option<&str>,
        body: impl FnOnce(&mut Document) -> R,
    ) -> R {
        self.dispatch_with(document, group, |document, _| body(document))
    }

    /// [`dispatch`](Self::dispatch) for a body that may be asked to undo
    /// or redo (a command running other commands, such as `:undo`): it
    /// asks [`InCommand`], which refuses.
    pub fn dispatch_with<R>(
        &mut self,
        document: &mut Document,
        group: Option<&str>,
        body: impl FnOnce(&mut Document, &InCommand) -> R,
    ) -> R {
        if self.held > 0 {
            let result = body(document, &InCommand(()));
            settle(document);
            return result;
        }
        absorb(&mut self.mirror, &mut self.anchors, document);
        let selection = document.subs.selection.clone();
        let current_sub = document.subs.current_sub();
        let result = body(document, &InCommand(()));
        settle(document);
        self.close_step(document, selection, current_sub, group);
        result
    }

    /// Records what changed since the last [`absorb`] as one step.
    fn close_step(
        &mut self,
        document: &mut Document,
        selection: Option<Selection>,
        current_sub: Option<usize>,
        group: Option<&str>,
    ) {
        let Some(mirror) = self.mirror.as_mut() else {
            return;
        };
        let diffed = mirror.catch_up(document);
        self.anchors
            .follow(diffed.lines.as_ref(), &mirror.lines, false);
        let any = diffed.lines.is_some()
            || diffed.styles.is_some()
            || diffed.script_info.is_some()
            || diffed.script_info_comments.is_some()
            || diffed.languages.is_some()
            || diffed.extra_sections.is_some();
        if any {
            let patch = DocumentPatch {
                lines: diffed.lines,
                styles: diffed.styles,
                script_info: diffed.script_info,
                script_info_comments: diffed.script_info_comments,
                languages: diffed.languages,
                extra_sections: diffed.extra_sections,
                selection,
                current_sub,
            };
            self.record(document, patch, group);
        }
    }

    /// Starts holding: the commands [`dispatch`](Self::dispatch)ed until
    /// the matching [`release`](Self::release) make no steps of their
    /// own, and become one step together. For a command that runs others
    /// through the top level (`:global`, `:normal`). Holds nest.
    pub fn hold(&mut self, document: &mut Document) {
        if self.held == 0 {
            absorb(&mut self.mirror, &mut self.anchors, document);
            self.held_from = Some((document.subs.selection.clone(), document.subs.current_sub()));
        }
        self.held += 1;
    }

    /// Ends a [`hold`](Self::hold); the outermost one records what the
    /// held commands changed as one step.
    pub fn release(&mut self, document: &mut Document) {
        self.held = self.held.saturating_sub(1);
        if self.held > 0 {
            return;
        }
        if let Some((selection, current_sub)) = self.held_from.take() {
            self.close_step(document, selection, current_sub, None);
        }
    }

    fn record(&mut self, document: &Document, patch: DocumentPatch, group: Option<&str>) {
        let key = group_key(group, &patch);
        let joins = match (&key, &self.group) {
            (Some(key), Some(run)) => {
                *key == run.key
                    && run.version == self.version
                    && self.version != self.saved_version
                    && !self.undo.is_empty()
            }
            _ => false,
        };
        if joins {
            self.join(document);
            return;
        }
        self.next_version += 1;
        self.undo.push_back(Entry {
            patch,
            target_version: self.version,
        });
        self.trim();
        self.redo.clear();
        self.version = self.next_version;
        self.group = key.map(|key| Group {
            key,
            version: self.version,
        });
    }

    /// Folds a nudge's step into its run's undo entry, which keeps the
    /// run's first old lines.
    fn join(&mut self, document: &Document) {
        let Some(entry) = self.undo.pop_back() else {
            return;
        };
        self.redo.clear();
        let back_to_start = entry.patch.lines.as_ref().is_some_and(|lines| {
            lines.hunks.iter().all(|hunk| {
                document
                    .subs
                    .lines()
                    .get(hunk.start..hunk.start + hunk.new_len)
                    .is_some_and(|now| now == hunk.old.as_slice())
            })
        });
        if back_to_start {
            // nudged back to where the run started: no change left to undo
            self.version = entry.target_version;
            self.group = None;
            return;
        }
        self.undo.push_back(entry);
        self.next_version += 1;
        self.version = self.next_version;
        if let Some(run) = &mut self.group {
            run.version = self.version;
        }
    }

    /// Undoes the last change; `false` when there is none left.
    pub fn undo(&mut self, document: &mut Document) -> bool {
        let Some(entry) = self.undo.pop_back() else {
            return false;
        };
        let inverse = self.restore(document, entry);
        self.redo.push_back(inverse);
        true
    }

    /// Redoes the last undone change; `false` when there is none left.
    pub fn redo(&mut self, document: &mut Document) -> bool {
        let Some(entry) = self.redo.pop_back() else {
            return false;
        };
        let inverse = self.restore(document, entry);
        self.undo.push_back(inverse);
        true
    }

    /// Applies `entry` and returns the one for the opposite stack.
    fn restore(&mut self, document: &mut Document, entry: Entry) -> Entry {
        let mirror = absorb(&mut self.mirror, &mut self.anchors, document);
        self.anchors
            .follow(entry.patch.lines.as_ref(), &mirror.lines, true);
        let inverse = apply_patch(document, mirror, entry.patch);
        // restored lines may be laid out for a language since switched
        // away: that is not part of the step
        settle(document);
        let settled = mirror.catch_up(document);
        self.anchors
            .follow(settled.lines.as_ref(), &mirror.lines, false);
        self.group = None;
        let before_version = self.version;
        self.version = entry.target_version;
        Entry {
            patch: inverse,
            target_version: before_version,
        }
    }
}

/// Takes what happened to the document outside a `dispatch` into the
/// mirror (all of it, the first time) without recording it, and returns
/// the mirror, equal to the document. Free of `UndoHistory` so the caller
/// keeps the mirror while it edits the document and the anchors.
fn absorb<'m>(
    mirror: &'m mut Option<Mirror>,
    anchors: &mut Anchors,
    document: &mut Document,
) -> &'m mut Mirror {
    match mirror {
        Some(mirror) => {
            let diffed = mirror.catch_up(document);
            anchors.follow(diffed.lines.as_ref(), &mirror.lines, false);
            mirror
        }
        None => mirror.insert(Mirror::of(document)),
    }
}

/// Applies in place and returns the inverse patch. The `Document` and
/// its namespace are never replaced, so whatever is keyed by them
/// (media sessions) stays valid.
/// After an undo or redo changed the language list: a view that names a
/// language the document no longer has moves to the first one, with the
/// side column on `ja` (or the note), as removing a language does.
fn keep_view_in_languages(document: &mut Document) {
    let Some(view) = document.view.as_ref() else {
        return;
    };
    let has = |code: &str| document.languages.iter().any(|language| language == code);
    if has(&view.0) && (view.1 == NOTE || has(&view.1)) {
        return;
    }
    let Some(editing) = document.languages.first().cloned() else {
        return;
    };
    let side = if editing != "ja" && has("ja") {
        "ja".to_owned()
    } else {
        NOTE.to_owned()
    };
    apply_view(document, Arc::new((editing, side)));
}

fn apply_patch(
    document: &mut Document,
    mirror: &mut Mirror,
    patch: DocumentPatch,
) -> DocumentPatch {
    let languages_changed = patch.languages.is_some();
    let subs = &mut document.subs;
    let mut inverse = DocumentPatch {
        selection: subs.selection.take(),
        current_sub: subs.current_sub(),
        ..DocumentPatch::default()
    };
    if let Some(lines) = patch.lines {
        inverse.lines = Some(apply_list_patch(
            subs.shared_mut(),
            &mut mirror.lines,
            lines,
        ));
    }
    if let Some(styles) = patch.styles {
        inverse.styles = Some(apply_list_patch(
            &mut document.styles,
            &mut mirror.styles,
            styles,
        ));
    }
    if let Some(info) = patch.script_info {
        inverse.script_info = Some(apply_dict_patch(&mut document.script_info, info));
        mirror.script_info.clone_from(&document.script_info);
    }
    if let Some(comments) = patch.script_info_comments {
        inverse.script_info_comments = Some(apply_list_patch(
            &mut document.script_info_comments,
            &mut mirror.script_info_comments,
            comments,
        ));
    }
    if let Some(languages) = patch.languages {
        inverse.languages = Some(apply_list_patch(
            &mut document.languages,
            &mut mirror.languages,
            languages,
        ));
    }
    if let Some(sections) = patch.extra_sections {
        inverse.extra_sections = Some(apply_dict_patch(&mut document.extra_sections, sections));
        mirror.extra_sections.clone_from(&document.extra_sections);
    }
    subs.selection = patch.selection;
    subs.set_current(patch.current_sub);
    if languages_changed {
        keep_view_in_languages(document);
    }
    inverse
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::languages::apply_view;

    fn document(count: usize) -> Document {
        let mut document = Document::new();
        document
            .subs
            .set_lines((0..count).map(|i| SubtitleLine::with_text(&format!("line {i}"))));
        document
    }

    fn texts(document: &Document) -> Vec<&str> {
        document.subs.iter().map(|l| l.text.as_str()).collect()
    }

    fn delete_first(history: &mut UndoHistory, document: &mut Document) {
        history.dispatch(document, None, |d| d.subs.delete_indices([0]));
    }

    fn nudge(history: &mut UndoHistory, document: &mut Document, ms: i64, edge: &str) {
        history.dispatch(document, Some(edge), |d| {
            let at = d.subs.current_sub().unwrap_or(0);
            let line = d.subs.line_mut(at);
            if edge == "start" {
                line.start_time_ms += ms;
            } else {
                line.end_time_ms += ms;
            }
        });
    }

    fn undo_steps(history: &mut UndoHistory, document: &mut Document) -> usize {
        std::iter::from_fn(|| history.undo(document).then_some(())).count()
    }

    #[test]
    fn single_edit_undo_redo() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        delete_first(&mut history, &mut document);
        assert_eq!(texts(&document), ["line 1", "line 2", "line 3"]);
        assert!(history.undo(&mut document));
        assert_eq!(texts(&document), ["line 0", "line 1", "line 2", "line 3"]);
        assert!(history.redo(&mut document));
        assert_eq!(texts(&document), ["line 1", "line 2", "line 3"]);
    }

    #[test]
    fn multiple_edits_undo_redo_order() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        delete_first(&mut history, &mut document);
        delete_first(&mut history, &mut document);
        history.undo(&mut document);
        history.undo(&mut document);
        assert_eq!(texts(&document), ["line 0", "line 1", "line 2", "line 3"]);
        history.redo(&mut document);
        history.redo(&mut document);
        assert_eq!(texts(&document), ["line 2", "line 3"]);
    }

    #[test]
    fn cursor_only_motion_does_not_record_undo() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        history.dispatch(&mut document, None, |d| d.subs.set_current(Some(2)));
        assert_eq!(history.undo_len(), 0);
        assert!(!history.is_modified());
    }

    #[test]
    fn new_edit_after_undo_clears_redo_stack() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        delete_first(&mut history, &mut document);
        history.undo(&mut document);
        assert_eq!(history.redo_len(), 1);
        delete_first(&mut history, &mut document);
        assert_eq!(history.redo_len(), 0);
    }

    #[test]
    fn undo_with_no_history_is_a_noop() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        assert!(!history.undo(&mut document));
        assert!(!history.redo(&mut document));
        assert_eq!(document.subs.count(), 4);
    }

    #[test]
    fn independent_documents_have_independent_history() {
        let (mut a_history, mut a) = (UndoHistory::new(), document(4));
        let (mut b_history, mut b) = (UndoHistory::new(), document(2));
        delete_first(&mut a_history, &mut a);
        assert!(!b_history.undo(&mut b));
        a_history.undo(&mut a);
        assert_eq!((a.subs.count(), b.subs.count()), (4, 2));
    }

    #[test]
    fn a_single_line_edit_patches_one_line_not_the_document() {
        let (mut history, mut document) = (UndoHistory::new(), document(200));
        history.dispatch(&mut document, None, |d| {
            d.subs.line_mut(50).text = "edited".to_owned();
        });
        assert_eq!(history.undo_len(), 1);
        let patch = history.undo.back().and_then(|e| e.patch.lines.as_ref());
        assert_eq!(patch.map(ListPatch::old_len), Some(1));
        assert_eq!(patch.map(|p| p.hunks[0].start), Some(50));
    }

    #[test]
    fn edits_apart_make_one_hunk_each() {
        let (mut history, mut document) = (UndoHistory::new(), document(100));
        history.dispatch(&mut document, None, |d| {
            d.subs.line_mut(3).text = "a".to_owned();
            d.subs.line_mut(90).text = "b".to_owned();
        });
        let patch = history.undo.back().and_then(|e| e.patch.lines.as_ref());
        assert_eq!(patch.map(ListPatch::old_len), Some(2));
        history.undo(&mut document);
        assert_eq!(document.subs.line(3).text, "line 3");
        assert_eq!(document.subs.line(90).text, "line 90");
        history.redo(&mut document);
        assert_eq!(document.subs.line(90).text, "b");
    }

    #[test]
    fn inserts_and_deletes_among_edits_round_trip() {
        let (mut history, mut document) = (UndoHistory::new(), document(10));
        let original = texts(&document).join("|");
        history.dispatch(&mut document, None, |d| {
            d.subs.line_mut(1).text = "edited".to_owned();
            d.subs.delete_indices([4, 5]);
            d.subs.insert_line(8, Some(SubtitleLine::with_text("new")));
        });
        let edited = texts(&document).join("|");
        history.undo(&mut document);
        assert_eq!(texts(&document).join("|"), original);
        history.redo(&mut document);
        assert_eq!(texts(&document).join("|"), edited);
    }

    fn hunk_shapes(history: &UndoHistory) -> Vec<(usize, usize, usize)> {
        history
            .undo
            .back()
            .and_then(|entry| entry.patch.lines.as_ref())
            .map_or_default(|lines| {
                lines
                    .hunks
                    .iter()
                    .map(|hunk| (hunk.start, hunk.old.len(), hunk.new_len))
                    .collect()
            })
    }

    #[test]
    fn deletes_and_inserts_apart_make_one_hunk_each() {
        let (mut history, mut document) = (UndoHistory::new(), document(10_000));
        history.dispatch(&mut document, None, |d| d.subs.delete_indices([10, 9000]));
        // (start, old lines, new lines): not the 8990 lines between them
        assert_eq!(hunk_shapes(&history), [(10, 1, 0), (8999, 1, 0)]);
        history.dispatch(&mut document, None, |d| {
            d.subs.insert(8000, SubtitleLine::with_text("b"));
            d.subs.insert(5, SubtitleLine::with_text("a"));
        });
        assert_eq!(hunk_shapes(&history), [(5, 0, 1), (8001, 0, 1)]);
        assert_eq!(document.subs.line(8001).text, "b");
        history.undo(&mut document);
        history.undo(&mut document);
        assert_eq!(texts(&document), texts(&self::document(10_000)));
        history.redo(&mut document);
        history.redo(&mut document);
        assert_eq!(document.subs.count(), 10_000);
        assert_eq!(document.subs.line(5).text, "a");
        assert_eq!(document.subs.line(10).text, "line 9");
        assert_eq!(document.subs.line(8001).text, "b");
    }

    #[test]
    fn a_no_op_command_compares_pointers_only() {
        let (mut history, mut document) = (UndoHistory::new(), document(10_000));
        delete_first(&mut history, &mut document);
        VALUE_COMPARES.with(|count| count.set(0));
        history.dispatch(&mut document, None, |d| d.subs.move_current(1));
        assert_eq!(VALUE_COMPARES.with(std::cell::Cell::get), 0);
        assert_eq!(history.undo_len(), 1);
    }

    #[test]
    fn a_line_laid_out_for_another_view_keeps_its_layout_and_no_step() {
        let (mut history, mut document) = (UndoHistory::new(), document(3));
        let view = Arc::new(("pl".to_owned(), "ja".to_owned()));
        for index in 0..3 {
            let line = document.subs.line_mut(index);
            line.view = Some(Arc::clone(&view));
            "日本語".clone_into(&mut line.note);
        }
        delete_first(&mut history, &mut document);
        let switched = Arc::new(("ja".to_owned(), "pl".to_owned()));
        history.dispatch(&mut document, None, |d| apply_view(d, switched));
        assert_eq!(history.undo_len(), 1, "no step for a switch");
        let line = Arc::clone(&document.subs.lines()[0]);
        assert_eq!(line.text, "日本語");
        // the next command finds it shared and laid out: nothing to copy
        history.dispatch(&mut document, None, |d| d.subs.move_current(1));
        assert!(Arc::ptr_eq(&document.subs.lines()[0], &line));
    }

    #[test]
    fn an_edit_that_changes_nothing_shares_the_old_line_again() {
        let (mut history, mut document) = (UndoHistory::new(), document(100));
        delete_first(&mut history, &mut document);
        let before = Arc::clone(&document.subs.lines()[5]);
        history.dispatch(&mut document, None, |d| {
            let line = d.subs.line_mut(5);
            line.text.push('!');
            line.text.pop();
        });
        assert_eq!(history.undo_len(), 1, "no step for a no-op");
        assert!(Arc::ptr_eq(&document.subs.lines()[5], &before));
    }

    /// Random edits of every kind in one command, then undo and redo,
    /// against the texts before and after (deterministic, no rand crate).
    #[test]
    fn mixed_edits_round_trip() {
        let mut seed = 0x9e37_79b9_u64;
        let mut next = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % below as u64).unwrap()
        };
        for round in 0..300 {
            let (mut history, mut document) = (UndoHistory::new(), document(20));
            delete_first(&mut history, &mut document);
            let before = texts(&document).join("|");
            let ops: Vec<(usize, usize)> = (0..=next(6)).map(|_| (next(4), next(40))).collect();
            history.dispatch(&mut document, None, |d| {
                for (n, &(op, at)) in ops.iter().enumerate() {
                    let count = d.subs.count();
                    match op {
                        0 => d.subs.insert(
                            at % (count + 1),
                            SubtitleLine::with_text(&format!("new {n}")),
                        ),
                        1 if count > 0 => {
                            d.subs.remove(at % count);
                        }
                        2 if count > 0 => d.subs.line_mut(at % count).text = format!("edit {n}"),
                        3 if count > 1 => {
                            d.subs.move_indices([at % count], 1);
                        }
                        _ => {}
                    }
                }
            });
            let after = texts(&document).join("|");
            let mirror = &history.mirror.as_ref().expect("built").lines;
            let shared = |(a, b): (&SharedLine, &SharedLine)| Arc::ptr_eq(a, b);
            assert!(mirror.iter().zip(document.subs.lines()).all(shared));
            assert_eq!(mirror.len(), document.subs.count());
            if before == after {
                continue;
            }
            assert!(history.undo(&mut document), "round {round}");
            assert_eq!(texts(&document).join("|"), before, "round {round}: {ops:?}");
            assert!(history.redo(&mut document));
            assert_eq!(texts(&document).join("|"), after, "round {round}: {ops:?}");
        }
    }

    #[test]
    fn undo_restores_selection_and_cursor() {
        let (mut history, mut document) = (UndoHistory::new(), document(6));
        document.subs.set_current(Some(2));
        document.subs.selection = Some(Selection::range(1, 3));
        history.dispatch(&mut document, None, |d| d.subs.delete_indices([1, 2, 3]));
        assert!(document.subs.selection.is_none());
        history.undo(&mut document);
        assert_eq!(document.subs.current_sub(), Some(2));
        assert_eq!(document.subs.selection, Some(Selection::range(1, 3)));
    }

    #[test]
    fn dict_patch_restores_changed_added_and_removed_keys() {
        let mut container = OrderedMap::default();
        container.insert("kept", "same".to_owned());
        container.insert("changed", "new value".to_owned());
        container.insert("removed", "gone".to_owned());
        // "removed" existed before, "added" did not
        let patch = vec![
            ("changed".to_owned(), Some("old value".to_owned())),
            ("removed".to_owned(), Some("was there".to_owned())),
            ("added".to_owned(), None),
        ];

        let inverse = apply_dict_patch(&mut container, patch);

        let got: Vec<(&str, &String)> = container.iter().collect();
        assert_eq!(got.len(), 3);
        assert_eq!(
            container.get("changed").map(String::as_str),
            Some("old value")
        );
        assert_eq!(
            container.get("removed").map(String::as_str),
            Some("was there")
        );
        assert_eq!(
            inverse,
            vec![
                ("changed".to_owned(), Some("new value".to_owned())),
                ("removed".to_owned(), Some("gone".to_owned())),
                ("added".to_owned(), None),
            ]
        );
    }

    #[test]
    fn undo_restores_styles_script_info_and_extra_sections() {
        let (mut history, mut document) = (UndoHistory::new(), document(1));
        document.styles.push(AssStyle::default());
        document.script_info.insert("Title", "Original".to_owned());
        document.script_info_comments.push("; original".to_owned());
        document
            .extra_sections
            .insert("[Garbage]", vec!["orig: 1".to_owned()]);
        history.dispatch(&mut document, None, |_| ());

        history.dispatch(&mut document, None, |d| {
            d.styles[0].font_size = 40.0;
            d.script_info.insert("Title", "Edited".to_owned());
            d.script_info_comments[0] = "; edited".to_owned();
            d.extra_sections
                .insert("[Garbage]", vec!["edited: 2".to_owned()]);
        });
        history.undo(&mut document);

        assert!((document.styles[0].font_size - 20.0).abs() < f64::EPSILON);
        assert_eq!(
            document.script_info.get("Title").map(String::as_str),
            Some("Original")
        );
        assert_eq!(document.script_info_comments[0], "; original");
        assert_eq!(
            document.extra_sections.get("[Garbage]"),
            Some(&vec!["orig: 1".to_owned()])
        );

        history.redo(&mut document);
        assert!((document.styles[0].font_size - 40.0).abs() < f64::EPSILON);
        assert_eq!(
            document.script_info.get("Title").map(String::as_str),
            Some("Edited")
        );
        assert_eq!(document.script_info_comments[0], "; edited");
        assert_eq!(
            document.extra_sections.get("[Garbage]"),
            Some(&vec!["edited: 2".to_owned()])
        );
    }

    #[test]
    fn a_fresh_document_is_not_modified() {
        let history = UndoHistory::new();
        assert!(!history.is_modified());
        assert_eq!(history.content_version(), 0);
    }

    #[test]
    fn undo_clears_the_modified_flag_and_redo_sets_it() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        delete_first(&mut history, &mut document);
        assert!(history.is_modified());
        history.undo(&mut document);
        assert!(!history.is_modified());
        history.redo(&mut document);
        assert!(history.is_modified());
    }

    #[test]
    fn mark_saved_then_undo_reports_modified_again() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        delete_first(&mut history, &mut document);
        history.mark_saved();
        assert!(!history.is_modified());
        history.undo(&mut document);
        assert!(history.is_modified());
        history.redo(&mut document);
        assert!(!history.is_modified());
    }

    #[test]
    fn content_version_follows_undo_and_redo() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        assert_eq!(history.content_version(), 0);
        delete_first(&mut history, &mut document);
        delete_first(&mut history, &mut document);
        assert_eq!(history.content_version(), 2);
        history.undo(&mut document);
        assert_eq!(history.content_version(), 1);
        history.undo(&mut document);
        assert_eq!(history.content_version(), 0);
        history.redo(&mut document);
        assert_eq!(history.content_version(), 1);
    }

    #[test]
    fn a_diverging_edit_is_not_mistaken_for_the_abandoned_branch() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        delete_first(&mut history, &mut document);
        history.mark_saved();
        history.undo(&mut document);
        history.dispatch(&mut document, None, |d| d.subs.delete_indices([1]));
        assert!(history.is_modified());
    }

    #[test]
    fn undolevels_caps_the_changes_kept() {
        for (levels, undone) in [(1000, 4), (2, 2)] {
            let (mut history, mut document) = (UndoHistory::new(), document(6));
            history.set_levels(levels);
            for _ in 0..4 {
                delete_first(&mut history, &mut document);
            }
            assert_eq!(undo_steps(&mut history, &mut document), undone);
            assert_eq!(document.subs.count(), 2 + undone);
        }
    }

    #[test]
    fn a_run_of_nudges_is_one_undo_step() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        let (start, end) = (
            document.subs.line(0).start_time_ms,
            document.subs.line(0).end_time_ms,
        );
        nudge(&mut history, &mut document, 10, "start");
        nudge(&mut history, &mut document, 10, "start");
        nudge(&mut history, &mut document, -5, "start");

        assert_eq!(undo_steps(&mut history, &mut document), 1);
        assert_eq!(document.subs.line(0).start_time_ms, start);
        history.redo(&mut document);
        assert_eq!(document.subs.line(0).start_time_ms, start + 15);
        assert_eq!(document.subs.line(0).end_time_ms, end);
    }

    #[test]
    fn the_other_edge_starts_another_step() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        nudge(&mut history, &mut document, 10, "start");
        nudge(&mut history, &mut document, 10, "end");
        nudge(&mut history, &mut document, 10, "end");
        assert_eq!(undo_steps(&mut history, &mut document), 2);
    }

    #[test]
    fn a_run_of_nudges_ends() {
        type Between = fn(&mut UndoHistory, &mut Document);
        let betweens: [(Between, usize); 3] = [
            (|_, d| d.subs.set_current(Some(1)), 2),
            (
                |h, d| h.dispatch(d, None, |d| d.subs.delete_indices([3])),
                3,
            ),
            (|h, _| h.mark_saved(), 2),
        ];
        for (between, steps) in betweens {
            let (mut history, mut document) = (UndoHistory::new(), document(4));
            nudge(&mut history, &mut document, 10, "start");
            between(&mut history, &mut document);
            nudge(&mut history, &mut document, 10, "start");
            assert_eq!(undo_steps(&mut history, &mut document), steps);
        }
    }

    #[test]
    fn nudging_back_leaves_nothing_to_undo() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        nudge(&mut history, &mut document, 10, "start");
        nudge(&mut history, &mut document, -10, "start");
        assert!(!history.is_modified());
        assert_eq!(undo_steps(&mut history, &mut document), 0);
    }

    #[test]
    fn an_undo_ends_a_run_of_nudges() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        let start = document.subs.line(0).start_time_ms;
        nudge(&mut history, &mut document, 10, "start");
        nudge(&mut history, &mut document, 10, "start");
        history.undo(&mut document);
        nudge(&mut history, &mut document, 5, "start");
        assert_eq!(document.subs.line(0).start_time_ms, start + 5);
        assert_eq!(undo_steps(&mut history, &mut document), 1);
        assert_eq!(document.subs.line(0).start_time_ms, start);
    }

    #[test]
    fn changes_outside_a_dispatch_are_not_a_step() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        delete_first(&mut history, &mut document);
        document.subs.line_mut(0).text = "loaded".to_owned();
        history.dispatch(&mut document, None, |d| {
            d.subs.line_mut(1).text = "x".to_owned();
        });
        history.undo(&mut document);
        assert_eq!(document.subs.line(0).text, "loaded");
        assert_eq!(document.subs.line(1).text, "line 2");
    }

    #[test]
    fn undo_keeps_the_document_and_its_namespace() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        let at = std::ptr::from_ref(&document.subs);
        delete_first(&mut history, &mut document);
        history.undo(&mut document);
        assert!(std::ptr::eq(at, &raw const document.subs));
    }

    #[test]
    fn an_anchor_follows_its_line_through_edits_and_undo() {
        let (mut history, mut document) = (UndoHistory::new(), document(6));
        history.dispatch(&mut document, None, |_| {});
        let anchor = history.anchor_line(&mut document, 3);
        delete_first(&mut history, &mut document);
        assert_eq!(history.anchor_position(anchor), Some(2));
        history.dispatch(&mut document, None, |d| {
            d.subs.insert_line(0, Some(SubtitleLine::with_text("new")));
            d.subs
                .insert_line(0, Some(SubtitleLine::with_text("newer")));
        });
        assert_eq!(history.anchor_position(anchor), Some(4));
        history.undo(&mut document);
        assert_eq!(history.anchor_position(anchor), Some(2));
        history.undo(&mut document);
        assert_eq!(history.anchor_position(anchor), Some(3));
        history.redo(&mut document);
        assert_eq!(history.anchor_position(anchor), Some(2));
    }

    #[test]
    fn an_undo_asked_for_inside_a_command_is_refused() {
        let (mut history, mut document) = (UndoHistory::new(), document(3));
        delete_first(&mut history, &mut document);
        let asked = history.dispatch_with(&mut document, None, |d, history| {
            d.subs.line_mut(0).text = "edited".to_owned();
            (history.undo(), history.redo())
        });
        let refused = Err(UndoError::InsideCommand);
        assert_eq!(asked, (refused, refused));
        // the command's own edit is its step; the one before is untouched
        assert_eq!(texts(&document), ["edited", "line 2"]);
        assert_eq!(history.undo_len(), 2);
        assert!(history.undo(&mut document));
        assert_eq!(texts(&document), ["line 1", "line 2"]);
        assert!(history.undo(&mut document));
        assert_eq!(texts(&document), ["line 0", "line 1", "line 2"]);
    }

    #[test]
    fn an_anchor_between_two_distant_edits_moves_with_its_line() {
        let (mut history, mut document) = (UndoHistory::new(), document(10_000));
        history.dispatch(&mut document, None, |_| {});
        let (between, after) = (
            history.anchor_line(&mut document, 5000),
            history.anchor_line(&mut document, 9500),
        );
        let at = |history: &UndoHistory| {
            (
                history.anchor_position(between),
                history.anchor_position(after),
            )
        };
        history.dispatch(&mut document, None, |d| d.subs.delete_indices([10, 9000]));
        assert_eq!(at(&history), (Some(4999), Some(9498)));
        assert_eq!(document.subs.line(4999).text, "line 5000");
        history.undo(&mut document);
        assert_eq!(at(&history), (Some(5000), Some(9500)));
        history.redo(&mut document);
        assert_eq!(at(&history), (Some(4999), Some(9498)));
        history.undo(&mut document);
        history.dispatch(&mut document, None, |d| {
            d.subs.insert(9000, SubtitleLine::with_text("b"));
            d.subs.line_mut(5000).text = "edited".to_owned();
            d.subs.insert(10, SubtitleLine::with_text("a"));
        });
        assert_eq!(at(&history), (Some(5001), Some(9502)));
        assert_eq!(document.subs.line(5001).text, "edited");
        history.undo(&mut document);
        assert_eq!(at(&history), (Some(5000), Some(9500)));
        history.redo(&mut document);
        assert_eq!(at(&history), (Some(5001), Some(9502)));
    }

    #[test]
    fn an_edited_line_beside_a_deleted_one_keeps_its_anchor() {
        // the edit is told apart from the deletion by its timing
        let (mut history, mut document) = (UndoHistory::new(), document(10));
        for (index, start) in (0..10).zip((0..).step_by(1000)) {
            document.subs.line_mut(index).start_time_ms = start;
        }
        history.dispatch(&mut document, None, |_| {});
        let anchor = history.anchor_line(&mut document, 5);
        history.dispatch(&mut document, None, |d| {
            d.subs.line_mut(5).text = "edited".to_owned();
            d.subs.remove(4);
        });
        assert_eq!(history.anchor_position(anchor), Some(4));
        history.undo(&mut document);
        assert_eq!(history.anchor_position(anchor), Some(5));
        history.redo(&mut document);
        assert_eq!(history.anchor_position(anchor), Some(4));
    }

    #[test]
    fn an_anchor_follows_edits_made_outside_a_command() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        history.dispatch(&mut document, None, |_| {});
        let anchor = history.anchor_line(&mut document, 2);
        document.subs.remove(0);
        history.dispatch(&mut document, None, |d| {
            d.subs.line_mut(0).text = "x".to_owned();
        });
        assert_eq!(history.anchor_position(anchor), Some(1));
    }

    #[test]
    fn a_deleted_line_is_gone_for_good() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        history.dispatch(&mut document, None, |_| {});
        let anchor = history.anchor_line(&mut document, 0);
        delete_first(&mut history, &mut document);
        assert_eq!(history.anchor_position(anchor), None);
        history.undo(&mut document);
        assert_eq!(history.anchor_position(anchor), None);
    }

    #[test]
    fn a_released_anchor_is_dead_and_its_slot_reused() {
        let (mut history, mut document) = (UndoHistory::new(), document(4));
        history.dispatch(&mut document, None, |_| {});
        let first = history.anchor_line(&mut document, 1);
        history.release_anchor(first);
        assert_eq!(history.anchor_position(first), None);
        let second = history.anchor_line(&mut document, 2);
        assert_ne!(first, second);
        assert_eq!(history.anchor_position(first), None);
        assert_eq!(history.anchor_position(second), Some(2));
        history.release_anchor(first);
        assert_eq!(history.anchor_position(second), Some(2));
    }
}
