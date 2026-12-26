//! Memory budgets for the document model (round "model").
//!
//! Each budget sits a little above the number measured when it was
//! written (noted beside it), so growth in a hot struct or an allocation
//! slipping into a read path fails here first.

mod common;

use visub_core::changes::{ChangeBus, Topic};
use visub_core::document::languages::text_of;
use visub_core::document::subs_query::{SearchOptions, find_matches};
use visub_core::document::{Document, Selection, SubsNamespace, SubtitleLine};
use visub_core::event_hook::EventHook;

install!();

const LINES: usize = 10_000;

/// A realistic line: 39 ASCII characters of text, the default style, an
/// actor on every fifth line, timed one after the other.
fn sample_line(index: usize) -> SubtitleLine {
    let mut line =
        SubtitleLine::with_text(&format!("{index:05} the quick brown fox jumps over it"));
    assert_eq!(line.text.len(), 39);
    if index.is_multiple_of(5) {
        "Narrator".clone_into(&mut line.actor);
    }
    line.start_time_ms = i64::try_from(index).unwrap() * 3000;
    line.end_time_ms = line.start_time_ms + 2500;
    line
}

fn sample_lines(count: usize) -> Vec<SubtitleLine> {
    (0..count).map(sample_line).collect()
}

fn sample_document(count: usize) -> Document {
    let mut document = Document::new();
    document.subs = SubsNamespace::new(sample_lines(count));
    document
}

#[test]
fn bytes_per_line_stay_small() {
    let (lines, usage) = common::measure(|| sample_lines(LINES));
    let per_line = usage.retained / LINES;
    eprintln!("exact-capacity lines: {per_line} B/line, {usage:?}");
    // The struct itself is `size_of`; the heap behind it is the 39-byte
    // text, the 7-byte "Default" style and (one line in five) the actor.
    let own = size_of::<SubtitleLine>();
    assert_eq!(own, 344, "SubtitleLine changed size: update the budgets");
    // measured 391 = 344 + 39 + 7 + 8/5 (actor)
    assert!(per_line <= 400, "{per_line} B/line");
    drop(lines);

    // Growing a document line by line may leave up to half the Vec idle.
    let (document, usage) = common::measure(|| {
        let mut subs = SubsNamespace::default();
        for index in 0..LINES {
            subs.insert_line(index, Some(sample_line(index)));
        }
        subs
    });
    eprintln!("grown by insert_line: {} B/line", usage.retained / LINES);
    // measured 611: the Vec doubled to 16384 slots for 10000 lines
    assert!(usage.retained / LINES <= 650, "{usage:?}");
    assert_eq!(document.count(), LINES);
}

#[test]
fn read_paths_allocate_nothing() {
    let mut document = sample_document(LINES);
    document.subs.selection = Some(Selection::range(100, 900));
    document.subs.goto(500);

    let (checksum, usage) = common::measure(|| {
        let subs = &document.subs;
        let mut sum = 0usize;
        for line in &subs.lines {
            sum += line.text.len() + line.style.len() + line.actor.len() + line.kind.as_str().len();
            sum += usize::from(line.view.is_none());
        }
        for line in subs.lines.iter().step_by(7) {
            sum += text_of(line, "").len() + text_of(line, "note").len();
        }
        sum += subs.count() + subs.clamp_index(usize::MAX);
        sum += subs.current_sub().unwrap_or(0);
        sum += subs.effective_range().map_or(0, |(start, end)| start + end);
        let selection = subs.selection.as_ref().unwrap();
        sum += selection.ordered_indices().len() + usize::from(selection.contains(300));
        sum += selection.normalized().1;
        sum += usize::from(subs.lines[0] == subs.lines[1]);
        sum += document.audio_track() as usize;
        sum
    });
    assert!(checksum > LINES);
    assert_eq!(usage.allocations, 0, "{usage:?}");
}

#[test]
fn searching_allocates_per_query_not_per_line() {
    let small = sample_lines(100);
    let large = sample_lines(LINES);
    let options = SearchOptions {
        all_fields: true,
        ..SearchOptions::default()
    };
    // no line matches: all that is allocated is compiling the query
    let (none, small_usage) = common::measure(|| find_matches(&small, "zebra", options));
    assert!(none.is_empty());
    let (none, large_usage) = common::measure(|| find_matches(&large, "zebra", options));
    assert!(none.is_empty());
    eprintln!("miss: small {small_usage:?}, large {large_usage:?}");
    assert_eq!(large_usage.allocations, small_usage.allocations);
    assert_eq!(large_usage.peak, small_usage.peak);

    // every line matches: a result per line and little else
    let (hits, usage) = common::measure(|| find_matches(&large, "fox", SearchOptions::default()));
    assert_eq!(hits.len(), LINES);
    let per_hit = usage.retained / LINES;
    eprintln!("hit: {per_hit} B/hit, {usage:?}");
    assert!(per_hit <= 270, "{per_hit} B/hit");
}

