//! Memory budgets for Lua scripting (round "lua").
//!
//! A cached script is loaded once however many lines call it, and a lint
//! reading its neighbours through `context.lines` costs the same over a
//! 10k-line document as over a 10-line one: nothing copies the lines.
//! The built-in Lua commands (the repo's `commands/*.lua`) cost about the
//! lines they change, whatever the document's size.
//! Each budget sits a little above the number measured when it was
//! written (noted beside it).

#[path = "../../moosub-core/tests/memory/common.rs"]
mod common;

use moosub_core::ass::{DumpOptions, dump_ass};
use std::fs;
use std::path::Path;

use moosub_core::cmd::{Registry, builtin, ex};
use moosub_core::document::{Document, Selection, SubsNamespace, SubtitleLine};
use moosub_core::include_snap::CutSource;
use moosub_core::includes::{IncludeCache, IncludeError};
use moosub_core::input::dispatch_key;
use moosub_core::keymap::{BUNDLED_BINDINGS, Keymap, load_keymap_overlay};
use moosub_core::scripting::{TrustStore, runnable_source, set_scripts_source, source_digest};
use moosub_core::session::Core;
use moosub_core::state::VimMode;
use moosub_core::subtitle_files::load_subtitles;
use moosub_core::testing::machine::Machine;
use moosub_lua::{LintInput, Plugins, ScriptRunner};
use std::sync::Arc;

install!();

const SCRIPTS: &str = r"function twice(line, args)
  return {{text = line.text}, {text = line.text, layer = 1}}
end

function lint(context)
  local seen = 0
  for offset = -2, 2 do
    local line = context.lines[context.index + offset]
    if line then seen = seen + #line.text end
  end
  return {{first = 1, last = 1, message = tostring(seen)}}
end";

fn document(lines: usize, postprocess: &str) -> Document {
    let mut document = Document::new();
    document.subs = SubsNamespace::new(
        (0..lines)
            .map(|index| {
                let mut line = SubtitleLine::with_text(&format!("{index:05} the quick brown fox"));
                postprocess.clone_into(&mut line.extras_mut().postprocess);
                line
            })
            .collect(),
    );
    set_scripts_source(&mut document, SCRIPTS);
    document
}

fn trusted(document: &Document) -> TrustStore {
    let mut trust = TrustStore::in_memory();
    let source = runnable_source(document, &mut IncludeCache::new());
    trust.trust(&source_digest(&source)).unwrap();
    trust
}

#[test]
fn every_line_calls_the_scripts_loaded_once() {
    let document = document(1000, "twice");
    let trust = trusted(&document);
    let mut runner = ScriptRunner::default();
    for _ in 0..2 {
        let mut host = runner.host(&trust, false);
        let options = DumpOptions {
            scripts: Some(&mut host),
            ..DumpOptions::default()
        };
        dump_ass(&document, &mut IncludeCache::new(), options).unwrap();
    }
    assert_eq!(runner.engine().loads(), 1);
    assert!(runner.take_events().is_empty());
}

fn lint_usage(lines: usize) -> common::Usage {
    let document = document(lines, "");
    let trust = trusted(&document);
    let mut runner = ScriptRunner::default();
    let input = |index| LintInput {
        index,
        language: "en",
        scene_changes_ms: &[],
        frame_times_ms: &[],
        soft_broken: None,
    };
    // the first call loads the scripts
    assert_eq!(
        runner
            .lint(&document, input(lines / 2), &trust, false)
            .len(),
        1
    );
    let (found, usage) =
        common::measure(|| runner.lint(&document, input(lines / 2 + 1), &trust, false));
    assert_eq!(found.len(), 1);
    usage
}

#[test]
fn a_lint_reads_lines_without_copying_the_document() {
    let small = lint_usage(10);
    let big = lint_usage(10_000);
    // measured 4264 B and 153 allocations for both; what stays is Lua's
    // garbage, collected later
    assert_eq!(big.peak, small.peak, "{small:?} {big:?}");
    assert!(big.peak <= 6 * 1024, "{big:?}");
    assert!(big.allocations <= 200, "{big:?}");
}

