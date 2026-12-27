//! Memory budgets for the sync modules (round "undo-sync"): the debouncer,
//! the file watcher's pump, autosave and the disk check.
//!
//! A loop turn that has nothing to do must allocate nothing; an autosave
//! of a big document costs its output buffer and a constant; checking a
//! file that did not change reads it into a buffer kept from the last
//! check. Each budget sits a little above the number measured when it was
//! written (noted beside it).

use crate::common;

use std::collections::HashSet;
use std::fs;
use std::iter::once;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use moosub_core::ass::DumpOptions;
use moosub_core::changes::Topic;
use moosub_core::debounce::{Clock, Debouncer, ManualClock};
use moosub_core::disk_merge::{DiskContent, merge};
use moosub_core::disk_sync::{DiskSync, Viewer};
use moosub_core::document::{Document, SubsNamespace, SubtitleLine};
use moosub_core::file_watch::{NotifyWatcher, PathWatcher, Settling};
use moosub_core::includes::IncludeCache;
use moosub_core::recovery::{Recovery, RecoverySource};
use moosub_core::subtitle_files::{load_subtitles, save_subtitles};
use moosub_core::undo::UndoHistory;

const LINES: usize = 10_000;

/// A fresh directory under the system's temp dir, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("moosub-mem-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("makes a temp dir");
        Self(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sample_line(index: usize) -> SubtitleLine {
    let mut line =
        SubtitleLine::with_text(&format!("{index:05} the quick brown fox jumps over it"));
    if index.is_multiple_of(5) {
        "Narrator".clone_into(&mut line.actor);
    }
    line.start_time_ms = i64::try_from(index).unwrap() * 3000;
    line.end_time_ms = line.start_time_ms + 2500;
    line
}

/// A 10k-line document saved to `subs.ass` in `dir` and loaded back.
fn big_document(dir: &Path) -> (Document, PathBuf) {
    let path = dir.join("subs.ass");
    let mut document = Document::new();
    document.subs = SubsNamespace::new((0..LINES).map(sample_line).collect());
    save_subtitles(
        &document,
        &path,
        &mut IncludeCache::new(),
        DumpOptions::default(),
    )
    .expect("saves");
    (load_subtitles(&path).expect("loads"), path)
}

#[test]
fn a_debounce_tick_allocates_nothing() {
    let clock = ManualClock::new();
    let mut debouncer = Debouncer::new(Duration::from_secs(2));
    let (fired, usage) = common::measure(|| {
        debouncer.schedule(clock.now());
        let early = debouncer.poll(Duration::from_secs(1));
        let left = debouncer.time_left(Duration::from_secs(1));
        let late = debouncer.poll(Duration::from_secs(3));
        (early, left, late)
    });
    assert_eq!(fired, (false, Some(Duration::from_secs(1)), true));
    eprintln!("schedule and poll: {usage:?}");
    // measured 0 allocations
    assert_eq!(usage.allocations, 0, "{usage:?}");
}

#[test]
fn an_idle_pump_allocates_nothing() {
    let dir = Dir::new("pump");
    let file = dir.0.join("subs.ass");
    fs::write(&file, "x").expect("writes");

    let clock = ManualClock::new();
    let mut settling = Settling::with_clock(&clock, Duration::from_millis(200));
    settling.set_wanted(&[file.as_path()]);
    let mut changed: Vec<PathBuf> = Vec::with_capacity(4);
    let ((), usage) = common::measure(|| {
        for _ in 0..100 {
            settling.pump_settled(&mut changed);
            assert!(settling.next_due().is_none());
        }
    });
    eprintln!("100 idle settling pumps: {usage:?}");
    // measured 0 allocations
    assert_eq!(usage.allocations, 0, "{usage:?}");
    assert!(changed.is_empty());

    let mut watcher = NotifyWatcher::new(|| {}).expect("watches");
    assert!(watcher.set_paths(&[file.as_path()]).is_empty());
    watcher.pump(&mut changed);
    let ((), usage) = common::measure(|| {
        for _ in 0..100 {
            watcher.pump(&mut changed);
            assert!(watcher.next_wake().is_none());
        }
    });
    eprintln!("100 idle notify pumps: {usage:?}");
    // measured 0 allocations
    assert_eq!(usage.allocations, 0, "{usage:?}");
    assert!(changed.is_empty());
}

#[test]
fn an_idle_recovery_pump_allocates_nothing() {
    let dir = Dir::new("idle-recovery");
    let (document, _) = big_document(&dir.0);
    let history = UndoHistory::new();
    let clock = ManualClock::new();
    let mut recovery = Recovery::with_clock(dir.0.join("recovery"), &clock);
    let source = || {
        once(RecoverySource {
            key: 1,
            document: &document,
            history: &history,
        })
    };
    let ((), usage) = common::measure(|| {
        for _ in 0..100 {
            recovery.pump(source());
            recovery.on_changed(Topic::CURSOR, source());
        }
    });
    eprintln!("100 idle recovery pumps: {usage:?}");
    // measured 0 allocations
    assert_eq!(usage.allocations, 0, "{usage:?}");
}

#[test]
fn autosaving_10k_lines_costs_a_constant_beyond_the_output() {
    let dir = Dir::new("autosave");
    let (mut document, _) = big_document(&dir.0);
    let mut history = UndoHistory::new();
    let clock = ManualClock::new();
    let mut recovery = Recovery::with_clock(dir.0.join("recovery"), &clock);
    let edit = |history: &mut UndoHistory, document: &mut Document, text: &str| {
        history.dispatch(document, None, |d| {
            d.subs.line_mut(0).text = text.to_owned();
        });
    };
    // the first autosave grows the buffer and makes the directory
    edit(&mut history, &mut document, "first");
    recovery.write_all(once(RecoverySource {
        key: 1,
        document: &document,
        history: &history,
    }));
    edit(&mut history, &mut document, "second");
    let ((), usage) = common::measure(|| {
        recovery.write_all(once(RecoverySource {
            key: 1,
            document: &document,
            history: &history,
        }));
    });
    let size = fs::metadata(recovery.path_for(document.source_path.as_deref().expect("a file")))
        .expect("written")
        .len();
    eprintln!("autosave of {LINES} lines ({size} B on disk): {usage:?}");
    assert!(size > 500_000, "{size}");
    // the output goes into a buffer kept from the last autosave; what is
    // left is the temp file's name and the paths.
    // measured 16 allocations, peak 242 B, for 916 kB written
    assert!(usage.allocations <= 20, "{usage:?}");
    assert!(usage.peak <= 512, "{usage:?}");
}

#[test]
fn checking_a_file_that_did_not_change_allocates_little() {
    let dir = Dir::new("check");
    let (mut document, path) = big_document(&dir.0);
    let mut history = UndoHistory::new();
    let mut sync = DiskSync::open(&document, &mut history);
    // the first check sizes the read buffer
    sync.check(&mut document, &mut history, Viewer::background());
    let ((), usage) = common::measure(|| {
        for _ in 0..10 {
            sync.check(&mut document, &mut history, Viewer::background());
        }
        assert!(!sync.changed_on_disk(&path));
    });
    eprintln!("10 no-op checks and a changed_on_disk of 10k lines: {usage:?}");
    // the file is read into the buffer the last check left; what is left
    // is the path the OS call wants.
    // measured 6 allocations for the 11 reads, peak 112 B
    assert!(usage.allocations <= 10, "{usage:?}");
    assert!(usage.peak <= 256, "{usage:?}");
    assert!(sync.outbox.is_empty());
}

#[test]
fn a_rewrite_with_the_same_content_is_measured() {
    let dir = Dir::new("rewrite");
    let (mut document, path) = big_document(&dir.0);
    let mut history = UndoHistory::new();
    let mut sync = DiskSync::open(&document, &mut history);
    sync.check(&mut document, &mut history, Viewer::background());
    // same lines, other bytes: blank lines the parser drops
    let mut text = fs::read_to_string(&path).expect("reads");
    text.push_str("\n\n");
    fs::write(&path, text).expect("writes");
    let ((), usage) = common::measure(|| {
        sync.check(&mut document, &mut history, Viewer::background());
    });
    eprintln!("same content, other bytes (parse and merge of {LINES} lines): {usage:?}");
    // measured 232k allocations, peak 12.4 MB, 916 kB retained (the file
    // parsed again, kept as the new base): this path is a parse and a
    // merge, no budget, but it must not report a change
    assert!(sync.outbox.is_empty(), "{:?}", sync.outbox.as_slice());
    assert!(!history.is_modified());
}

#[test]
fn merging_one_edit_on_each_side_of_10k_lines_shares_the_rest() {
    let mut base = Document::new();
    base.subs = SubsNamespace::new((0..LINES).map(sample_line).collect());
    let base = DiskContent::of(&base);
    let mut ours = base.clone();
    Arc::make_mut(&mut ours.lines[9000]).text = "mine".to_owned();
    let mut theirs = base.clone();
    theirs.lines = base
        .lines
        .iter()
        .map(|line| Arc::new((**line).clone()))
        .collect();
    Arc::make_mut(&mut theirs.lines[100]).text = "theirs".to_owned();
    let touched = HashSet::new();
    let (result, usage) = common::measure(|| merge(&base, &ours, &theirs, None, &touched));
    eprintln!("merging one edit on each side of {LINES} lines: {usage:?}");
    assert_eq!(result.content.lines[100].text, "theirs");
    assert_eq!(result.content.lines[9000].text, "mine");
    let shared = (result.content.lines.iter().zip(&ours.lines))
        .filter(|(merged, ours)| Arc::ptr_eq(merged, ours))
        .count();
    // every line but the file's edit is the document's own
    assert_eq!(shared, LINES - 1);
    // measured 66 allocations, peak 1.12 MB, 557 kB retained (the line
    // mapping and the kept set, about 50 B a line, and the merged list of
    // pointers); copying each line the file left was 208k allocations
    assert!(usage.allocations <= 100, "{usage:?}");
    assert!(usage.peak <= 1_300_000, "{usage:?}");
    assert!(usage.retained <= 650_000, "{usage:?}");
}
