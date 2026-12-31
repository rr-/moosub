//! Memory budgets for the document model (round "model").
//!
//! Each budget sits a little above the number measured when it was
//! written (noted beside it), so growth in a hot struct or an allocation
//! slipping into a read path fails here first.

use crate::common;

use std::sync::Arc;

use moosub_core::changes::{ChangeBus, Topic};
use moosub_core::document::languages::{settle, text_of};
use moosub_core::document::namespace::SubsEvent;
use moosub_core::document::subs_query::{SearchOptions, find_matches};
use moosub_core::document::{Document, Selection, SubsNamespace, SubtitleLine};
use moosub_core::event_hook::{EventBus, Outbox};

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
    // text and (one line in five) the actor. The style is the one shared
    // "Default", the rarely used strings are not allocated.
    let own = size_of::<SubtitleLine>();
    assert_eq!(own, 192, "SubtitleLine changed size: update the budgets");
    // measured 232 = 192 + 39 + 8/5 (actor); 224 at 184 bytes, before
    // the line id; it was 391 at 344 bytes
    assert!(per_line <= 243, "{per_line} B/line");
    drop(lines);

    // A document shares its lines (`Arc<SubtitleLine>`, so the undo
    // mirror, undo steps and disk snapshots hold pointers, not copies):
    // each line costs the Arc's two counts (16 B) and the list's pointer
    // (8 B) on top. Measured 256 = 232 + 16 + 8.
    let (document, usage) = common::measure(|| sample_document(LINES));
    let per_line = usage.retained / LINES;
    eprintln!("document lines: {per_line} B/line, {usage:?}");
    assert!(per_line <= 267, "{per_line} B/line");
    drop(document);

    // Growing a document line by line may leave up to half the Vec idle.
    let (document, usage) = common::measure(|| {
        let mut subs = SubsNamespace::default();
        for index in 0..LINES {
            subs.insert_line(index, Some(sample_line(index)));
            subs.outbox.clear();
        }
        subs
    });
    eprintln!("grown by insert_line: {} B/line", usage.retained / LINES);
    // the Vec of pointers doubled to 16384 slots for 10000 lines:
    // 8 * 16384 / 10000 + the 208-byte Arc (16 B of counts and the line)
    // + 41 of heap, measured 261 (342 when lines were values, 611 before
    // that)
    assert!(usage.retained / LINES <= 273, "{usage:?}");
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
        for line in subs.iter() {
            sum += line.text.len() + line.style.len() + line.actor.len() + line.kind.as_str().len();
            sum += usize::from(line.view.is_none());
        }
        for line in subs.iter().step_by(7) {
            sum += text_of(line, "").len() + text_of(line, "note").len();
        }
        sum += subs.count() + subs.clamp_index(usize::MAX);
        sum += subs.current_sub().unwrap_or(0);
        sum += subs.effective_range().map_or(0, |(start, end)| start + end);
        let selection = subs.selection.as_ref().unwrap();
        sum += selection.ordered_indices().len() + usize::from(selection.contains(300));
        sum += selection.normalized().1;
        sum += usize::from(subs.line(0) == subs.line(1));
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
    let (none, small_usage) = common::measure(|| find_matches(&small, "zebra", &options));
    assert!(none.is_empty());
    let (none, large_usage) = common::measure(|| find_matches(&large, "zebra", &options));
    assert!(none.is_empty());
    eprintln!("miss: small {small_usage:?}, large {large_usage:?}");
    assert_eq!(large_usage.allocations, small_usage.allocations);
    assert_eq!(large_usage.peak, small_usage.peak);

    // every line matches: a result per line and little else
    let (hits, usage) = common::measure(|| find_matches(&large, "fox", &SearchOptions::default()));
    assert_eq!(hits.len(), LINES);
    let per_hit = usage.retained / LINES;
    eprintln!("hit: {per_hit} B/hit, {usage:?}");
    // a hit's `languages` list is 24 bytes of the 283
    assert!(per_hit <= 290, "{per_hit} B/hit");
}

#[derive(Default)]
struct Ctx {
    subs: SubsNamespace,
    hits: usize,
}

fn outbox_of(ctx: &mut Ctx) -> &mut Outbox<SubsEvent> {
    &mut ctx.subs.outbox
}

#[test]
fn dispatching_with_no_subscribers_allocates_nothing() {
    let mut bus = EventBus::<Ctx, SubsEvent>::new();
    let mut changes = ChangeBus::default();
    let mut ctx = Ctx {
        subs: SubsNamespace::new(sample_lines(10)),
        hits: 0,
    };
    // warm-up: the outbox and the bus's batch buffer reach their capacity
    ctx.subs.goto(1);
    bus.dispatch(&mut ctx, outbox_of).unwrap();
    let ((), usage) = common::measure(|| {
        for round in 0..1000 {
            changes.notify(Topic::DOCUMENT | Topic::CURSOR);
            changes.take();
            ctx.subs.goto(round % 10);
            ctx.subs.move_current(1);
            bus.dispatch(&mut ctx, outbox_of).unwrap();
        }
    });
    assert_eq!(usage.allocations, 0, "{usage:?}");
}