/// The editor's commands, the Lua ones included, over a 10k-line
/// document whose every hundredth line is by `Bob`, the rest by `Alice`.
fn commands() -> (Core, Registry, Plugins) {
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    let plugins = Plugins::load(None, None, &mut registry);
    assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
    let mut document = Document::new();
    document.subs = SubsNamespace::new(
        (0..10_000)
            .map(|index: usize| {
                let mut line = SubtitleLine::with_text(&format!("{index:05} the quick brown fox"));
                let actor = if index.is_multiple_of(100) {
                    "Bob"
                } else {
                    "Alice"
                };
                actor.clone_into(&mut line.actor);
                line
            })
            .collect(),
    );
    document.subs.set_current(Some(5000));
    let mut core = Core::default();
    core.open(document);
    (core, registry, plugins)
}

/// What any Lua command allocates, whatever it does: its arguments and a
/// handle on the context. Once Lua's garbage is collected it keeps none of
/// them. The context's methods are registered once, not per call, so this
/// does not grow with the `cx` methods; the bare commands measure 13 to 36.
const CALL_ALLOCATIONS: usize = 48; // measured 13-36

fn run(core: &mut Core, registry: &Registry, line: &str) {
    ex::execute(core, registry, line).unwrap();
}

/// [`run`], then Lua's garbage collected: what's retained is what the
/// command keeps, not what the collector hasn't reached yet.
fn run_collected(core: &mut Core, registry: &Registry, plugins: &Plugins, line: &str) {
    run(core, registry, line);
    // twice: a first collection runs the finalizers of what it found
    // unreachable, and only the next one frees what they held
    plugins.collect_garbage().unwrap();
    plugins.collect_garbage().unwrap();
}

#[test]
fn toggling_one_comment_costs_one_line() {
    let (mut core, registry, plugins) = commands();
    run(&mut core, &registry, "toggle_comment");
    let ((), usage) =
        common::measure(|| run_collected(&mut core, &registry, &plugins, "toggle_comment"));
    eprintln!("toggle_comment: {usage:?}");
    // the call, the line's copy and the undo step holding the old one
    assert!(usage.allocations <= CALL_ALLOCATIONS, "{usage:?}"); // measured 28
    assert_eq!(usage.retained, 0, "{usage:?}"); // measured 0
}

#[test]
fn renaming_an_actor_allocates_for_the_changed_lines_only() {
    let (mut core, registry, plugins) = commands();
    // warm: the first edit builds the undo mirror, a pointer a line; and
    // collected, so that its garbage is not freed inside the measurement
    run_collected(&mut core, &registry, &plugins, "toggle_comment");
    let ((), usage) =
        common::measure(|| run_collected(&mut core, &registry, &plugins, "actor_rename Bob Carol"));
    eprintln!("rename 100 of 10k lines: {usage:?}");
    // finding the lines walks the document without copying it; each
    // changed line is copied once (its old version stays in the undo
    // step) and read into Lua once
    assert!(
        usage.allocations <= 100 * 12 + CALL_ALLOCATIONS,
        "{usage:?}"
    ); // measured 1400
    assert!(usage.retained <= 100 * 320, "{usage:?}"); // measured 29745 B
    let ((), undo) = common::measure(|| run(&mut core, &registry, "undo"));
    eprintln!("undo of it: {undo:?}");
    // the step swaps the lines back by pointer, none is copied again
    assert!(undo.allocations <= 100 + 16, "{undo:?}"); // measured 105
    assert!(undo.retained <= 4096, "{undo:?}"); // measured 2016 B
    let subs = &core.documents.active().unwrap().document.subs;
    assert_eq!(subs.line(0).actor, "Bob");
}