#[test]
fn emitting_with_no_subscribers_allocates_nothing() {
    let mut hook = EventHook::<Option<usize>>::new();
    let mut bus = ChangeBus::default();
    let mut subs = SubsNamespace::new(sample_lines(10));
    let ((), usage) = common::measure(|| {
        for round in 0..1000 {
            hook.emit(&Some(round));
            bus.notify(Topic::DOCUMENT | Topic::CURSOR);
            subs.goto(round % 10);
            subs.move_current(1);
        }
    });
    assert_eq!(usage.allocations, 0, "{usage:?}");
}

#[test]
fn an_emit_with_subscribers_allocates_nothing_either() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let hits = Arc::new(AtomicUsize::new(0));
    let mut hook = EventHook::<usize>::new();
    for _ in 0..4 {
        let hits = Arc::clone(&hits);
        hook.subscribe(move |value| {
            hits.fetch_add(*value, Ordering::Relaxed);
        });
    }
    let ((), usage) = common::measure(|| (0..1000).for_each(|n| hook.emit(&n)));
    assert_eq!(usage.allocations, 0, "{usage:?}");
    assert_eq!(hits.load(Ordering::Relaxed), 4 * 499_500);
}

#[test]
fn a_subscription_costs_one_vec_growth() {
    let mut hook = EventHook::<()>::new();
    let ((), usage) = common::measure(|| {
        let id = hook.subscribe(|()| {});
        hook.unsubscribe(id);
    });
    eprintln!("subscribe+unsubscribe: {usage:?}");
    // the Vec grows once (4 slots of 24 bytes); a capture-free closure is zero-sized
    assert!(usage.allocations <= 1, "{usage:?}");
    assert!(hook.is_empty());
}

#[test]
fn a_bulk_edit_retains_only_what_it_adds() {
    let mut document = sample_document(LINES);
    // rewriting every text, 39 -> 61 bytes: +20 bytes each (+ allocator rounding is not counted)
    let ((), usage) = common::measure(|| {
        for line in &mut document.subs.lines {
            line.text.push_str(" and then it runs away");
        }
    });
    eprintln!("longer texts: {usage:?}");
    // Vec doubling reserves 78 bytes for the 61 needed: 39 B/line extra,
    // measured 390_000 in total
    assert!(usage.retained <= LINES * 44, "{usage:?}");

    // deleting half the lines frees them and keeps the temporary indices
    // out of the retained size
    let ((), usage) = common::measure(|| {
        document.subs.delete_indices((0..LINES).step_by(2));
    });
    eprintln!("delete half: {usage:?}");
    assert_eq!(document.subs.count(), LINES / 2);
    assert_eq!(usage.retained, 0, "{usage:?}");
    // the doomed-index list, grown by doubling to 8192 slots
    assert!(usage.peak <= 65_536 + 1024, "{usage:?}");

    // reordering a block of 1000 lines needs a few n-sized scratch
    // vectors while it runs and keeps nothing
    document.subs.selection = Some(Selection::range(100, 1099));
    let ((), usage) = common::measure(|| {
        assert!(document.subs.move_indices(100..1100, 1));
    });
    eprintln!("move 1000: {usage:?}");
    assert_eq!(usage.retained, 0, "{usage:?}");
    // measured 96_192: origin and now_at (5000 slots each) and the index list
    assert!(usage.peak <= 100_000, "{usage:?}");

    // inserting 1000 lines into the room delete left (the Vec keeps its
    // capacity) retains a line's heap each: text, style, the actor, minus
    // the 8000 bytes of selection that insert_line drops; measured 39_600
    let ((), usage) = common::measure(|| {
        for index in 0..1000 {
            document.subs.insert_line(index, Some(sample_line(index)));
        }
    });
    eprintln!("insert 1000: {usage:?}");
    assert!(usage.retained <= 1000 * 50, "{usage:?}");
}

#[test]
fn a_whole_document_selection_is_eight_bytes_a_line() {
    let ((), usage) = {
        let mut slot = None;
        let ((), usage) = common::measure(|| slot = Some(Selection::range(0, LINES - 1)));
        assert_eq!(slot.unwrap().len(), LINES);
        ((), usage)
    };
    eprintln!("selection: {usage:?}");
    assert!(usage.retained <= LINES * 8 + 16, "{usage:?}");
}