#[test]
fn a_dispatch_with_subscribers_allocates_nothing_either() {
    let mut bus = EventBus::<Ctx, SubsEvent>::new();
    for _ in 0..4 {
        bus.subscribe(|ctx, SubsEvent::CurrentSubChanged(value)| {
            ctx.hits += value.unwrap_or(0);
        });
    }
    let mut ctx = Ctx {
        subs: SubsNamespace::new(sample_lines(10)),
        hits: 0,
    };
    ctx.subs.goto(1);
    bus.dispatch(&mut ctx, outbox_of).unwrap();
    ctx.hits = 0;
    let ((), usage) = common::measure(|| {
        for round in 0..1000 {
            ctx.subs.goto(round % 10);
            bus.dispatch(&mut ctx, outbox_of).unwrap();
        }
    });
    assert_eq!(usage.allocations, 0, "{usage:?}");
    // 1000 gotos; the ones onto the current line record nothing
    assert!(ctx.hits > 0);
}

#[test]
fn a_subscription_costs_one_vec_growth() {
    let mut bus = EventBus::<(), ()>::new();
    let ((), usage) = common::measure(|| {
        let id = bus.subscribe(|(), ()| {});
        bus.unsubscribe(id);
    });
    eprintln!("subscribe+unsubscribe: {usage:?}");
    // the Vec grows once; a capture-free closure is zero-sized
    assert!(usage.allocations <= 1, "{usage:?}");
    assert!(bus.is_empty());
}

/// 10k lines in two languages, `en` edited and `pl` on the side.
fn bilingual_document() -> Document {
    let mut document = sample_document(LINES);
    document.languages = vec!["en".to_owned(), "pl".to_owned()];
    document.view = Some(Arc::new(("en".to_owned(), "pl".to_owned())));
    for line in document.subs.iter_mut() {
        "po polsku".clone_into(&mut line.note);
        line.view.clone_from(&document.view);
    }
    document
}

#[test]
fn settling_a_settled_multilingual_document_allocates_nothing() {
    let mut document = bilingual_document();
    let ((), usage) = common::measure(|| settle(&mut document));
    eprintln!("settle, nothing moves: {usage:?}");
    assert_eq!(usage.allocations, 0, "{usage:?}");
}

#[test]
fn settling_allocates_for_the_lines_that_move_only() {
    const MOVED: usize = 50;
    let mut document = bilingual_document();
    // lines that came from elsewhere laid out the other way round
    for line in document.subs.iter_mut().take(MOVED) {
        std::mem::swap(&mut line.text, &mut line.note);
        line.view = Some(Arc::new(("pl".to_owned(), "en".to_owned())));
    }
    let before: Vec<SubtitleLine> = document.subs.iter().take(MOVED).cloned().collect();
    let ((), usage) = common::measure(|| settle(&mut document));
    eprintln!("settle, {MOVED} move: {usage:?}");
    // per moved line: a map node and the two keys cloned out of the view; measured 3
    assert!(usage.allocations <= 4 * MOVED, "{usage:?}");
    assert!(usage.peak <= MOVED * 400, "{usage:?}");
    assert_eq!(
        document.subs.line(0).text,
        "00000 the quick brown fox jumps over it"
    );
    assert_eq!(document.subs.line(0).view, document.view);
    // rearranging is no edit
    assert!(document.subs.iter().take(MOVED).eq(before.iter()));
    let ((), again) = common::measure(|| settle(&mut document));
    assert_eq!(again.allocations, 0, "{again:?}");
}

#[test]
fn a_bulk_edit_retains_only_what_it_adds() {
    let mut document = sample_document(LINES);
    // rewriting every text, 39 -> 61 bytes: +20 bytes each (+ allocator rounding is not counted)
    let ((), usage) = common::measure(|| {
        for line in document.subs.iter_mut() {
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
    // capacity) retains each line's Arc (208 B: the counts and the line)
    // and its heap (text, the actor), minus the 8000 bytes of selection
    // that insert_line drops; measured 240_600 (39_600 when lines were
    // values and lived in the Vec's slots)
    let ((), usage) = common::measure(|| {
        for index in 0..1000 {
            document.subs.insert_line(index, Some(sample_line(index)));
            document.subs.outbox.clear(); // the owner drains after each command
        }
    });
    eprintln!("insert 1000: {usage:?}");
    assert!(usage.retained <= 1000 * 248, "{usage:?}");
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