#[test]
fn listing_actors_keeps_only_the_rows() {
    let (mut core, registry, plugins) = commands();
    run_collected(&mut core, &registry, &plugins, "actors");
    core.editor.modal.overlay = None;
    let ((), usage) = common::measure(|| run_collected(&mut core, &registry, &plugins, "actors"));
    eprintln!("actors over 10k lines: {usage:?}");
    let rows = &core.editor.modal.overlay.as_ref().unwrap().rows;
    assert_eq!(rows, &["Bob (100)", "Alice (9900)"]);
    // each line is read through a view, a handful of short-lived
    // allocations that the collector takes back: nothing stays but the
    // popup's title and rows
    assert!(usage.allocations <= 6 * 10_000, "{usage:?}"); // measured 50467
    assert!(usage.peak <= 1 << 20, "{usage:?}"); // measured 583723 B
    assert!(usage.retained <= 4096, "{usage:?}"); // measured 0 B
}

#[test]
fn the_waveform_commands_allocate_nothing_per_line() {
    let (mut core, registry, plugins) = commands();
    for line in [
        "zoom_waveform 1 --seconds",
        "scroll_waveform 0.5",
        "reset_waveform_zoom",
    ] {
        run(&mut core, &registry, line);
        let ((), usage) = common::measure(|| run_collected(&mut core, &registry, &plugins, line));
        // the call, and the settings store's note of each changed field
        assert!(usage.allocations <= CALL_ALLOCATIONS, "{line}: {usage:?}");
        assert_eq!(usage.retained, 0, "{line}: {usage:?}");
    }
}

#[test]
fn scrolling_the_grid_allocates_nothing_per_line() {
    let (mut core, registry, plugins) = commands();
    let line = "scroll_grid 3";
    run(&mut core, &registry, line);
    let ((), usage) = common::measure(|| run_collected(&mut core, &registry, &plugins, line));
    // the call alone
    assert!(usage.allocations <= 28, "{usage:?}"); // measured 23; was 0 in Rust
    assert_eq!(usage.retained, 0, "{usage:?}");
}

#[test]
fn shifting_a_selection_costs_the_lines_it_moved() {
    let (mut core, registry, plugins) = commands();
    let subs = &mut core.documents.active_mut().unwrap().document.subs;
    subs.selection = Some(Selection::range(100, 109));
    let line = "sub_shift_time 100 --ms --start";
    // warm, and collected: what the first run leaves for the collector
    // would otherwise be freed inside the measurement, and hide what the
    // command keeps
    run_collected(&mut core, &registry, &plugins, line);
    let ((), usage) = common::measure(|| run_collected(&mut core, &registry, &plugins, line));
    // the call and the undo step, then each line is read into Lua and
    // copied once
    assert!(usage.allocations <= 140, "{usage:?}"); // measured 130
    // the undo step holds the ten old lines
    assert!(usage.retained <= 3000, "{usage:?}"); // measured 2698
}

#[test]
fn going_to_a_line_number_allocates_only_the_call() {
    let (mut core, registry, plugins) = commands();
    // the call alone; each was 0 in Rust
    for (line, budget) in [
        ("goto_subtitle_number 4000", 29),            // measured 24
        ("select_subtitle_number 4001", 32),          // measured 27
        ("select_subtitle_number 4002 --toggle", 36), // measured 31
    ] {
        run(&mut core, &registry, line);
        let ((), usage) = common::measure(|| run_collected(&mut core, &registry, &plugins, line));
        assert!(usage.allocations <= budget, "{line}: {usage:?}");
        assert_eq!(usage.retained, 0, "{line}: {usage:?}");
    }
}

#[test]
fn the_playback_commands_allocate_nothing_per_line() {
    let (mut core, registry, plugins) = commands();
    for line in [
        "adjust_playback_speed 0.1",
        "adjust_volume -5",
        "toggle_mute",
        "reset_playback_speed",
    ] {
        run(&mut core, &registry, line);
        let ((), usage) = common::measure(|| run_collected(&mut core, &registry, &plugins, line));
        assert!(usage.allocations <= CALL_ALLOCATIONS, "{line}: {usage:?}");
        assert_eq!(usage.retained, 0, "{line}: {usage:?}");
    }
}

/// [`commands`] with every line lasting 2.5 s of each 3 s.
fn timed_commands() -> (Core, Registry, Plugins) {
    let (mut core, registry, plugins) = commands();
    let subs = &mut core.documents.active_mut().unwrap().document.subs;
    for index in 0..subs.count() {
        let line = subs.line_mut(index);
        line.start_time_ms = i64::try_from(index).unwrap() * 3000;
        line.end_time_ms = line.start_time_ms + 2500;
    }
    (core, registry, plugins)
}

#[test]
fn seeking_finds_its_line_without_copying_the_lines() {
    let (mut core, registry, plugins) = timed_commands();
    // the line at 6:40, and past the last one's end
    for line in ["seek 6:40", "seek 9:00:00"] {
        run_collected(&mut core, &registry, &plugins, line);
        let ((), usage) = common::measure(|| run_collected(&mut core, &registry, &plugins, line));
        assert!(usage.allocations <= 34, "{line}: {usage:?}"); // measured 30
        assert_eq!(usage.retained, 0, "{line}: {usage:?}");
    }
}

#[test]
fn adding_a_line_finds_its_place_without_copying_the_lines() {
    // (warm-up, measured, allocation budget, kept budget, peak budget):
    // the peak is the line index growing by one, 8 bytes a line, not the
    // lines being copied
    let cases = [
        (
            "split_sub --pts 1500ms",
            "split_sub --pts 4500ms",
            64,
            700,
            85_000,
        ), // 60, 652, 81714
        (
            "new_sub_at_pts 7000ms",
            "new_sub_at_pts 20000ms",
            58,
            400,
            2000,
        ), // 54, 368, 1435
    ];
    for (warm, line, budget, kept, peak) in cases {
        let (mut core, registry, plugins) = timed_commands();
        run_collected(&mut core, &registry, &plugins, warm);
        let ((), usage) = common::measure(|| run_collected(&mut core, &registry, &plugins, line));
        assert!(usage.allocations <= budget, "{line}: {usage:?}");
        assert!(usage.retained <= kept, "{line}: {usage:?}");
        assert!(usage.peak <= peak, "{line}: {usage:?}");
    }
}

/// Each of `commands` run twice in a document of 10k lines with 1000 scene
/// cuts, the second measured: allocations within its budget, nothing kept.
fn playhead_usage(commands: &[(&str, usize)]) {
    let commands: Vec<_> = commands
        .iter()
        .map(|&(line, budget)| (line, budget, 0))
        .collect();
    playhead_usage_keeping(&commands);
}

/// [`playhead_usage`], with a budget in bytes for what each keeps (an
/// undo step, for a command that edits).
fn playhead_usage_keeping(commands: &[(&str, usize, usize)]) {
    playhead_usage_at(None, commands);
}

/// [`playhead_usage_keeping`] with the playhead at `playhead` ms, for
/// the commands that do nothing (and say so) without one.
fn playhead_usage_at(playhead: Option<i64>, commands: &[(&str, usize, usize)]) {
    let mut machine = Machine::new(10_000);
    let plugins = Plugins::load(None, None, &mut machine.registry);
    assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
    let subs = &mut machine.core.documents.active_mut().unwrap().document.subs;
    subs.set_current(Some(5000));
    let cuts: Vec<i64> = (0..1000).map(|i| i * 1000).collect();
    machine.core.editor.services.media.set_scene_cuts(&cuts);
    if let Some(playhead) = playhead {
        assert!(machine.core.editor.services.media.seek(playhead, true));
    }
    for &(line, budget, kept) in commands {
        run_collected(&mut machine.core, &machine.registry, &plugins, line);
        let ((), usage) = common::measure(|| {
            run_collected(&mut machine.core, &machine.registry, &plugins, line);
        });
        assert!(usage.allocations <= budget, "{line}: {usage:?}");
        assert!(usage.retained <= kept, "{line}: {usage:?}");
    }
}

#[test]
fn the_play_commands_allocate_only_the_call() {
    // each was 0 in Rust
    playhead_usage(&[
        ("toggle_pause", 12),                        // measured 9
        ("play_current_subtitle", 20),               // measured 16
        ("play_region_around --start --before", 44), // measured 40
    ]);
}

#[test]
fn setting_a_time_from_the_playhead_allocates_only_the_call() {
    // was 0 in Rust
    playhead_usage_at(Some(4000), &[("sub_set_time --end", 50, 380)]); // measured 40, keeps 380
}

#[test]
fn the_seeks_allocate_only_the_call() {
    // each was 0 in Rust
    playhead_usage(&[
        ("sub_seek_to_boundary --end", 34),  // measured 30
        ("sub_seek_to_other_boundary", 20),  // measured 16
        ("seek_relative 3 --seconds", 42),   // measured 38
        ("seek_relative -2 --frames", 41),   // measured 37
        ("seek_to_scene_change --prev", 30), // measured 26
    ]);
}

/// What shifting the first `count` lines allocates and keeps.
fn shift(count: usize) -> common::Usage {
    let (mut core, registry, plugins) = commands();
    run(&mut core, &registry, "1,2shift +1ms");
    let line = format!("1,{count}shift +300ms");
    let ((), usage) = common::measure(|| run_collected(&mut core, &registry, &plugins, &line));
    let subs = &core.documents.active().unwrap().document.subs;
    assert_eq!(subs.line(0).start_time_ms, 301);
    assert_eq!(subs.line(count).start_time_ms, 0);
    usage
}

#[test]
fn a_shift_costs_the_lines_it_moves() {
    let ten = shift(10);
    let hundred = shift(100);
    // each moved line is read into Lua and copied once, with its text;
    // the undo step keeps the old copies
    let per_line = (hundred.allocations - ten.allocations) / 90;
    assert!(per_line <= 24, "{ten:?} {hundred:?}"); // measured 21
    assert!(ten.allocations <= CALL_ALLOCATIONS + 10 * 24, "{ten:?}"); // measured 502
    let retained_per_line = (hundred.retained - ten.retained) / 90;
    assert!(retained_per_line <= 384, "{ten:?} {hundred:?}"); // measured 341 B
    assert!(ten.retained <= 10 * 384, "{ten:?}"); // measured 0
}

#[test]
fn sorting_a_selection_costs_the_lines_it_sorted() {
    let (mut core, registry, plugins) = commands();
    let subs = &mut core.documents.active_mut().unwrap().document.subs;
    subs.selection = Some(Selection::range(100, 109));
    run(&mut core, &registry, "sort_subs start");
    let line = "sort_subs start --reverse";
    let ((), usage) = common::measure(|| run_collected(&mut core, &registry, &plugins, line));
    eprintln!("sort 10: {usage:?}");
    // each line is read into Lua for its key; the lines move, not copied,
    // and the undo step keeps ten pointers
    assert!(
        usage.allocations <= CALL_ALLOCATIONS + 10 * 1000,
        "{usage:?}"
    );
    assert!(usage.retained <= 100_000, "{usage:?}");
}

#[test]
fn placing_and_aligning_a_line_allocate_only_the_call() {
    // each was 0 in Rust
    playhead_usage(&[
        ("sub_place_at_frame", 14),             // measured 10
        ("align", 33),                          // measured 29
        ("snap_sub_boundary --end --next", 48), // measured 44
    ]);
}

#[test]
fn resizing_a_line_allocates_only_the_call() {
    let (mut core, registry, plugins) = timed_commands();
    // the second resize swaps the crossed ends, so it edits too
    let line = "resize_sub --start 7000ms";
    run_collected(&mut core, &registry, &plugins, line);
    let ((), usage) = common::measure(|| run_collected(&mut core, &registry, &plugins, line));
    assert!(usage.allocations <= 58, "{usage:?}"); // measured 52
    assert_eq!(usage.retained, 0, "{usage:?}");
}

#[test]
fn snapping_to_a_mark_keeps_only_its_undo_step() {
    // each was 0 in Rust, whose undo step the same lines made
    playhead_usage_keeping(&[("snap_to_scene_change --end --next", 54, 420)]); // measured 50, 380
}

/// A source whose every video has a cut at 1.5 s, the first frame after
/// 1.542 s here.
#[derive(Debug)]
struct OneCut;

impl CutSource for OneCut {
    fn cuts(
        &mut self,
        video: &Path,
        _: i64,
        _: i64,
        out: &mut Vec<i64>,
    ) -> Result<f64, IncludeError> {
        out.clear();
        out.push(if video.ends_with("ours.mkv") {
            1542
        } else {
            1500
        });
        Ok(1000.0 / 24.0)
    }
}

#[test]
fn snapping_an_include_costs_the_include_not_the_document() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("op.bsub"),
        "[Script Info]\nVideo File: theirs.mkv\nLanguages: en\n\n[Events]\n\n\
         0:00:00.500 0:00:01.500 Default\n  en: before\n\n\
         0:00:01.500 0:00:02.500 Default\n  en: after\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("ep.bsub"),
        "[Script Info]\nVideo File: ours.mkv\nLanguages: en\n\n[Events]\n\n\
         0:00:00.000 0:00:03.000 Default | [op]\n  include: op.bsub\n",
    )
    .unwrap();
    let (mut core, registry, plugins) = commands();
    // the include line, then the commands' 10k lines
    let mut document = load_subtitles(&dir.path().join("ep.bsub")).unwrap();
    let mut lines: Vec<SubtitleLine> = document.subs.iter().cloned().collect();
    lines.extend(
        core.documents
            .active()
            .unwrap()
            .document
            .subs
            .iter()
            .cloned(),
    );
    document.subs.set_lines(lines);
    document.subs.set_current(Some(0));
    core.documents.active_mut().unwrap().document = document;
    core.editor.services.cuts = Some(Box::new(OneCut));
    run_collected(&mut core, &registry, &plugins, "snap");
    let ((), usage) = common::measure(|| run_collected(&mut core, &registry, &plugins, "snap"));
    assert!(usage.allocations <= 72, "{usage:?}"); // measured 67
    assert!(usage.peak <= 5500, "{usage:?}"); // measured 4791
    assert_eq!(usage.retained, 0, "{usage:?}");
}

const SONG: &str = r"{\k20}ど{\b1\k15}こ{\kf18}か{\K22}ら";

/// What each of `commands` (an ex line, its allocation budget, what it
/// may keep) costs on a song line among 10k, the playhead at its middle;
/// a command that changes lines is run, undone, and run again.
fn karaoke_usage(commands: &[(&str, usize, usize)]) {
    let mut machine = Machine::new(10_000);
    let plugins = Plugins::load(None, None, &mut machine.registry);
    assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
    let subs = &mut machine.core.documents.active_mut().unwrap().document.subs;
    let line = subs.line_mut(5000);
    SONG.clone_into(&mut line.text);
    line.start_time_ms = 10000;
    line.end_time_ms = 10750;
    subs.set_current(Some(5000));
    for &(line, budget, kept) in commands {
        let (core, registry) = (&mut machine.core, &machine.registry);
        run_collected(core, registry, &plugins, line);
        run_collected(core, registry, &plugins, "undo");
        let ((), usage) = common::measure(|| run_collected(core, registry, &plugins, line));
        assert!(usage.allocations <= budget, "{line}: {usage:?}");
        assert!(usage.retained <= kept, "{line}: {usage:?}");
    }
}

#[test]
fn splitting_a_line_on_its_karaoke_costs_its_pieces() {
    // no Rust test before; the peak, 83 KB, is the splice of the 10k lines
    karaoke_usage(&[("sub_split_karaoke", 96, 32)]); // measured 91, 24
}

#[test]
fn picking_a_karaoke_boundary_allocates_a_small_constant() {
    // Picking changes no line: once warm it costs the line's syllables
    // (a table each) and the seek, whatever the document's size, and
    // keeps nothing. It is measured on the last boundary, where the
    // pick stays: the fake player's own queues grow by a seek that moves
    // the playhead, which no command's cost is.
    let mut machine = Machine::new(10_000);
    let plugins = Plugins::load(None, None, &mut machine.registry);
    assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
    let subs = &mut machine.core.documents.active_mut().unwrap().document.subs;
    let line = subs.line_mut(5000);
    SONG.clone_into(&mut line.text);
    line.start_time_ms = 10000;
    line.end_time_ms = 10750;
    subs.set_current(Some(5000));
    let (core, registry) = (&mut machine.core, &machine.registry);
    for _ in 0..12 {
        run_collected(core, registry, &plugins, "karaoke_next_boundary");
    }
    let ((), usage) =
        common::measure(|| run_collected(core, registry, &plugins, "karaoke_next_boundary"));
    assert!(usage.allocations <= 43, "{usage:?}"); // measured 39
    assert!(usage.peak <= 1400, "{usage:?}"); // measured 1297 B
    assert_eq!(usage.retained, 0, "{usage:?}");
}

#[test]
fn cycling_an_actor_costs_a_constant() {
    let (mut core, registry, plugins) = commands();
    // the first press reads every line for the actors' counts; the next
    // one walks the list it left
    run_collected(&mut core, &registry, &plugins, "cycle_actor");
    let ((), usage) =
        common::measure(|| run_collected(&mut core, &registry, &plugins, "cycle_actor"));
    // the call, the line's copy, its undo step, the flash and the memo's
    // targets and values (9 allocations, 409 B in Rust)
    assert!(usage.allocations <= 50, "{usage:?}"); // measured 45
    assert!(usage.retained <= 384, "{usage:?}"); // measured 338 B
}

#[test]
fn set_from_the_command_line_allocates_a_small_constant() {
    let (mut core, registry, plugins) = commands();
    for _ in 0..12 {
        run_collected(&mut core, &registry, &plugins, "set scrolloff 3");
    }
    let ((), usage) =
        common::measure(|| run_collected(&mut core, &registry, &plugins, "set scrolloff 3"));
    assert_eq!(core.editor.settings.scrolloff, 3);
    // the call, the words, the setting's description and the flash
    assert!(usage.allocations <= 52, "{usage:?}"); // measured 49
    assert!(usage.peak <= 1300, "{usage:?}"); // measured 1246 B (with the doc)
    assert_eq!(usage.retained, 0, "{usage:?}"); // measured 0
}

/// Timing mode over the bundled bindings, so the keys run
/// the Lua `relative`, `sub_delete` and `sub_yank`.
fn keys() -> (Core, Registry, Plugins) {
    let (mut core, registry, plugins) = commands();
    let mut keymap = Keymap::new();
    let warnings = load_keymap_overlay(&mut keymap, BUNDLED_BINDINGS, "bindings.txt", &registry);
    assert!(warnings.is_empty(), "{warnings:?}");
    core.editor.keymap = Arc::new(keymap);
    core.editor.modal.field_edit = None;
    core.editor.modal.mode = VimMode::Timing;
    (core, registry, plugins)
}

/// Types `presses` (each a list of keys), then collects Lua's garbage.
fn type_keys(core: &mut Core, registry: &Registry, plugins: &Plugins, presses: &[&str]) {
    for press in presses {
        for key in press.split(' ') {
            dispatch_key(core, registry, key).unwrap();
        }
    }
    plugins.collect_garbage().unwrap();
    plugins.collect_garbage().unwrap();
}

fn key_usage(presses: &[&str]) -> common::Usage {
    let (mut core, registry, plugins) = keys();
    type_keys(&mut core, &registry, &plugins, presses);
    let ((), usage) = common::measure(|| type_keys(&mut core, &registry, &plugins, presses));
    eprintln!("{presses:?}: {usage:?}");
    usage
}

#[test]
fn j_and_k_allocate_only_the_call_and_keep_nothing() {
    for key in ["j", "k"] {
        let usage = key_usage(&[key]);
        // the motion's call, its count and cx functions: Rust's was 0
        assert!(usage.allocations <= 64, "{key}: {usage:?}"); // measured 49
        assert_eq!(usage.retained, 0, "{key}: {usage:?}");
    }
}

#[test]
fn a_count_of_5000_j_costs_what_one_j_does() {
    let usage = key_usage(&["5 0 0 0 j"]);
    assert!(usage.allocations <= 64, "{usage:?}"); // measured 49
    assert_eq!(usage.retained, 0, "{usage:?}");
}

#[test]
fn yy_allocates_only_the_call_and_keeps_nothing() {
    let usage = key_usage(&["y y"]);
    assert!(usage.allocations <= 32, "{usage:?}"); // measured 20
    assert_eq!(usage.retained, 0, "{usage:?}");
}

#[test]
fn dd_keeps_only_the_deleted_line_in_its_undo_step() {
    let usage = key_usage(&["d d"]);
    assert!(usage.allocations <= 32, "{usage:?}"); // measured 20
    // the deleted line, which the undo step holds: not Lua's
    assert!(usage.retained <= 256, "{usage:?}"); // measured 192
    // undone, only the delete history (`"1` to `"9`) keeps lines: the
    // warm-up's moved to `"2`, and this one's (measured 48); the Lua side
    // leaks nothing
    let undone = key_usage(&["d d", "u"]);
    assert!(undone.retained <= 64, "{undone:?}");
}

/// What one run of `presses` costs on a fresh document after `warm_up`
/// ran, for the ones (`dG`) a second run would find nothing left to act on.
fn once_usage(warm_up: &str, presses: &[&str]) -> common::Usage {
    let (mut core, registry, plugins) = keys();
    type_keys(&mut core, &registry, &plugins, &[warm_up]);
    let ((), usage) = common::measure(|| type_keys(&mut core, &registry, &plugins, presses));
    eprintln!("{presses:?}: {usage:?}");
    usage
}

/// The lines a long operator acts on are two numbers, not a list: it costs
/// what the short one does, however many lines it covers.
#[test]
fn a_long_yank_costs_what_a_short_one_does() {
    // (keys, the short one it is measured against, after the same warm-up)
    let cases = [
        ("y 5 0 0 0 j", "y j"),
        ("y G", "y j"),
        ("\" a y y", "y y"),
        ("\" a y 5 0 0 0 j", "y j"),
    ];
    for (keys, short) in cases {
        let base = once_usage(short, &[short]);
        let usage = once_usage(short, &[keys]);
        // one more for a named register, whose list of lines is shared
        // (with `"1` after a delete) and so is made anew
        assert!(
            usage.allocations <= base.allocations + 13,
            "{keys}: {usage:?} vs {base:?}"
        );
        // the register's vector of shared lines: 8 bytes a line, no text
        assert!(usage.retained <= 8 * 5001 + 256, "{keys}: {usage:?}");
    }
}

#[test]
fn a_long_delete_costs_what_a_short_one_does_and_keeps_only_its_undo_step() {
    let cases = [
        ("d 5 0 0 0 j", "d j"),
        ("d G", "d j"),
        ("\" a d d", "d d"),
        ("\" a d G", "d j"),
    ];
    for (keys, short) in cases {
        let base = once_usage(short, &[short]);
        let usage = once_usage(short, &[keys]);
        assert!(
            usage.allocations <= base.allocations + 12,
            "{keys}: {usage:?} vs {base:?}"
        );
        // the undo step holds the lines it removed, as `Arc`s: 8 bytes each;
        // with a register they are shared with it, not copied again
        assert!(
            usage.retained <= 8 * 5001 + 8 * 5001 + 512,
            "{keys}: {usage:?}"
        );
    }
}

#[test]
fn a_merge_keeps_only_the_merged_line_and_its_undo_step() {
    let usage = key_usage(&["_ 2 j"]);
    // the operator's call and the three lines read into Lua; Rust's was 14
    assert!(usage.allocations <= 140, "{usage:?}"); // measured 109
    // the merged line and the undo step keeping the three it replaced
    assert!(usage.retained <= 640, "{usage:?}"); // measured 508 B
    // at its peak, one pointer per line of the 10k while the undo step diffs
    assert!(usage.peak <= 10_000 * 8 + 4_000, "{usage:?}"); // measured 82_725 B
}
