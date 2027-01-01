//! The built-in commands written in Lua, the repo's `commands/*.lua`,
//! run as the editor runs them: loaded with no plugins of the user's.

use std::sync::Arc;

use moosub_core::cmd::invoke::{Boundary, Invoke};
use moosub_core::cmd::{self, Argv, Registry, builtin, ex};
use moosub_core::document::{AssStyle, Document, LineKind, Selection, SubsNamespace, SubtitleLine};
use moosub_core::editor::PaneResize;
use moosub_core::input::dispatch_key;
use moosub_core::keymap::{BUNDLED_BINDINGS, Keymap, check_target, load_keymap_overlay};
use moosub_core::marks::MarkPos;
use moosub_core::registers::{RegisterName, WriteKind};
use moosub_core::session::Core;
use moosub_core::state::VimMode;
use moosub_lua::Plugins;

/// The editor's commands, the Lua ones included, and a document of
/// `texts`; the `Plugins` must outlive the commands' runs.
fn setup(texts: &[&str]) -> (Core, Registry, Plugins) {
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    let plugins = Plugins::load(None, None, &mut registry);
    assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
    let mut document = Document::new();
    document.subs = SubsNamespace::new(texts.iter().map(|t| SubtitleLine::with_text(t)).collect());
    let mut core = Core::default();
    core.open(document);
    (core, registry, plugins)
}

fn document(core: &mut Core) -> &mut Document {
    &mut core.documents.active_mut().unwrap().document
}

fn texts(core: &Core) -> Vec<String> {
    let subs = &core.documents.active().unwrap().document.subs;
    subs.iter().map(|line| line.text.clone()).collect()
}

/// Runs `line` as `:line`; an error is flashed, as the editor shows it.
/// The message of the error the ex line fails with.
fn failure(core: &mut Core, registry: &Registry, line: &str) -> String {
    ex::execute(core, registry, line).unwrap_err().to_string()
}

fn run(core: &mut Core, registry: &Registry, line: &str) {
    if let Err(error) = ex::execute(core, registry, line) {
        core.editor.flash(error.to_string());
    }
}

/// Runs `name` with `words` and a count, as a key with a count does.
fn with_count(core: &mut Core, registry: &Registry, name: &str, count: u32, words: &[&str]) {
    let id = registry.resolve(name).unwrap();
    cmd::run(core, registry, id, Some(count), Argv::Strs(words)).unwrap();
}

/// The bindings the editor ships, the Lua commands' included: each step
/// names a command that takes its arguments.
#[test]
fn every_bundled_binding_runs_a_command() {
    let (_core, registry, _plugins) = setup(&[]);
    let mut dead = Vec::new();
    for line in BUNDLED_BINDINGS.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let [_, _, rest @ ..] = words.as_slice() else {
            continue;
        };
        for step in rest.split(|word| *word == "|") {
            let [target, args @ ..] = step else {
                continue;
            };
            let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
            if let Err(error) = check_target(&registry, target, &args) {
                dead.push(format!("{line}: {error}"));
            }
        }
    }
    assert_eq!(dead, Vec::<String>::new());
}

#[test]
fn registers_lists_the_ones_that_hold_something() {
    let (mut core, registry, _plugins) = setup(&["one", "two", "three"]);
    run(&mut core, &registry, "registers");
    assert_eq!(core.editor.flash.as_deref(), Some("no registers set"));
    let editor = &mut core.editor;
    let lines: Vec<_> = core
        .documents
        .active()
        .unwrap()
        .document
        .subs
        .lines()
        .to_vec();
    editor
        .registers
        .set_lines(RegisterName::Yank, WriteKind::Yank, &lines);
    editor
        .registers
        .set_text(RegisterName::Named(1), WriteKind::Yank, "word", false);
    for alias in ["registers", "reg", "display"] {
        core.editor.modal.overlay = None;
        run(&mut core, &registry, alias);
        let overlay = core.editor.modal.overlay.as_ref().unwrap();
        assert_eq!(overlay.title, "Registers", "{alias}");
        assert_eq!(
            overlay.rows,
            ["\"\"   word", "\"0   ^J one  (3 subs)", "\"b   word"],
            "{alias}"
        );
    }
}

#[test]
fn registers_lists_the_numbered_and_small_deletes_too() {
    let (mut core, registry, _plugins) = setup(&["one", "two"]);
    let lines: Vec<_> = core
        .documents
        .active()
        .unwrap()
        .document
        .subs
        .lines()
        .to_vec();
    let registers = &mut core.editor.registers;
    registers.set_lines(RegisterName::Unnamed, WriteKind::Delete, &lines[..1]);
    registers.set_lines(RegisterName::Unnamed, WriteKind::Delete, &lines[1..]);
    registers.set_text(RegisterName::Unnamed, WriteKind::Delete, "w", false);
    run(&mut core, &registry, "registers");
    let overlay = core.editor.modal.overlay.as_ref().unwrap();
    assert_eq!(
        overlay.rows,
        ["\"\"   w", "\"1   ^J two", "\"2   ^J one", "\"-   w"]
    );
}

#[test]
fn actors_are_listed_in_speaking_order_with_counts() {
    let (mut core, registry, _plugins) = setup(&["a", "b", "c", "d", "e"]);
    let actors = ["Mako", "Guy", "Mako", "", "Mako's Dad"];
    for (index, actor) in actors.into_iter().enumerate() {
        actor.clone_into(&mut document(&mut core).subs.line_mut(index).actor);
    }
    run(&mut core, &registry, "actors");
    assert_eq!(core.editor.modal.mode, VimMode::Overlay);
    let overlay = core.editor.modal.overlay.as_ref().unwrap();
    assert_eq!(overlay.title, "Actors");
    assert_eq!(overlay.rows, ["Mako (2)", "Guy (1)", "Mako's Dad (1)"]);
}

#[test]
fn fit_video_asks_the_frontend() {
    let (mut core, registry, _plugins) = setup(&["a"]);
    run(&mut core, &registry, "fit_video");
    assert!(core.editor.fit_video_requested);
}

#[test]
fn resize_pane_adds_up_the_steps_for_the_frontend() {
    let (mut core, registry, _plugins) = setup(&["a"]);
    run(&mut core, &registry, "resize_pane media 2");
    run(&mut core, &registry, "resize_pane media -1");
    run(&mut core, &registry, "resize_pane video -3");
    assert_eq!(
        core.editor.pane_resize_requested,
        PaneResize {
            media: 1,
            video: -3
        }
    );
}

#[test]
fn toggle_fullscreen_asks_the_frontend() {
    let (mut core, registry, _plugins) = setup(&["a"]);
    run(&mut core, &registry, "toggle_fullscreen");
    assert!(core.editor.fullscreen_toggle_requested);
}

mod fade {
    use super::*;

    /// The colours of style `Red`, as the fade writes them.
    const OWN: &str = r"\1c&H0000FF&\3c&HFFFFFF&\4c&H000000&";

    /// Lines `line 0`.. running 0-5000, 10000-15000..., in `style`; the
    /// document has style `Red`: red text, white outline, black shadow.
    fn machine(style: &str) -> (Core, Registry, Plugins) {
        let (mut core, registry, plugins) = setup(&["line 0", "line 1", "line 2"]);
        let document = document(&mut core);
        document.styles.push(AssStyle {
            name: "Red".to_owned(),
            primary_colour: "&H000000FF".to_owned(),
            outline_colour: "&H00FFFFFF".to_owned(),
            back_colour: "&H00000000".to_owned(),
            ..AssStyle::default()
        });
        let style: Arc<str> = style.into();
        for (index, start) in (0..3).zip((0..).step_by(10_000)) {
            let line = document.subs.line_mut(index);
            line.style = Arc::clone(&style);
            line.start_time_ms = start;
            line.end_time_ms = start + 5000;
        }
        (core, registry, plugins)
    }

    #[test]
    fn writes_animation_from_the_lines_style() {
        let flat = r"\1c&H101010&\3c&H101010&\4c&H101010&";
        let cases = [
            ("fade in 300", format!(r"{{{flat}\t(0,300,{OWN})}}line 0")),
            ("fade out 300", format!(r"{{\t(4700,5000,{flat})}}line 0")),
            (
                "fade in 300 --color white",
                format!(r"{{\1c&HFFFFFF&\3c&HFFFFFF&\4c&HFFFFFF&\t(0,300,{OWN})}}line 0"),
            ),
            (
                "fade out 9000 -c #ff8000",
                r"{\t(0,5000,\1c&H0080FF&\3c&H0080FF&\4c&H0080FF&)}line 0".to_owned(),
            ),
            (
                "fade both 100 --color=black",
                format!(r"{{{flat}\t(0,100,{OWN})}}{{\t(4900,5000,{flat})}}line 0"),
            ),
        ];
        for (command, expected) in cases {
            let (mut core, registry, _plugins) = machine("Red");
            run(&mut core, &registry, command);
            assert_eq!(
                texts(&core)[..2],
                [expected, "line 1".to_owned()],
                "{command}"
            );
        }
    }

    #[test]
    fn a_missing_style_falls_back_to_white_on_black() {
        let (mut core, registry, _plugins) = machine("Nope");
        run(&mut core, &registry, "fade in 200");
        assert!(
            texts(&core)[0].ends_with(r"\t(0,200,\1c&HFFFFFF&\3c&H000000&\4c&H000000&)}line 0")
        );
    }

    #[test]
    fn a_range_fades_every_line_in_it_in_one_undo_step() {
        let (mut core, registry, _plugins) = machine("Red");
        run(&mut core, &registry, "%fade in 300");
        assert!(texts(&core).iter().all(|text| text.starts_with('{')));
        assert_eq!(core.editor.flash.as_deref(), Some("faded 3 lines"));
        run(&mut core, &registry, "undo");
        assert_eq!(texts(&core), ["line 0", "line 1", "line 2"]);
    }

    #[test]
    fn bad_arguments_change_nothing_and_say_why() {
        let cases = [
            ("fade in 0", "fade duration must be positive"),
            (
                "fade in 100 -c nope",
                "fade: argument -c/--color: unknown color 'nope' (usage: fade [-c COLOR] {in,out,both} duration)",
            ),
            (
                "fade up 5",
                "fade: argument mode: invalid choice: 'up' (choose from in, out, both) (usage: fade [-c COLOR] {in,out,both} duration)",
            ),
            (
                "fade in 1.5",
                "fade: argument duration: invalid int value: '1.5' (usage: fade [-c COLOR] {in,out,both} duration)",
            ),
            (
                "fade in",
                "fade: the following arguments are required: duration (usage: fade [-c COLOR] {in,out,both} duration)",
            ),
            (
                "fade in 5 -c",
                "fade: argument -c/--color: expected one argument (usage: fade [-c COLOR] {in,out,both} duration)",
            ),
        ];
        for (command, message) in cases {
            let (mut core, registry, _plugins) = machine("Red");
            run(&mut core, &registry, command);
            assert_eq!(texts(&core)[0], "line 0", "{command}");
            assert_eq!(core.editor.flash.as_deref(), Some(message), "{command}");
        }
    }
}

/// Whether each line is a comment.
fn comments(core: &Core) -> Vec<bool> {
    let subs = &core.documents.active().unwrap().document.subs;
    subs.iter()
        .map(|line| line.kind == LineKind::Comment)
        .collect()
}

#[test]
fn toggle_comment_flips_the_current_line_or_the_selected_ones() {
    let (mut core, registry, _plugins) = setup(&["a", "b", "c"]);
    document(&mut core).subs.set_current(Some(0));
    run(&mut core, &registry, "toggle_comment");
    assert_eq!(comments(&core), [true, false, false]);
    run(&mut core, &registry, "toggle_comment");
    assert_eq!(comments(&core), [false, false, false]);

    let subs = &mut document(&mut core).subs;
    subs.selection = Some(Selection::with_indices(0, 2, [0, 2]));
    subs.line_mut(2).kind = LineKind::Comment;
    run(&mut core, &registry, "toggle_comment");
    assert_eq!(comments(&core), [true, false, false]);
    run(&mut core, &registry, "toggle_comment now");
    assert_eq!(
        core.editor.flash.as_deref(),
        Some("toggle_comment: unrecognized arguments: now (usage: toggle_comment)")
    );
}

#[test]
fn merge_next_merges_the_next_line_keeping_timing_mode() {
    let (mut core, registry, _plugins) = setup(&["0", "1", "2"]);
    {
        let subs = &mut document(&mut core).subs;
        for index in 0..3 {
            let line = subs.line_mut(index);
            line.start_time_ms = i64::try_from(index).unwrap() * 1000;
            line.end_time_ms = line.start_time_ms + 1000;
        }
    }
    core.editor.set_mode(VimMode::Timing);
    run(&mut core, &registry, "merge_next");
    assert_eq!(texts(&core), ["0\n1", "2"]);
    assert_eq!(core.editor.modal.mode, VimMode::Timing);
    document(&mut core).subs.selection = Some(Selection::range(0, 1));
    run(&mut core, &registry, "merge_next");
    assert_eq!(texts(&core), ["0\n1\n2"]);
    run(&mut core, &registry, "merge_next");
    assert_eq!(core.editor.flash.as_deref(), Some("No next subtitle"));
}

#[test]
fn the_waveform_zooms_scrolls_and_resets() {
    let (mut core, registry, _plugins) = setup(&["a"]);
    let span = core.editor.settings.waveform_span_ms;
    with_count(
        &mut core,
        &registry,
        "zoom_waveform",
        2,
        &["1", "--seconds"],
    );
    run(&mut core, &registry, "zoom_waveform -50 --centiseconds");
    assert_eq!(core.editor.settings.waveform_span_ms, span + 1500);
    run(&mut core, &registry, "scroll_waveform 0.5");
    assert_eq!(
        core.editor.settings.waveform_scroll_offset_ms,
        span / 2 + 750
    );
    run(&mut core, &registry, "reset_waveform_zoom");
    assert_eq!(core.editor.settings.waveform_span_ms, span);
    assert_eq!(core.editor.settings.waveform_scroll_offset_ms, 0);
    // the span has a floor
    run(&mut core, &registry, "zoom_waveform -1000 --seconds");
    assert_eq!(core.editor.settings.waveform_span_ms, 100);
}

#[test]
fn the_window_zooms_by_tenths_within_bounds_and_resets() {
    let (mut core, registry, _plugins) = setup(&["a"]);
    with_count(&mut core, &registry, "zoom_ui", 3, &["1"]);
    run(&mut core, &registry, "zoom_ui -1");
    assert!((core.editor.settings.ui.scale - 1.2).abs() < 1e-9);
    assert_eq!(core.editor.flash.as_deref(), Some("Zoom: 120%"));
    run(&mut core, &registry, "zoom_ui 100");
    assert!((core.editor.settings.ui.scale - 4.0).abs() < 1e-9);
    run(&mut core, &registry, "zoom_ui -100");
    assert!((core.editor.settings.ui.scale - 0.5).abs() < 1e-9);
    run(&mut core, &registry, "reset_ui_zoom");
    assert!((core.editor.settings.ui.scale - 1.0).abs() < 1e-9);
}

/// What the waveform pane's gestures invoke.
#[test]
fn the_waveform_pane_invokes_the_lua_commands() {
    let (mut core, registry, _plugins) = setup(&["a"]);
    let span = core.editor.settings.waveform_span_ms;
    Invoke::ZoomWaveform { step: -25 }
        .run(&mut core, &registry)
        .unwrap();
    assert_eq!(core.editor.settings.waveform_span_ms, span - 250);
    Invoke::ScrollWaveform { fraction: -0.1 }
        .run(&mut core, &registry)
        .unwrap();
    assert_eq!(core.editor.settings.waveform_scroll_offset_ms, -1175);
}

#[test]
fn scroll_grid_moves_the_view_but_not_the_cursor() {
    let (mut core, registry, _plugins) = setup(&["a"; 10]);
    core.editor.viewport.height = 3;
    document(&mut core).subs.selection = Some(Selection::range(0, 0));
    run(&mut core, &registry, "scroll_grid 2");
    assert_eq!(core.editor.viewport.top, 2);
    assert_eq!(document(&mut core).subs.current_sub(), Some(0));
    assert!(document(&mut core).subs.selection.is_some());
}

#[test]
fn scroll_grid_clamps_to_the_document() {
    let (mut core, registry, _plugins) = setup(&["a"; 10]);
    core.editor.viewport.height = 3;
    run(&mut core, &registry, "scroll_grid -5");
    assert_eq!(core.editor.viewport.top, 0);
    run(&mut core, &registry, "scroll_grid 100");
    assert_eq!(core.editor.viewport.top, 7);
    run(&mut core, &registry, "scroll_grid 9223372036854775807");
    assert_eq!(core.editor.viewport.top, 7);
    run(&mut core, &registry, "scroll_grid -9223372036854775807");
    assert_eq!(core.editor.viewport.top, 0);
}

#[test]
fn scroll_grid_in_a_short_document_stays_at_the_top() {
    let (mut core, registry, _plugins) = setup(&["a"; 2]);
    core.editor.viewport.height = 5;
    run(&mut core, &registry, "scroll_grid 3");
    assert_eq!(core.editor.viewport.top, 0);
}

/// What the grid's wheel invokes.
#[test]
fn the_grid_invokes_the_lua_scroll() {
    let (mut core, registry, _plugins) = setup(&["a"; 10]);
    core.editor.viewport.height = 3;
    Invoke::ScrollGrid { lines: 4 }
        .run(&mut core, &registry)
        .unwrap();
    assert_eq!(core.editor.viewport.top, 4);
}

mod subtitle_number {
    use moosub_core::field_edit::{CursorAt, FieldEdit, FieldName};
    use moosub_core::state::VimMode;

    use super::*;

    fn subs(core: &mut Core) -> &mut SubsNamespace {
        &mut document(core).subs
    }

    fn selected(core: &mut Core) -> Option<Vec<usize>> {
        let selection = subs(core).selection.as_ref()?;
        Some(selection.ordered_indices().to_vec())
    }

    #[test]
    fn select_subtitle_number_goes_there_and_drops_the_selection() {
        let (mut core, registry, _plugins) = setup(&["a"; 4]);
        run(&mut core, &registry, "select_subtitle_number 1 --toggle");
        run(&mut core, &registry, "select_subtitle_number 3 --toggle");
        assert_eq!(selected(&mut core), Some(vec![0, 2]));
        run(&mut core, &registry, "select_subtitle_number 2");
        assert_eq!(subs(&mut core).current_sub(), Some(1));
        assert_eq!(selected(&mut core), None);
    }

    #[test]
    fn select_subtitle_number_takes_a_text_normal_edit_along() {
        let (mut core, registry, _plugins) = setup(&["0", "1", "2"]);
        let mut edit = FieldEdit::start(subs(&mut core), FieldName::Text, false, CursorAt::End);
        edit.as_mut().unwrap().insert_text("typed");
        core.editor.modal.field_edit = edit;
        core.editor.modal.mode = VimMode::TextNormal;
        run(&mut core, &registry, "select_subtitle_number 3");
        assert_eq!(subs(&mut core).line(0).text, "0typed");
        let edit = core.editor.modal.field_edit.as_ref().unwrap();
        assert_eq!((edit.subtitle_index, edit.buffer()), (2, "2"));
        assert_eq!(core.editor.modal.mode, VimMode::TextNormal);
    }

    #[test]
    fn select_subtitle_number_leaves_other_modes_edits_alone() {
        let (mut core, registry, _plugins) = setup(&["0", "1", "2"]);
        let edit = FieldEdit::start(subs(&mut core), FieldName::Text, false, CursorAt::End);
        core.editor.modal.field_edit = edit;
        core.editor.modal.mode = VimMode::TextInsert;
        run(&mut core, &registry, "select_subtitle_number 3");
        assert_eq!(subs(&mut core).current_sub(), Some(2));
        let edit = core.editor.modal.field_edit.as_ref().unwrap();
        assert_eq!(edit.subtitle_index, 0);
        assert_eq!(core.editor.modal.mode, VimMode::TextInsert);
    }

    #[test]
    fn select_subtitle_number_toggles_lines_in_and_out() {
        let (mut core, registry, _plugins) = setup(&["a"; 4]);
        let steps: [(&str, &[usize]); 3] = [("2", &[1]), ("3", &[1, 2]), ("2", &[2])];
        for (number, expected) in steps {
            run(
                &mut core,
                &registry,
                &format!("select_subtitle_number {number} --toggle"),
            );
            assert_eq!(selected(&mut core).as_deref(), Some(expected), "{number}");
        }
    }

    #[test]
    fn goto_subtitle_number_keeps_the_selection_and_clamps() {
        let (mut core, registry, _plugins) = setup(&["a"; 4]);
        subs(&mut core).selection = Some(Selection::range(0, 1));
        core.editor.flash("old");
        run(&mut core, &registry, "goto_subtitle_number 3");
        assert_eq!(subs(&mut core).current_sub(), Some(2));
        assert_eq!(selected(&mut core), Some(vec![0, 1]));
        assert_eq!(core.editor.flash, None);
        for (number, index) in [("0", 0), ("99", 3), ("-4", 0)] {
            run(
                &mut core,
                &registry,
                &format!("goto_subtitle_number {number}"),
            );
            assert_eq!(subs(&mut core).current_sub(), Some(index), "{number}");
        }
        run(&mut core, &registry, "goto_subtitle_number x");
        let flash = core.editor.flash.clone().unwrap();
        assert!(flash.contains("goto_subtitle_number"), "{flash}");
        assert!(flash.contains('x'), "{flash}");
    }

    #[test]
    fn goto_subtitle_number_takes_no_toggle() {
        let (mut core, registry, _plugins) = setup(&["a"; 4]);
        run(&mut core, &registry, "goto_subtitle_number 2 --toggle");
        assert_eq!(subs(&mut core).current_sub(), Some(0));
        assert!(core.editor.flash.is_some());
    }

    #[test]
    fn going_without_lines_says_so() {
        let (mut core, registry, _plugins) = setup(&[]);
        for command in [
            "goto_subtitle_number 1",
            "select_subtitle_number 1 --toggle",
        ] {
            core.editor.clear_flash();
            run(&mut core, &registry, command);
            assert_eq!(core.editor.flash.as_deref(), Some("No subtitles"));
        }
        assert_eq!(selected(&mut core), None);
    }

    /// What the grid's clicks invoke.
    #[test]
    fn the_grid_invokes_the_lua_select() {
        let (mut core, registry, _plugins) = setup(&["a"; 4]);
        for (number, toggle) in [(2, true), (4, true), (3, false)] {
            Invoke::SelectSubtitleNumber { number, toggle }
                .run(&mut core, &registry)
                .unwrap();
        }
        assert_eq!(subs(&mut core).current_sub(), Some(2));
        assert_eq!(selected(&mut core), None);
    }
}

mod sub_insert {
    use super::*;

    /// The document's lines as (start, end) ms.
    fn times(core: &mut Core) -> Vec<(i64, i64)> {
        document(core)
            .subs
            .iter()
            .map(|line| (line.start_time_ms, line.end_time_ms))
            .collect()
    }

    #[test]
    fn goes_before_or_after_the_selection() {
        let (mut core, registry, _plugins) = setup(&["0", "1", "2"]);
        document(&mut core).subs.set_current(Some(1));
        run(&mut core, &registry, "sub_insert --after");
        assert_eq!(texts(&core), ["0", "1", "", "2"]);
        assert_eq!(document(&mut core).subs.current_sub(), Some(2));
        document(&mut core).subs.selection = Some(Selection::range(0, 1));
        run(&mut core, &registry, "sub_insert --before");
        assert_eq!(texts(&core), ["", "0", "1", "", "2"]);
        run(&mut core, &registry, "sub_insert");
        assert!(core.editor.flash.as_deref().unwrap().contains("required"));
    }

    #[test]
    fn a_timed_insert_glues_to_the_line_and_fills_the_gap() {
        // (spans, current, flag, the new line's span)
        type Case = (&'static [(i64, i64)], usize, &'static str, (i64, i64));
        let cases: [Case; 4] = [
            (&[(0, 1000), (1500, 2000)], 0, "--after", (1000, 1500)),
            (&[(0, 1000), (9000, 9500)], 0, "--after", (1000, 4000)),
            (&[(0, 1000), (1500, 2000)], 1, "--before", (1000, 1500)),
            (&[(1000, 2000)], 0, "--before", (0, 1000)),
        ];
        for (spans, current, flag, expected) in cases {
            let (mut core, registry, _plugins) = setup(&[]);
            document(&mut core).subs.set_lines(spans.iter().map(
                |&(start_time_ms, end_time_ms)| SubtitleLine {
                    start_time_ms,
                    end_time_ms,
                    ..SubtitleLine::default()
                },
            ));
            document(&mut core).subs.set_current(Some(current));
            run(&mut core, &registry, &format!("sub_insert {flag} --timed"));
            let new = document(&mut core).subs.current_sub().unwrap();
            assert_eq!(times(&mut core)[new], expected, "{spans:?} {flag}");
        }
    }

    #[test]
    fn stays_in_timing_mode() {
        let (mut core, registry, _plugins) = setup(&["0"]);
        core.editor.set_mode(VimMode::Timing);
        run(&mut core, &registry, "sub_insert --after");
        assert_eq!(core.editor.modal.mode, VimMode::Timing);
        core.editor.set_mode(VimMode::Visual);
        run(&mut core, &registry, "sub_insert --after");
        assert_eq!(core.editor.modal.mode, VimMode::Normal);
    }

    #[test]
    fn fills_an_empty_document() {
        let (mut core, registry, _plugins) = setup(&[]);
        run(&mut core, &registry, "sub_insert --after --timed");
        assert_eq!(texts(&core), [""]);
        assert_eq!(document(&mut core).subs.current_sub(), Some(0));
    }
}

mod actor_rename {
    use super::*;

    /// A document with one line by each of `actors`.
    fn cast(actors: &[&str]) -> (Core, Registry, Plugins) {
        let (mut core, registry, plugins) = setup(&vec!["line"; actors.len()]);
        let subs = &mut document(&mut core).subs;
        for (index, actor) in actors.iter().enumerate() {
            (*actor).clone_into(&mut subs.line_mut(index).actor);
        }
        (core, registry, plugins)
    }

    fn actors(core: &Core) -> Vec<String> {
        let subs = &core.documents.active().unwrap().document.subs;
        subs.iter().map(|line| line.actor.clone()).collect()
    }

    fn undo_len(core: &Core) -> usize {
        core.documents.active().unwrap().history.undo_len()
    }

    #[test]
    fn renames_every_line_in_one_undo_step() {
        let (mut core, registry, _plugins) = cast(&["Guy", "Mako", "Guy"]);
        run(&mut core, &registry, "actor_rename Guy Akira");
        assert_eq!(actors(&core), ["Akira", "Mako", "Akira"]);
        assert_eq!(core.editor.flash.as_deref(), Some("Guy → Akira (2 lines)"));
        assert_eq!(undo_len(&core), 1);
        run(&mut core, &registry, "undo");
        assert_eq!(actors(&core), ["Guy", "Mako", "Guy"]);
    }

    #[test]
    fn merges_into_an_existing_actor() {
        let (mut core, registry, _plugins) = cast(&["Mako-chan", "Mako"]);
        run(&mut core, &registry, "actor_rename Mako-chan Mako");
        assert_eq!(actors(&core), ["Mako", "Mako"]);
    }

    #[test]
    fn takes_quoted_names() {
        let (mut core, registry, _plugins) = cast(&["Mako's Dad", "Mako"]);
        run(
            &mut core,
            &registry,
            "actor_rename \"Mako's Dad\" 'Dragon King'",
        );
        assert_eq!(actors(&core), ["Dragon King", "Mako"]);
    }

    #[test]
    fn refuses_what_it_cant_do_and_changes_nothing() {
        let cases = [
            ("actor_rename Guy Akira", "No lines by \"Guy\""),
            (
                "actor_rename Mako",
                "actor_rename: the following arguments are required: new_name (usage: actor_rename old_name new_name)",
            ),
            (
                "actor_rename a b c",
                "actor_rename: unrecognized arguments: c (usage: actor_rename old_name new_name)",
            ),
        ];
        for (line, flash) in cases {
            let (mut core, registry, _plugins) = cast(&["Mako"]);
            run(&mut core, &registry, line);
            assert_eq!(core.editor.flash.as_deref(), Some(flash), "{line}");
            assert_eq!(undo_len(&core), 0, "{line}");
        }
    }
}

mod playback {
    use super::*;

    fn playback(core: &Core) -> (f64, u8, bool) {
        let playback = &core.editor.services.media.playback;
        (playback.speed(), playback.volume(), playback.muted())
    }

    #[test]
    fn the_speed_moves_by_the_delta_times_the_count_and_resets() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        run(&mut core, &registry, "adjust_playback_speed 0.25");
        assert!((playback(&core).0 - 1.25).abs() < 1e-9);
        with_count(&mut core, &registry, "adjust_playback_speed", 3, &["-0.25"]);
        assert!((playback(&core).0 - 0.5).abs() < 1e-9);
        run(&mut core, &registry, "reset_playback_speed");
        assert!((playback(&core).0 - 1.0).abs() < 1e-9);
    }

    #[test]
    fn the_volume_moves_by_the_count_clamped_and_the_mute_toggles() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        run(&mut core, &registry, "adjust_volume -30");
        assert_eq!(playback(&core).1, 70);
        with_count(&mut core, &registry, "adjust_volume", 5, &["10"]);
        assert_eq!(playback(&core).1, 100, "clamped");
        run(&mut core, &registry, "toggle_mute");
        assert!(playback(&core).2);
        run(&mut core, &registry, "toggle_mute");
        assert!(!playback(&core).2);
    }

    #[test]
    fn bad_words_are_refused() {
        let cases = [
            (
                "adjust_playback_speed fast",
                "adjust_playback_speed: argument delta: invalid float value: 'fast' (usage: adjust_playback_speed delta)",
            ),
            (
                "adjust_playback_speed 0x10",
                "adjust_playback_speed: argument delta: invalid float value: '0x10' (usage: adjust_playback_speed delta)",
            ),
            (
                "adjust_volume",
                "adjust_volume: the following arguments are required: delta (usage: adjust_volume delta)",
            ),
            (
                "adjust_volume 1.5",
                "adjust_volume: argument delta: invalid int value: '1.5' (usage: adjust_volume delta)",
            ),
            (
                "toggle_mute now",
                "toggle_mute: unrecognized arguments: now (usage: toggle_mute)",
            ),
            (
                "volume 1 2",
                "volume: unrecognized arguments: 2 (usage: volume [value])",
            ),
        ];
        for (line, flash) in cases {
            let (mut core, registry, _plugins) = setup(&["a"]);
            run(&mut core, &registry, line);
            assert_eq!(core.editor.flash.as_deref(), Some(flash), "{line}");
            assert_eq!(playback(&core), (1.0, 100, false), "{line}");
        }
    }

    #[test]
    fn the_ex_commands_show_and_set_volume_speed_and_mute() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        let cases = [
            ("volume", "volume=100"),
            ("volume 40", "volume=40"),
            ("speed 1.5", "speed=1.50"),
            ("speed", "speed=1.50"),
            ("speed nan", "speed=4.00"),
            ("speed 1.5", "speed=1.50"),
            (
                "speed -inf",
                "speed: unrecognized arguments: -inf (usage: speed [value])",
            ),
            ("mute", "muted=False"),
            ("mute 1", "muted=True"),
            ("mute --toggle", "muted=False"),
            ("mute --toggle", "muted=True"),
            ("unmute", "muted=False"),
            (
                "mute 2",
                "mute: argument value: invalid choice: '2' (choose from 0, 1) (usage: mute [--toggle] [{0,1}])",
            ),
        ];
        for (line, flash) in cases {
            run(&mut core, &registry, line);
            assert_eq!(core.editor.flash.as_deref(), Some(flash), "{line}");
        }
        assert_eq!(playback(&core).1, 40);
    }

    #[test]
    fn changing_playback_leaves_no_undo_step() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        run(&mut core, &registry, "adjust_volume -10");
        assert_eq!(core.documents.active().unwrap().history.undo_len(), 0);
    }
}

mod timing {
    use std::path::Path;

    use moosub_core::changes::Topic;
    use moosub_core::media::backend::AudioTrackInfo;
    use moosub_core::media::host::{AudioClip, MediaHost, Screenshot, Shown};
    use moosub_core::media::playback::{Playback, Target};
    use moosub_core::session::{Documents, SessionEvent};
    use moosub_core::testing::machine::Machine;
    use moosub_core::timeparse::format_time;

    use super::*;

    /// A video that is only its frame times: every 40 ms for a minute.
    struct Frames(Vec<i64>);

    impl MediaHost for Frames {
        fn playback_target(&mut self) -> Target<'_> {
            None
        }
        fn follow(&mut self, _: &mut Playback, _: SessionEvent, _: &Documents) -> Topic {
            Topic::NONE
        }
        fn reload(&mut self, _: &mut Playback, _: &Document) -> Topic {
            Topic::NONE
        }
        fn set_audio_track(&mut self, _: &mut Playback, _: &Document) -> Topic {
            Topic::NONE
        }
        fn video_path(&self) -> Option<&str> {
            None
        }
        fn video_error(&self) -> Option<&str> {
            None
        }
        fn audio_path(&self) -> Option<&str> {
            None
        }
        fn frame_times(&self) -> &[i64] {
            &self.0
        }
        fn keyframes(&self) -> &[i64] {
            &[]
        }
        fn position_ms(&self) -> Option<i64> {
            None
        }
        fn audio_clip(
            &mut self,
            _: &Document,
            _: i64,
            _: i64,
            _: &mut Vec<f32>,
        ) -> Result<AudioClip, String> {
            Err("no audio".to_owned())
        }
        fn screenshot(&mut self, _: bool) -> Result<Screenshot, String> {
            Err("no video".to_owned())
        }
        fn audio_tracks(&mut self, _: &Path) -> Vec<AudioTrackInfo> {
            Vec::new()
        }
        fn set_autobreak(&mut self, _: bool) {}
        fn drive(&mut self, _: &mut Playback) -> Topic {
            Topic::NONE
        }
        fn shown(&self) -> Option<Shown<'_>> {
            None
        }
    }

    const BEFORE: [(i64, i64); 3] = [(0, 5000), (10000, 15000), (20000, 25000)];

    /// Lines running 0-5000, 10000-15000 and 20000-25000 ms, the first
    /// current.
    fn machine() -> (Core, Registry, Plugins) {
        let (mut core, registry, plugins) = setup(&["a", "b", "c"]);
        let subs = &mut document(&mut core).subs;
        for (index, (start, end)) in BEFORE.into_iter().enumerate() {
            let line = subs.line_mut(index);
            line.start_time_ms = start;
            line.end_time_ms = end;
        }
        subs.set_current(Some(0));
        (core, registry, plugins)
    }

    /// [`machine`] with a video of frames every 40 ms.
    fn with_frames() -> (Core, Registry, Plugins) {
        let (mut core, registry, plugins) = machine();
        let frames = Frames((0..60_000).step_by(40).collect());
        core.editor.services.media.install(Box::new(frames));
        (core, registry, plugins)
    }

    fn times(core: &Core) -> Vec<(i64, i64)> {
        let subs = &core.documents.active().unwrap().document.subs;
        subs.iter()
            .map(|line| (line.start_time_ms, line.end_time_ms))
            .collect()
    }

    /// Three lines, the first two glued, on the middle one.
    fn glued(frames: bool) -> (Core, Registry, Plugins) {
        let (mut core, registry, plugins) = if frames { with_frames() } else { machine() };
        let subs = &mut document(&mut core).subs;
        for (index, (start, end)) in [(0, 1000), (1000, 2000), (2500, 3000)]
            .into_iter()
            .enumerate()
        {
            let line = subs.line_mut(index);
            line.start_time_ms = start;
            line.end_time_ms = end;
        }
        subs.set_current(Some(1));
        (core, registry, plugins)
    }

    #[test]
    fn sub_shift_time_moves_one_edge_by_the_delta_times_the_count() {
        let cases: [(&str, [(i64, i64); 3]); 5] = [
            (
                "sub_shift_time -500 --ms --start",
                [(0, 500), (500, 2000), (2500, 3000)],
            ),
            (
                "sub_shift_time 300 --ms --end",
                [(0, 1000), (1000, 2300), (2500, 3000)],
            ),
            (
                "2sub_shift_time 300 --ms --end",
                [(0, 1000), (1000, 2600), (2500, 3000)],
            ),
            // never below zero; the glued end goes along, as far as empty
            (
                "sub_shift_time -5000 --ms --start",
                [(0, 0), (0, 2000), (2500, 3000)],
            ),
            // no video: no frames to step by
            (
                "sub_shift_time 1 --frames --end",
                [(0, 1000), (1000, 2000), (2500, 3000)],
            ),
        ];
        for (command, expected) in cases {
            let (mut core, registry, _plugins) = glued(false);
            if let Some(count) = command.strip_prefix('2') {
                let words: Vec<&str> = count.split(' ').skip(1).collect();
                with_count(&mut core, &registry, "sub_shift_time", 2, &words);
            } else {
                run(&mut core, &registry, command);
            }
            assert_eq!(times(&core), expected, "{command}");
        }
    }

    #[test]
    fn sub_shift_time_steps_by_the_loaded_videos_frames() {
        // the video shows a frame every 40 ms
        let cases = [
            ("sub_shift_time 2 --frames --end", 2080),
            ("sub_shift_time -3 --frames --end", 1880),
            ("sub_shift_time -9999 --frames --end", 0),
        ];
        for (command, end_ms) in cases {
            let (mut core, registry, _plugins) = glued(true);
            run(&mut core, &registry, command);
            assert_eq!(times(&core)[1].1, end_ms, "{command}");
        }
    }

    #[test]
    fn sub_shift_time_leaves_glued_lines_when_autoglue_is_off() {
        let (mut core, registry, _plugins) = glued(false);
        core.editor
            .settings
            .edit(|settings| settings.timing_autoglue = false);
        run(&mut core, &registry, "sub_shift_time -500 --ms --start");
        assert_eq!(times(&core), [(0, 1000), (500, 2000), (2500, 3000)]);
    }

    #[test]
    fn sub_shift_time_moves_every_selected_line() {
        let (mut core, registry, _plugins) = glued(false);
        document(&mut core).subs.selection = Some(Selection::with_indices(0, 2, [0, 2]));
        run(&mut core, &registry, "sub_shift_time 100 --ms --end");
        assert_eq!(times(&core), [(0, 1100), (1100, 2000), (2500, 3100)]);
    }

    /// What the moved edge's audition leaves: where the preview range
    /// ends and where the playhead goes back to. The fake media backend
    /// plays them, which [`Frames`] does not.
    #[test]
    fn sub_shift_time_auditions_the_current_lines_edge() {
        for (preview, expected) in [(true, (Some(2000), Some(7000))), (false, (None, None))] {
            let mut machine = Machine::new(0);
            let plugins = Plugins::load(None, None, &mut machine.registry);
            let subs = &mut document(&mut machine.core).subs;
            subs.set_lines([SubtitleLine {
                start_time_ms: 1000,
                end_time_ms: 5000,
                ..SubtitleLine::default()
            }]);
            subs.set_current(Some(0));
            assert!(machine.core.editor.services.media.seek(7000, true));
            machine
                .core
                .editor
                .settings
                .edit(|settings| settings.timing_preview = preview);
            machine.ex("sub_shift_time 500 --ms --start");
            let playback = &machine.core.editor.services.media.playback;
            assert_eq!(
                (playback.active_range_end_ms(), playback.restore_ms()),
                expected,
                "{preview}"
            );
            drop(plugins);
        }
    }

    #[test]
    fn sub_shift_time_needs_its_flags() {
        let (mut core, registry, _plugins) = glued(false);
        run(&mut core, &registry, "sub_shift_time 100 --start");
        let flash = core.editor.flash.clone().unwrap();
        assert!(flash.contains("--frames --ms"), "{flash}");
        assert_eq!(times(&core), [(0, 1000), (1000, 2000), (2500, 3000)]);
    }

    #[test]
    fn sub_shift_time_holds_a_huge_count_at_the_integers_end() {
        let (mut core, registry, _plugins) = glued(false);
        with_count(
            &mut core,
            &registry,
            "sub_shift_time",
            u32::MAX,
            &["-9223372036854775807", "--ms", "--start"],
        );
        assert_eq!(times(&core), [(0, 0), (0, 2000), (2500, 3000)]);
    }

    #[test]
    fn commands_set_the_times() {
        let cases: [(&str, [(i64, i64); 3]); 10] = [
            (
                "shift +300ms",
                [(300, 5300), (10000, 15000), (20000, 25000)],
            ),
            ("%shift -1s", BEFORE),
            (
                "2,3shift +1:00",
                [(0, 5000), (70000, 75000), (80000, 85000)],
            ),
            ("%shift +0.5", [(500, 5500), (10500, 15500), (20500, 25500)]),
            ("start 1", [(1000, 5000), (10000, 15000), (20000, 25000)]),
            (
                "%start +100ms",
                [(100, 5000), (10100, 15000), (20100, 25000)],
            ),
            ("%end_time -1s", [(0, 4000), (10000, 14000), (20000, 24000)]),
            ("end -1s", [(0, 4000), (10000, 15000), (20000, 25000)]),
            ("dur 2.5s", [(0, 2500), (10000, 15000), (20000, 25000)]),
            ("%dur +1s", [(0, 6000), (10000, 16000), (20000, 26000)]),
        ];
        for (command, expected) in cases {
            let (mut core, registry, _plugins) = machine();
            run(&mut core, &registry, command);
            assert_eq!(times(&core), expected, "{command}");
        }
    }

    #[test]
    fn bad_times_change_nothing_and_say_why() {
        let cases = [
            ("shift 3", "shift needs a signed time, e.g. +300ms"),
            ("%shift -1s", "shift would move a line before 0:00"),
            ("%stretch 10 5", "stretch: the end must be after the start"),
            ("start 6", "start: line 1 would end before it starts"),
            ("%end_time 5", "end_time: line 2 would end before it starts"),
            ("dur -6s", "dur: line 1 would end before it starts"),
            ("%stretch -1f +4f", "stretch: times in frames need a video"),
            ("shift +1f", "shift: times in frames need a video"),
            (
                "shift",
                "shift: the following arguments are required: delta (usage: shift delta)",
            ),
            (
                "stretch 1",
                "stretch: the following arguments are required: last (usage: stretch first last)",
            ),
            (
                "start x",
                "start: argument time: invalid time 'x' (usage: start time)",
            ),
        ];
        for (command, message) in cases {
            let (mut core, registry, _plugins) = machine();
            run(&mut core, &registry, command);
            assert_eq!(times(&core), BEFORE, "{command}");
            assert_eq!(core.editor.flash.as_deref(), Some(message), "{command}");
        }
    }

    #[test]
    fn stretch_rescales_the_range() {
        let (mut core, registry, _plugins) = machine();
        run(&mut core, &registry, "%stretch 0 50");
        assert_eq!(times(&core), [(0, 10000), (20000, 30000), (40000, 50000)]);
        let message = format!(
            "stretched 3 lines to {} - {}",
            format_time(0),
            format_time(50_000)
        );
        assert_eq!(core.editor.flash, Some(message));
        let (mut core, registry, _plugins) = machine();
        run(&mut core, &registry, "2,2stretch 1:00 1:02.5");
        assert_eq!(times(&core)[1], (60000, 62500));
    }

    #[test]
    fn one_undo_step_per_command() {
        let (mut core, registry, _plugins) = machine();
        run(&mut core, &registry, "%shift +1s");
        run(&mut core, &registry, "undo");
        assert_eq!(times(&core), BEFORE);
    }

    #[test]
    fn stretch_by_frames_moves_the_edges_and_scales_the_rest() {
        let (mut core, registry, _plugins) = with_frames();
        run(&mut core, &registry, "2,3stretch -1f +4f");
        // 10000..25000 becomes 9960..25160: times scale by 15200/15000
        assert_eq!(times(&core), [(0, 5000), (9960, 15027), (20093, 25160)]);
    }

    #[test]
    fn frame_units() {
        let cases = [
            ("shift +2f", (80, 5080)),
            ("end_time +3f", (0, 5120)),
            ("start -0f", (0, 5000)),
            ("dur 10f", (0, 400)),
        ];
        for (command, expected) in cases {
            let (mut core, registry, _plugins) = with_frames();
            run(&mut core, &registry, command);
            assert_eq!(times(&core)[0], expected, "{command}");
            assert_eq!(times(&core)[1..], BEFORE[1..], "{command}");
        }
    }

    #[test]
    fn a_start_drags_the_glued_end_before_it() {
        let (mut core, registry, _plugins) = machine();
        let subs = &mut document(&mut core).subs;
        subs.line_mut(0).end_time_ms = 10000;
        subs.set_current(Some(1));
        run(&mut core, &registry, "start +500ms");
        assert_eq!(times(&core)[..2], [(0, 10500), (10500, 15000)]);
    }
}

mod lines {
    use super::*;

    fn subs(core: &mut Core) -> &mut SubsNamespace {
        &mut document(core).subs
    }

    fn numbered(count: usize) -> (Core, Registry, Plugins) {
        let names: Vec<String> = (0..count).map(|i| i.to_string()).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        setup(&names)
    }

    #[test]
    fn sub_move_reorders_the_current_line() {
        /// Lines, current, count, flag, texts, current after.
        type Case = (
            usize,
            usize,
            u32,
            &'static str,
            &'static [&'static str],
            usize,
        );
        let cases: [Case; 4] = [
            (3, 0, 1, "--below", &["1", "0", "2"], 1),
            (3, 2, 1, "--above", &["0", "2", "1"], 1),
            // a no-op at the edge
            (3, 0, 1, "--above", &["0", "1", "2"], 0),
            (4, 0, 3, "--below", &["1", "2", "3", "0"], 3),
        ];
        for (lines, current, count, flag, expected, after) in cases {
            let command = format!("{count}sub_move {flag}");
            let (mut core, registry, _plugins) = numbered(lines);
            subs(&mut core).set_current(Some(current));
            with_count(&mut core, &registry, "sub_move", count, &[flag]);
            assert_eq!(texts(&core), expected, "{command}");
            assert_eq!(subs(&mut core).current_sub(), Some(after), "{command}");
        }
    }

    #[test]
    fn ex_moves_copies_and_joins_lines() {
        // lines, the ex line, texts after
        let cases: [(usize, &str, &[&str]); 12] = [
            (4, "1m$", &["1", "2", "3", "0"]),
            (4, "3m0", &["2", "0", "1", "3"]),
            (5, "2,3m4", &["0", "3", "1", "2", "4"]),
            (5, "4,5m.", &["0", "3", "4", "1", "2"]),
            (3, "2t0", &["1", "0", "1", "2"]),
            (3, "1,2t$", &["0", "1", "2", "0", "1"]),
            (3, ".t.", &["0", "0", "1", "2"]),
            (3, "1,2j", &["0\n1", "2"]),
            // one line (or none given) joins with the next, the last
            // line with nothing
            (3, "j", &["0\n1", "2"]),
            (3, "2j", &["0", "1\n2"]),
            (3, "2,2j", &["0", "1\n2"]),
            (3, "$j", &["0", "1", "2"]),
        ];
        for (lines, line, expected) in cases {
            let (mut core, registry, _plugins) = numbered(lines);
            run(&mut core, &registry, line);
            assert_eq!(texts(&core), expected, "{line} {:?}", core.editor.flash);
        }
    }

    #[test]
    fn sub_move_moves_the_selection_as_a_block() {
        let (mut core, registry, _plugins) = numbered(4);
        subs(&mut core).selection = Some(Selection::range(0, 1));
        run(&mut core, &registry, "sub_move --below");
        assert_eq!(texts(&core), ["2", "0", "1", "3"]);
        let selection = subs(&mut core).selection.clone().unwrap();
        assert_eq!(selection.ordered_indices(), [1, 2]);
    }

    #[test]
    fn sub_move_refuses_bad_words() {
        let cases = [
            (
                "sub_move",
                "sub_move: one of the arguments --above --below is required (usage: sub_move (--above | --below))",
            ),
            (
                "sub_move --above --below",
                "sub_move: argument --below: not allowed with argument --above (usage: sub_move (--above | --below))",
            ),
            (
                "sub_move --up",
                "sub_move: one of the arguments --above --below is required (usage: sub_move (--above | --below))",
            ),
            (
                "sub_move --above x",
                "sub_move: unrecognized arguments: x (usage: sub_move (--above | --below))",
            ),
            (
                "sub_glue_prev x",
                "sub_glue_prev: unrecognized arguments: x (usage: sub_glue_prev)",
            ),
            (
                "sort_subs",
                "sort_subs: the following arguments are required: field (usage: sort_subs [--reverse] {actor,end,layer,start,style})",
            ),
            (
                "sort_subs colour",
                "sort_subs: argument field: invalid choice: 'colour' (choose from actor, end, layer, start, style) (usage: sort_subs [--reverse] {actor,end,layer,start,style})",
            ),
            (
                "sort_subs start end",
                "sort_subs: unrecognized arguments: end (usage: sort_subs [--reverse] {actor,end,layer,start,style})",
            ),
        ];
        for (command, message) in cases {
            let (mut core, registry, _plugins) = numbered(3);
            subs(&mut core).selection = Some(Selection::range(0, 2));
            run(&mut core, &registry, command);
            assert_eq!(texts(&core), ["0", "1", "2"], "{command}");
            assert_eq!(core.editor.flash.as_deref(), Some(message), "{command}");
        }
    }

    #[test]
    fn sort_subs_sorts_the_selected_range_by_a_field() {
        type Set = fn(&mut SubtitleLine, usize);
        type Get = fn(&SubtitleLine) -> String;
        let cases: [(&str, Set, Get); 5] = [
            (
                "start",
                |l, i| l.start_time_ms = [30, 10, 20][i],
                |l| l.start_time_ms.to_string(),
            ),
            (
                "end",
                |l, i| l.end_time_ms = [30, 10, 20][i],
                |l| l.end_time_ms.to_string(),
            ),
            (
                "actor",
                |l, i| l.actor = ["carol", "alice", "bob"][i].to_owned(),
                |l| l.actor.clone(),
            ),
            (
                "style",
                |l, i| l.style = ["carol", "alice", "bob"][i].into(),
                |l| l.style.to_string(),
            ),
            (
                "layer",
                |l, i| l.layer = [3, 1, 2][i],
                |l| l.layer.to_string(),
            ),
        ];
        for (field, set, get) in cases {
            let (mut core, registry, _plugins) = numbered(3);
            for index in 0..3 {
                set(subs(&mut core).line_mut(index), index);
            }
            subs(&mut core).selection = Some(Selection::range(0, 2));
            core.editor.flash("stale".to_owned());
            run(&mut core, &registry, &format!("sort_subs {field}"));
            let got: Vec<String> = subs(&mut core).iter().map(get).collect();
            let mut want = got.clone();
            want.sort();
            assert_eq!(got, want, "{field}");
            assert_eq!(texts(&core), ["1", "2", "0"], "{field}");
            assert_eq!(core.editor.flash, None, "{field}");
        }
    }

    #[test]
    fn sort_subs_without_a_selection_sorts_every_line() {
        let (mut core, registry, _plugins) = numbered(3);
        for (index, start) in [30, 10, 20].into_iter().enumerate() {
            subs(&mut core).line_mut(index).start_time_ms = start;
        }
        subs(&mut core).selection = None;
        run(&mut core, &registry, "sort_subs start");
        assert_eq!(texts(&core), ["1", "2", "0"]);
    }

    fn actors(core: &mut Core) -> Vec<String> {
        subs(core).iter().map(|line| line.actor.clone()).collect()
    }

    fn with_actors(core: &mut Core, names: &[&str]) {
        subs(core).set_lines(names.iter().enumerate().map(|(i, name)| SubtitleLine {
            actor: (*name).to_owned(),
            text: i.to_string(),
            ..SubtitleLine::default()
        }));
    }

    #[test]
    fn sort_subs_reverses_stably_and_touches_only_the_selection() {
        let (mut core, registry, _plugins) = setup(&[]);
        with_actors(&mut core, &["b", "a", "c", "a"]);
        subs(&mut core).selection = Some(Selection::range(0, 3));
        run(&mut core, &registry, "sort_subs actor --reverse");
        assert_eq!(actors(&mut core), ["c", "b", "a", "a"]);
        assert_eq!(texts(&core), ["2", "0", "1", "3"]);

        with_actors(&mut core, &["z", "c", "b", "a", "z"]);
        subs(&mut core).selection = Some(Selection::range(1, 3));
        run(&mut core, &registry, "sort_subs actor");
        assert_eq!(actors(&mut core), ["z", "a", "b", "c", "z"]);
    }

    #[test]
    fn sort_subs_warns_when_one_row_would_be_sorted() {
        let (mut core, registry, _plugins) = numbered(3);
        subs(&mut core).selection = Some(Selection::range(1, 1));
        run(&mut core, &registry, "sort_subs start");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Only 1 row selected, nothing to sort (give a range: :%sort_subs)")
        );
    }

    #[test]
    fn sort_subs_completes_its_fields() {
        let (core, registry, _plugins) = numbered(0);
        let command = registry.get("sort_subs").unwrap();
        let fields = command.handler.arg_candidates(&core.editor);
        assert_eq!(
            fields,
            ["actor", "end", "layer", "start", "style", "--reverse"]
        );
    }

    fn times(core: &mut Core) -> Vec<(i64, i64)> {
        subs(core)
            .iter()
            .map(|line| (line.start_time_ms, line.end_time_ms))
            .collect()
    }

    #[test]
    fn the_glues_meet_the_neighbour_or_say_there_is_none() {
        let (mut core, registry, _plugins) = numbered(3);
        for (index, (start, end)) in [(0, 1000), (1500, 2000), (2600, 3000)]
            .into_iter()
            .enumerate()
        {
            let line = subs(&mut core).line_mut(index);
            line.start_time_ms = start;
            line.end_time_ms = end;
        }
        subs(&mut core).set_current(Some(1));
        run(&mut core, &registry, "sub_glue_prev");
        run(&mut core, &registry, "sub_glue_next");
        assert_eq!(times(&mut core), [(0, 1000), (1000, 2600), (2600, 3000)]);
        subs(&mut core).set_current(Some(0));
        run(&mut core, &registry, "sub_glue_prev");
        assert_eq!(core.editor.flash.as_deref(), Some("No previous subtitle"));
        subs(&mut core).set_current(Some(2));
        run(&mut core, &registry, "sub_glue_next");
        assert_eq!(core.editor.flash.as_deref(), Some("No next subtitle"));
    }
}

/// The playhead commands, on the fake media backend.
mod playhead {
    use moosub_core::media::backend::PlayerCommand;
    use moosub_core::session::Session;
    use moosub_core::testing::machine::Machine;
    use moosub_core::timeparse::format_time;

    use super::*;

    /// A document of `lines` lines over a video, with the Lua commands
    /// loaded; the `Plugins` must outlive the commands' runs.
    fn machine(lines: usize) -> (Machine, Plugins) {
        let mut m = Machine::new(lines);
        let plugins = Plugins::load(None, None, &mut m.registry);
        assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
        (m, plugins)
    }

    fn subs(m: &mut Machine) -> &mut SubsNamespace {
        &mut document(&mut m.core).subs
    }

    fn pts(m: &Machine) -> Option<i64> {
        m.core.editor.services.media.position_ms()
    }

    #[test]
    fn seek_goes_to_the_time_and_the_line_there() {
        let (mut m, _plugins) = machine(0);
        subs(&mut m).set_lines([(0, 1000), (2000, 3000), (5000, 6000)].map(
            |(start_time_ms, end_time_ms)| SubtitleLine {
                start_time_ms,
                end_time_ms,
                ..SubtitleLine::default()
            },
        ));
        subs(&mut m).set_current(Some(0));
        // the first two move the line and so skip its follow; the last
        // does not
        let cases = [
            ("0:02.5", 2500, 1, true),
            ("0:04", 4000, 2, true),
            ("+1s", 5000, 2, false),
        ];
        for (time, ms, line, skip) in cases {
            m.ex(&format!("seek {time}"));
            assert_eq!(pts(&m), Some(ms), "{time}");
            assert_eq!(m.flash(), format!("at {}", format_time(ms)), "{time}");
            assert_eq!(subs(&mut m).current_sub(), Some(line), "{time}");
            let media = &mut m.core.editor.services.media;
            assert_eq!(media.take_follow_skip(), skip, "{time}");
        }
    }

    #[test]
    fn seek_past_the_last_line_stays_on_the_current_one() {
        let (mut m, _plugins) = machine(2);
        subs(&mut m).set_current(Some(1));
        m.ex("seek 1:00");
        assert_eq!(pts(&m), Some(60_000));
        assert_eq!(subs(&mut m).current_sub(), Some(1));
    }

    #[test]
    fn seek_counts_frames_of_the_loaded_video() {
        // the fake video shows a frame every 250 ms
        let (mut m, _plugins) = machine(2);
        m.ex("seek 8f");
        assert_eq!(pts(&m), Some(2000));
        m.ex("seek +2f");
        assert_eq!(pts(&m), Some(2500));
    }

    #[test]
    fn seek_in_frames_needs_a_video() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        run(&mut core, &registry, "seek 3f");
        let flash = core.editor.flash.clone().unwrap();
        assert!(flash.starts_with("seek: "), "{flash}");
        run(&mut core, &registry, "seek 1s");
        assert_eq!(core.editor.flash.as_deref(), Some("at 0:00:01.000"));
    }

    /// Three lines starting at 0, 1000 and 2000 ms, 900 ms long.
    #[test]
    fn seek_and_a_chained_end_keep_the_playhead_where_they_put_it() {
        let (mut m, _plugins) = machine(3);
        for index in 0..3 {
            let start = i64::try_from(index).unwrap() * 1000;
            let line = subs(&mut m).line_mut(index);
            (line.start_time_ms, line.end_time_ms) = (start, start + 900);
        }
        m.core
            .editor
            .settings
            .edit(|settings| settings.timing_autochain = true);
        let mut session = Session::new(m.core);
        session.pump().unwrap();
        m.log.borrow_mut().commands.clear();
        let core = &mut session.core;
        run(core, &m.registry, "seek 0:01.5");
        session.pump().unwrap();
        let core = &mut session.core;
        let subs = &core.documents.active().unwrap().document.subs;
        assert_eq!(subs.current_sub(), Some(1));
        assert_eq!(core.editor.services.media.position_ms(), Some(1500));
        run(core, &m.registry, "toggle_pause");
        run(core, &m.registry, "sub_set_time --end --chain");
        session.pump().unwrap();
        let core = &session.core;
        let subs = &core.documents.active().unwrap().document.subs;
        assert_eq!(subs.current_sub(), Some(2));
        assert_eq!(subs.line(1).end_time_ms, 1500);
        assert_eq!(core.editor.services.media.position_ms(), Some(1500));
        assert_eq!(m.log.borrow().seeks(), [1500]);
    }

    fn set_times(m: &mut Machine, index: usize, start: i64, end: i64) {
        let subs = subs(m);
        let line = subs.line_mut(index);
        (line.start_time_ms, line.end_time_ms) = (start, end);
        subs.set_current(Some(index));
    }

    fn range_end(m: &Machine) -> Option<i64> {
        m.core.editor.services.media.playback.active_range_end_ms()
    }

    #[test]
    fn toggle_pause_resumes_then_pauses() {
        let (mut m, _plugins) = machine(1);
        m.ex("toggle_pause");
        assert!(!m.core.editor.services.media.playback.paused());
        assert!(
            m.log
                .borrow()
                .commands
                .contains(&PlayerCommand::Paused(false))
        );
        m.ex("toggle_pause");
        assert!(m.core.editor.services.media.playback.paused());
        assert_eq!(m.flash(), "");
    }

    #[test]
    fn playing_without_a_video_says_so() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        for line in [
            "toggle_pause",
            "play_current_subtitle",
            "play_region_around --end",
        ] {
            run(&mut core, &registry, line);
            assert_eq!(
                core.editor.flash.as_deref(),
                Some("No active video"),
                "{line}"
            );
            core.editor.clear_flash();
        }
    }

    #[test]
    fn playing_without_lines() {
        let (mut m, _plugins) = machine(0);
        m.ex("play_current_subtitle");
        assert_eq!(m.flash(), "No subtitles");
        m.core.editor.clear_flash();
        m.ex("play_region_around --start");
        assert_eq!(m.flash(), "");
        assert_eq!(range_end(&m), None);
    }

    #[test]
    fn play_current_subtitle_plays_its_range() {
        let (mut m, _plugins) = machine(2);
        set_times(&mut m, 1, 1000, 2500);
        m.ex("play_current_subtitle");
        assert_eq!(range_end(&m), Some(2500));
        assert!(!m.core.editor.services.media.playback.paused());
        assert_eq!(pts(&m), Some(1000));
    }

    #[test]
    fn play_region_around_plays_either_side_or_one() {
        // (args, start, end): the line ends at 2000
        let cases = [
            ("--end", 1500, 2000 + 500),
            ("--end --before", 1500, 2000),
            ("--end --after", 2000, 2500),
            ("--start", 0, 800),
        ];
        for (args, start, end) in cases {
            let (mut m, _plugins) = machine(1);
            set_times(&mut m, 0, 300, 2000);
            m.ex(&format!("play_region_around {args}"));
            assert_eq!(pts(&m), Some(start), "{args}");
            assert_eq!(range_end(&m), Some(end), "{args}");
        }
    }

    #[test]
    fn play_region_around_needs_its_edge_and_takes_one_side() {
        let (mut m, _plugins) = machine(1);
        m.ex("play_region_around");
        assert!(m.flash().contains("required"), "{}", m.flash());
        m.ex("play_region_around --end --before --after");
        assert!(m.flash().contains("not allowed"), "{}", m.flash());
        assert_eq!(range_end(&m), None);
    }

    /// Runs `name words` with `count`, as a key with a count does.
    fn counted(m: &mut Machine, count: u32, name: &str, words: &[&str]) {
        with_count(&mut m.core, &m.registry, name, count, words);
    }

    fn seek_to(m: &mut Machine, ms: i64) {
        assert!(m.core.editor.services.media.seek(ms, true));
    }

    #[test]
    fn boundary_seeks_go_to_the_lines_ends() {
        let (mut m, _plugins) = machine(1);
        set_times(&mut m, 0, 1000, 2000);
        m.ex("sub_seek_to_boundary --end");
        assert_eq!(pts(&m), Some(2000));
        m.ex("sub_seek_to_other_boundary");
        assert_eq!(pts(&m), Some(1000));
        m.ex("sub_seek_to_other_boundary");
        assert_eq!(pts(&m), Some(2000));
        m.ex("sub_seek_to_boundary --start");
        assert_eq!(pts(&m), Some(1000));
        assert!(m.core.editor.services.media.playback.paused());
    }

    #[test]
    fn seek_relative_counts_time_and_frames() {
        let (mut m, _plugins) = machine(1);
        let frames = m.core.editor.services.media.frame_times().to_vec();
        seek_to(&mut m, 1000);
        m.ex("seek_relative 1.5 --seconds");
        assert_eq!(pts(&m), Some(2500));
        counted(&mut m, 3, "seek_relative", &["-1", "--centiseconds"]);
        assert_eq!(pts(&m), Some(2470));
        m.ex("seek_relative -9 --seconds");
        assert_eq!(pts(&m), Some(0));
        counted(&mut m, 2, "seek_relative", &["1", "--frames"]);
        assert_eq!(pts(&m), Some(frames[2]));
        m.ex("seek_relative -1 --frames");
        assert_eq!(pts(&m), Some(frames[1]));
        // however far, held to the playhead's range, and NaN goes to the start
        m.ex("seek_relative 1e30 --seconds");
        assert!(pts(&m) > Some(1_000_000_000));
        m.ex("seek_relative nan --seconds");
        assert_eq!(pts(&m), Some(0));
    }

    #[test]
    fn seek_relative_needs_a_unit() {
        let (mut m, _plugins) = machine(1);
        m.ex("seek_relative 1");
        assert!(
            m.flash().contains("one of the arguments --frames"),
            "{}",
            m.flash()
        );
    }

    #[test]
    fn seek_to_scene_change_goes_between_the_cuts() {
        let (mut m, _plugins) = machine(1);
        m.ex("seek_to_scene_change --next");
        assert_eq!(m.flash(), "No scene changes (yet)");
        m.core
            .editor
            .services
            .media
            .set_scene_cuts(&[1000, 4000, 8000]);
        seek_to(&mut m, 2000);
        m.ex("seek_to_scene_change --next");
        assert_eq!(pts(&m), Some(4000));
        counted(&mut m, 2, "seek_to_scene_change", &["--prev"]);
        assert_eq!(pts(&m), Some(1000));
        m.ex("seek_to_scene_change --prev");
        assert_eq!(pts(&m), Some(1000));
    }

    #[test]
    fn mark_seeks_clamp_a_count_and_stay_put_past_the_ends() {
        let (mut m, _plugins) = machine(1);
        m.core
            .editor
            .services
            .media
            .set_scene_cuts(&[100, 200, 300]);
        // (pts, direction, count, where it ends up)
        let cases = [
            (150, "--prev", 1, 100),
            (200, "--prev", 1, 100),
            (250, "--prev", 9, 100),
            (100, "--prev", 1, 100),
            (150, "--next", 1, 200),
            (200, "--next", 1, 300),
            (0, "--next", 9, 300),
            (300, "--next", 1, 300),
        ];
        for (from, direction, count, to) in cases {
            seek_to(&mut m, from);
            counted(&mut m, count, "seek_to_scene_change", &[direction]);
            assert_eq!(pts(&m), Some(to), "{from} {direction} {count}");
        }
    }

    #[test]
    fn keyframe_seeks_say_when_there_are_none() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        run(&mut core, &registry, "seek_to_keyframe --next");
        assert_eq!(core.editor.flash.as_deref(), Some("No keyframes"));
    }

    /// Lines of `spans`, on line `current`, the video paused at `pts`.
    fn timed(spans: &[(i64, i64)], current: usize, pts: i64) -> (Machine, Plugins) {
        let (mut m, plugins) = machine(spans.len());
        for (index, &(start, end)) in spans.iter().enumerate() {
            set_times(&mut m, index, start, end);
        }
        subs(&mut m).set_current(Some(current));
        seek_to(&mut m, pts);
        (m, plugins)
    }

    fn times(m: &mut Machine) -> Vec<(i64, i64)> {
        let subs = subs(m);
        (0..subs.count())
            .map(|i| (subs.line(i).start_time_ms, subs.line(i).end_time_ms))
            .collect()
    }

    #[test]
    fn sub_set_time_moves_the_edge_to_the_playhead() {
        let (mut m, _plugins) = timed(&[(0, 1000), (1000, 2000), (5000, 6000)], 1, 1500);
        m.core.editor.settings.edit(|s| s.timing_preview = false);
        m.ex("sub_set_time --end");
        m.ex("sub_set_time");
        assert!(
            m.flash().contains("one of the arguments --start"),
            "{}",
            m.flash()
        );
        seek_to(&mut m, 800);
        m.ex("sub_set_time --start");
        // the glued end went along
        assert_eq!(times(&mut m), [(0, 800), (800, 1500), (5000, 6000)]);
        assert_eq!(subs(&mut m).current_sub(), Some(1));
    }

    #[test]
    fn sub_set_time_chains_on_while_playing_with_autochain() {
        for autochain in [true, false] {
            let (mut m, _plugins) = timed(&[(0, 1000), (1000, 2000), (5000, 6000)], 1, 1500);
            m.core
                .editor
                .settings
                .edit(|s| s.timing_autochain = autochain);
            m.ex("toggle_pause");
            m.ex("sub_set_time --end --chain");
            assert_eq!(subs(&mut m).line(1).end_time_ms, 1500);
            let expected = if autochain { 2 } else { 1 };
            assert_eq!(subs(&mut m).current_sub(), Some(expected));
            assert_eq!(m.core.editor.services.media.take_follow_skip(), autochain);
            // nor previews while spotting
            assert_eq!(
                m.core.editor.services.media.playback.active_range_end_ms(),
                None
            );
        }
    }

    #[test]
    fn sub_set_time_previews_the_edge_when_paused() {
        let (mut m, _plugins) = timed(&[(10000, 18000), (20000, 25000)], 1, 21000);
        m.ex("sub_set_time --end");
        assert_eq!(times(&mut m)[1], (20000, 21000));
        assert!(range_end(&m).is_some());
    }

    #[test]
    fn deleting_more_than_two_lines_says_how_many() {
        let (mut m, _plugins) = machine(6);
        m.ex("1,2d");
        assert_eq!(m.flash(), "");
        m.ex("1,3d");
        assert_eq!(m.flash(), "3 fewer lines");
    }

    #[test]
    fn sub_set_time_does_nothing_without_a_video_or_lines() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        assert_eq!(
            failure(&mut core, &registry, "sub_set_time --end"),
            "No playhead: open a video with :video PATH"
        );
        let (mut m, _plugins) = machine(0);
        m.ex("sub_set_time --end");
        assert_ne!(m.flash(), "");
    }

    #[test]
    fn split_sub_without_a_pts_splits_the_current_line_at_the_playhead() {
        let (mut m, _plugins) = timed(&[(0, 1000), (1000, 3000)], 1, 500);
        m.ex("split_sub");
        assert_eq!(m.flash(), "PTS not inside current subtitle");
        seek_to(&mut m, 2000);
        m.ex("split_sub");
        assert_eq!(times(&mut m), [(0, 1000), (1000, 2000), (2000, 3000)]);
        assert_eq!(subs(&mut m).current_sub(), Some(2));
    }

    #[test]
    fn new_sub_at_pts_without_a_pts_inserts_at_the_playhead() {
        let (mut m, _plugins) = timed(&[(0, 1000), (5000, 6000)], 0, 4000);
        m.ex("new_sub_at_pts");
        // ends by the next line's start
        assert_eq!(times(&mut m), [(0, 1000), (4000, 5000), (5000, 6000)]);
        assert_eq!(subs(&mut m).current_sub(), Some(1));
    }

    #[test]
    fn the_playhead_ones_say_so_without_a_video() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        for command in ["split_sub", "new_sub_at_pts"] {
            assert_eq!(
                failure(&mut core, &registry, command),
                "No playhead: open a video with :video PATH"
            );
        }
        assert_eq!(document(&mut core).subs.count(), 1);
    }

    /// The active range and the playhead's place after a preview, if one
    /// played.
    fn preview(m: &Machine) -> (Option<i64>, Option<i64>) {
        let playback = &m.core.editor.services.media.playback;
        (playback.active_range_end_ms(), playback.restore_ms())
    }

    /// Three lines, the first two glued, on the middle one.
    fn glued() -> (Machine, Plugins) {
        timed(&[(0, 1000), (1000, 2000), (2500, 3000)], 1, 0)
    }

    #[test]
    fn snap_sub_boundary_meets_a_neighbour() {
        let cases: [(&str, [(i64, i64); 3]); 4] = [
            ("--end --next", [(0, 1000), (1000, 2500), (2500, 3000)]),
            ("--start --prev", [(0, 1000), (1000, 2000), (2500, 3000)]),
            // a start goes to an end, glued neighbour and all
            ("--start --next", [(0, 3000), (3000, 2000), (2500, 3000)]),
            ("--end --prev", [(0, 1000), (1000, 0), (2500, 3000)]),
        ];
        for (flags, expected) in cases {
            let (mut m, _plugins) = glued();
            m.ex(&format!("snap_sub_boundary {flags}"));
            assert_eq!(times(&mut m), expected, "{flags}");
        }
    }

    #[test]
    fn snap_sub_boundary_without_a_neighbour_does_nothing() {
        for (current, flags) in [(2, "--end --next"), (0, "--start --prev")] {
            let (mut m, _plugins) = glued();
            subs(&mut m).set_current(Some(current));
            m.ex(&format!("snap_sub_boundary {flags}"));
            assert_eq!(
                times(&mut m)[current],
                [(0, 1000), (1000, 2000), (2500, 3000)][current]
            );
            assert_eq!(preview(&m), (None, None), "{flags}");
        }
        let (mut core, registry, _plugins) = setup(&[]);
        assert_eq!(
            failure(&mut core, &registry, "snap_sub_boundary --end --next"),
            "No subtitles"
        );
    }

    #[test]
    fn snap_sub_boundary_without_autoglue_leaves_the_neighbour() {
        let (mut m, _plugins) = glued();
        m.core.editor.settings.edit(|s| s.timing_autoglue = false);
        m.ex("snap_sub_boundary --start --next");
        assert_eq!(times(&mut m), [(0, 1000), (3000, 2000), (2500, 3000)]);
    }

    #[test]
    fn resize_sub_takes_the_raw_pts_and_swaps_crossed_ends() {
        let (mut m, _plugins) = glued();
        m.ex("resize_sub --start 1037ms");
        assert_eq!(times(&mut m)[..2], [(0, 1037), (1037, 2000)]);
        m.ex("resize_sub --start 2100ms");
        assert_eq!(times(&mut m)[1], (2000, 2100));
        // each selected line is moved, a negative time held at 0
        subs(&mut m).selection = Some(Selection::range(0, 2));
        m.ex("resize_sub --end -0.05");
        assert_eq!(times(&mut m)[..], [(0, 0), (0, 2000), (0, 2500)]);
    }

    #[test]
    fn timing_preview_auditions_the_edge_and_puts_the_playhead_back() {
        let (mut m, _plugins) = timed(&[(10000, 18000), (20000, 25000)], 1, 7000);
        m.ex("snap_sub_boundary --start --prev");
        assert_eq!(preview(&m), (Some(18500), Some(7000)));
        assert_eq!(pts(&m), Some(17500));
        // a second nudge while the first preview plays: back to the same place
        m.ex("snap_sub_boundary --start --prev");
        assert_eq!(preview(&m), (Some(18500), Some(7000)));
    }

    #[test]
    fn timing_preview_stays_quiet_while_playing_or_turned_off() {
        let (mut m, _plugins) = timed(&[(10000, 18000), (20000, 25000)], 1, 7000);
        let (playback, target) = m.core.editor.services.media.playback_with_target();
        assert!(playback.toggle_pause(target));
        m.ex("snap_sub_boundary --start --prev");
        assert_eq!(preview(&m), (None, None));
        let (mut m, _plugins) = timed(&[(10000, 18000), (20000, 25000)], 1, 7000);
        m.core.editor.settings.edit(|s| s.timing_preview = false);
        m.ex("snap_sub_boundary --start --prev");
        assert_eq!(preview(&m), (None, None));
    }

    #[test]
    fn snap_to_scene_change_moves_the_edge_to_the_nearest_cut_that_way() {
        let (mut m, _plugins) = timed(&[(1000, 2000), (3000, 4000)], 0, 0);
        m.core.editor.settings.edit(|s| s.timing_preview = false);
        m.ex("snap_to_scene_change --end --next");
        assert_eq!(m.flash(), "No scene changes (yet)");
        m.core
            .editor
            .services
            .media
            .set_scene_cuts(&[500, 2000, 2400]);
        m.ex("snap_to_scene_change --end --next");
        assert_eq!(times(&mut m), [(1000, 2400), (3000, 4000)]);
        m.ex("snap_to_scene_change --start --prev");
        assert_eq!(times(&mut m), [(500, 2400), (3000, 4000)]);
        m.ex("snap_to_scene_change --start --prev");
        assert_eq!(m.flash(), "No scene change in that direction");
        // a selection snaps each line
        subs(&mut m).selection = Some(Selection::range(0, 1));
        m.ex("snap_to_scene_change --end --prev");
        assert_eq!(times(&mut m), [(500, 2000), (3000, 2400)]);
    }

    #[test]
    fn snap_to_keyframe_moves_the_edge_to_the_keyframe_that_way() {
        let (mut m, _plugins) = timed(&[(1000, 2000)], 0, 0);
        m.core.editor.settings.edit(|s| s.timing_preview = false);
        let keyframes = m.core.editor.services.media.keyframes().to_vec();
        assert!(keyframes.len() > 3);
        let middle = i64::midpoint(keyframes[1], keyframes[2]);
        set_times(&mut m, 0, middle, middle + 5);
        m.ex("snap_to_keyframe --start --next");
        assert_eq!(times(&mut m), [(keyframes[2], middle + 5)]);
        m.ex("snap_to_keyframe --start --prev");
        assert_eq!(times(&mut m), [(keyframes[1], middle + 5)]);
        // strictly before or after: an edge on a keyframe moves off it
        m.ex("snap_to_keyframe --start --next");
        assert_eq!(times(&mut m)[0].0, keyframes[2]);
    }

    #[test]
    fn snapping_to_a_keyframe_says_when_there_is_none_that_way() {
        let (mut m, _plugins) = timed(&[(0, 100)], 0, 0);
        m.core.editor.settings.edit(|s| s.timing_preview = false);
        m.ex("snap_to_keyframe --start --prev");
        assert_eq!(m.flash(), "No keyframe in that direction");
        assert_eq!(times(&mut m), [(0, 100)]);
        let (mut core, registry, _plugins) = setup(&["a"]);
        run(&mut core, &registry, "snap_to_keyframe --end --next");
        assert_eq!(core.editor.flash.as_deref(), Some("No keyframes"));
        let (mut core, registry, _plugins) = setup(&[]);
        run(&mut core, &registry, "snap_to_keyframe --end --next");
        assert_eq!(core.editor.flash, None);
    }

    #[test]
    fn snap_to_nearest_goes_to_whichever_mark_is_closer() {
        let (mut m, _plugins) = timed(&[(1000, 2000), (3000, 4000)], 0, 0);
        m.core.editor.settings.edit(|s| s.timing_preview = false);
        m.ex("snap_to_nearest_scene_change --end");
        assert_eq!(m.flash(), "No scene changes (yet)");
        m.core
            .editor
            .services
            .media
            .set_scene_cuts(&[900, 1800, 2500]);
        m.ex("snap_to_nearest_scene_change --end");
        assert_eq!(times(&mut m), [(1000, 1800), (3000, 4000)]);
        // already on a cut: stays
        m.ex("snap_to_nearest_scene_change --end");
        assert_eq!(times(&mut m), [(1000, 1800), (3000, 4000)]);
        m.ex("snap_to_nearest_scene_change --start");
        assert_eq!(times(&mut m), [(900, 1800), (3000, 4000)]);
        // a selection snaps each line; 3000 is nearer 2500 than anything
        subs(&mut m).selection = Some(Selection::range(0, 1));
        m.ex("snap_to_nearest_scene_change --start");
        assert_eq!(times(&mut m), [(900, 1800), (2500, 4000)]);
    }

    #[test]
    fn snap_to_nearest_keyframe_goes_either_way() {
        let (mut m, _plugins) = timed(&[(1000, 2000)], 0, 0);
        m.core.editor.settings.edit(|s| s.timing_preview = false);
        let keyframes = m.core.editor.services.media.keyframes().to_vec();
        assert!(keyframes.len() > 3);
        let (a, b) = (keyframes[1], keyframes[2]);
        set_times(&mut m, 0, a + (b - a) / 4, b + 1000);
        m.ex("snap_to_nearest_keyframe --start");
        assert_eq!(times(&mut m)[0].0, a);
        set_times(&mut m, 0, b - (b - a) / 4, b + 1000);
        m.ex("snap_to_nearest_keyframe --start");
        assert_eq!(times(&mut m)[0].0, b);
    }

    #[test]
    fn snapping_to_a_mark_auditions_the_edge() {
        let (mut m, _plugins) = timed(&[(1000, 2000)], 0, 7000);
        m.core.editor.services.media.set_scene_cuts(&[3000]);
        m.ex("snap_to_scene_change --end --next");
        assert_eq!(preview(&m), (Some(3500), Some(7000)));
    }

    #[test]
    fn sub_place_at_frame_starts_the_lines_at_the_playhead() {
        let (mut m, _plugins) = timed(&[(0, 1000), (2000, 2500)], 1, 4000);
        m.ex("sub_place_at_frame");
        let duration = m.core.editor.settings.default_sub_duration_ms;
        assert_eq!(times(&mut m), [(0, 1000), (4000, 4000 + duration)]);
        // a selection moves every line to the same place
        subs(&mut m).selection = Some(Selection::range(0, 1));
        m.ex("sub_place_at_frame");
        assert_eq!(times(&mut m), [(4000, 4000 + duration); 2]);
    }

    #[test]
    fn sub_place_at_frame_does_nothing_without_a_video() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        let before = document(&mut core).subs.line(0).clone();
        run(&mut core, &registry, "sub_place_at_frame");
        assert_eq!(core.editor.flash, None);
        assert_eq!(document(&mut core).subs.line(0), &before);
    }

    #[test]
    fn align_snaps_both_ends_to_the_nearest_frames() {
        let (mut m, _plugins) = timed(&[(0, 1000)], 0, 0);
        let frames = m.core.editor.services.media.frame_times().to_vec();
        let step = frames[1] - frames[0];
        let (start, end) = (frames[2] + step / 2 - 1, frames[5] + step / 2 + 1);
        set_times(&mut m, 0, start, end);
        m.ex("align");
        assert_eq!(times(&mut m), [(frames[2], frames[6])]);
    }

    #[test]
    fn align_needs_a_video() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        run(&mut core, &registry, "align");
        assert_eq!(core.editor.flash.as_deref(), Some("No active video"));
    }
}

mod new_lines {
    use super::*;

    fn timed(spans: &[(i64, i64)]) -> (Core, Registry, Plugins) {
        let (mut core, registry, plugins) = setup(&[]);
        timed_over(&mut core, spans);
        (core, registry, plugins)
    }

    fn times(core: &mut Core) -> Vec<(i64, i64)> {
        document(core)
            .subs
            .iter()
            .map(|line| (line.start_time_ms, line.end_time_ms))
            .collect()
    }

    #[test]
    fn split_sub_at_a_pts_splits_every_line_spanning_it() {
        let (mut core, registry, _plugins) = timed(&[(0, 100), (0, 100)]);
        let ids: Vec<_> = document(&mut core)
            .subs
            .iter()
            .map(|line| line.id)
            .collect();
        run(&mut core, &registry, "split_sub --pts 60ms");
        assert_eq!(times(&mut core), [(0, 60), (60, 100), (0, 60), (60, 100)]);
        assert_eq!(document(&mut core).subs.current_sub(), Some(3));
        // the second halves are new lines
        let after: Vec<_> = document(&mut core)
            .subs
            .iter()
            .map(|line| line.id)
            .collect();
        assert_eq!((after[0], after[2]), (ids[0], ids[1]));
        assert!(!ids.contains(&after[1]) && !ids.contains(&after[3]));

        timed_over(&mut core, &[(200, 300)]);
        run(&mut core, &registry, "split_sub --pts 60ms");
        assert_eq!(times(&mut core), [(200, 300)]);
        run(&mut core, &registry, "split_sub");
        assert_eq!(times(&mut core), [(200, 300)]);
    }

    fn timed_over(core: &mut Core, spans: &[(i64, i64)]) {
        document(core)
            .subs
            .set_lines(
                spans
                    .iter()
                    .map(|&(start_time_ms, end_time_ms)| SubtitleLine {
                        start_time_ms,
                        end_time_ms,
                        ..SubtitleLine::default()
                    }),
            );
    }

    #[test]
    fn both_halves_of_a_split_keep_the_texts_and_the_style() {
        let (mut core, registry, _plugins) = timed(&[(0, 100)]);
        let line = document(&mut core).subs.line_mut(0);
        "words".clone_into(&mut line.text);
        line.style = "Alt".into();
        run(&mut core, &registry, "split_sub --pts 40ms");
        let lines: Vec<_> = document(&mut core)
            .subs
            .iter()
            .map(|line| (line.text.clone(), line.style.to_string()))
            .collect();
        let both = ("words".to_owned(), "Alt".to_owned());
        assert_eq!(lines, [both.clone(), both]);
    }

    #[test]
    fn new_sub_at_pts_with_an_anchor_always_creates_a_line() {
        // (by_end, pts, index, start, end): the anchor spans 1000..2000
        let cases = [
            (false, 500, 0, 500, 3500),
            (false, 1500, 0, 1500, 4500),
            (false, 2500, 1, 2500, 5500),
            (true, 500, 0, -2500, 500),
            (true, 1500, 0, 1500, 4500),
            (true, 2500, 1, 2000, 2500),
        ];
        for (by_end, pts, index, start, end) in cases {
            let (mut core, registry, _plugins) = timed(&[(1000, 2000)]);
            document(&mut core).subs.set_current(Some(0));
            let flag = if by_end { " --by-end" } else { "" };
            run(
                &mut core,
                &registry,
                &format!("new_sub_at_pts {pts}ms --anchor{flag}"),
            );
            assert_eq!(document(&mut core).subs.count(), 2);
            assert_eq!(times(&mut core)[index], (start, end), "{by_end} {pts}");
            assert_eq!(document(&mut core).subs.current_sub(), Some(index));
            assert!(document(&mut core).subs.selection.is_none());
        }
    }

    #[test]
    fn new_sub_at_pts_without_an_anchor_always_creates_a_line() {
        for (by_end, start, end) in [(false, 500, 3500), (true, 0, 500)] {
            let (mut core, registry, _plugins) = timed(&[]);
            let flag = if by_end { " --by-end" } else { "" };
            run(
                &mut core,
                &registry,
                &format!("new_sub_at_pts 500ms --anchor{flag}"),
            );
            assert_eq!(times(&mut core), [(start, end)], "{by_end}");
            assert_eq!(document(&mut core).subs.current_sub(), Some(0));
        }
    }

    #[test]
    fn new_sub_at_pts_goes_against_the_selection() {
        let (mut core, registry, _plugins) = timed(&[(0, 1000), (1000, 2000), (2000, 3000)]);
        document(&mut core).subs.set_current(Some(2));
        document(&mut core).subs.selection = Some(Selection::range(0, 1));
        run(&mut core, &registry, "new_sub_at_pts 5000ms --anchor");
        assert_eq!(times(&mut core)[2], (5000, 8000));
    }

    #[test]
    fn a_pts_takes_the_time_grammar_and_the_flashes_say_the_value() {
        let (mut core, registry, _plugins) = timed(&[(0, 4000)]);
        run(&mut core, &registry, "split_sub --pts 2s");
        assert_eq!(times(&mut core), [(0, 2000), (2000, 4000)]);
        run(&mut core, &registry, "new_sub_at_pts 0:06.5");
        assert_eq!(times(&mut core)[2].0, 6500);
        run(&mut core, &registry, "1dur 2.5s");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("dur set to 0:00:02.500 on 1 line")
        );
        run(&mut core, &registry, "1,2shift +300ms");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("shifted 2 lines by +300 ms")
        );
    }

    #[test]
    fn what_the_spectrogram_invokes() {
        let (mut core, registry, _plugins) = timed(&[(0, 1000)]);
        Invoke::SplitSub { pts: 400 }
            .run(&mut core, &registry)
            .unwrap();
        assert_eq!(times(&mut core), [(0, 400), (400, 1000)]);
        let outside = Invoke::SplitSub { pts: -700 }.run(&mut core, &registry);
        assert_eq!(
            outside.unwrap_err().to_string(),
            "No subtitle spans that pts"
        );
        assert_eq!(times(&mut core), [(0, 400), (400, 1000)]);
        Invoke::NewSubAtPts {
            pts: -500,
            by_end: false,
        }
        .run(&mut core, &registry)
        .unwrap();
        assert_eq!(times(&mut core)[1], (0, 3000));
        Invoke::NewSubAtPts {
            pts: 5000,
            by_end: true,
        }
        .run(&mut core, &registry)
        .unwrap();
        assert_eq!(times(&mut core)[2], (3000, 5000));
        for (boundary, pts) in [(Boundary::Start, -20), (Boundary::End, 700)] {
            Invoke::ResizeSub { boundary, pts }
                .run(&mut core, &registry)
                .unwrap();
        }
        assert_eq!(times(&mut core)[2], (0, 700));
    }
}

mod snap {
    use std::collections::HashMap;
    use std::fs;
    use std::path::Path;

    use moosub_core::include_snap::CutSource;
    use moosub_core::includes::IncludeError;
    use moosub_core::subtitle_files::load_subtitles;

    use super::*;

    // test_include_snap.py through the command: cuts a fake supplies, by
    // the video's file name.
    #[derive(Debug)]
    struct Canned(HashMap<&'static str, Vec<i64>>);

    impl CutSource for Canned {
        fn cuts(
            &mut self,
            video: &Path,
            _: i64,
            _: i64,
            out: &mut Vec<i64>,
        ) -> Result<f64, IncludeError> {
            let name = video.file_name().unwrap().to_string_lossy().into_owned();
            let Some(found) = self.0.get(name.as_str()) else {
                return Err(IncludeError(name));
            };
            out.clone_from(found);
            Ok(1000.0 / 24.0)
        }
    }

    /// An episode whose one line includes an opening of two lines, the
    /// edge between them at 1.5 s.
    fn episode() -> (Core, Registry, Plugins, tempfile::TempDir) {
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
        let (mut core, registry, plugins) = setup(&["a"]);
        *document(&mut core) = load_subtitles(&dir.path().join("ep.bsub")).unwrap();
        (core, registry, plugins, dir)
    }

    #[test]
    fn snap_stores_the_moves_in_the_line_and_says_what_it_did() {
        let (mut core, registry, _plugins, _dir) = episode();
        run(&mut core, &registry, "snap");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Cannot snap: no video backend")
        );
        core.editor.services.cuts = Some(Box::new(Canned(HashMap::from([
            ("theirs.mkv", vec![1500]),
            ("ours.mkv", vec![1542]),
        ]))));
        run(&mut core, &registry, "snap");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("1 edges on cuts, 1 moved")
        );
        let open = core.documents.active().unwrap();
        assert_eq!(open.document.subs.line(0).extras().snap, "0:00:01.500 +42");
        assert_eq!(open.history.undo_len(), 1);
    }

    #[test]
    fn snap_names_the_edges_it_found_no_cut_for() {
        let (mut core, registry, _plugins, _dir) = episode();
        core.editor.services.cuts = Some(Box::new(Canned(HashMap::from([
            ("theirs.mkv", vec![1500]),
            ("ours.mkv", vec![]),
        ]))));
        run(&mut core, &registry, "snap");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("1 edges on cuts, 0 moved; no cut here for 0:00:01.500 (another edit?)")
        );
    }

    #[test]
    fn snap_reports_a_video_it_cannot_read() {
        let (mut core, registry, _plugins, _dir) = episode();
        core.editor.services.cuts = Some(Box::new(Canned(HashMap::new())));
        run(&mut core, &registry, "snap");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Cannot snap: theirs.mkv")
        );
    }

    #[test]
    fn a_line_that_includes_nothing_is_refused() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        run(&mut core, &registry, "snap");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Not a line that includes another file")
        );
        let (mut core, registry, _plugins) = setup(&[]);
        run(&mut core, &registry, "snap");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Not a line that includes another file")
        );
    }
}

mod timing_once {
    use moosub_core::field_edit::{CursorAt, FieldEdit, FieldName};

    use super::*;

    #[test]
    fn it_keeps_the_mode_and_the_typed_text_aside_for_one_key() {
        let (mut core, registry, _plugins) = setup(&["0", "1"]);
        let mut edit = FieldEdit::start(
            &mut document(&mut core).subs,
            FieldName::Text,
            true,
            CursorAt::End,
        );
        edit.as_mut().unwrap().insert_text("typed");
        core.editor.modal.field_edit = edit;
        core.editor.modal.mode = VimMode::TextInsert;
        run(&mut core, &registry, "timing_once");
        assert_eq!(core.editor.modal.mode, VimMode::Timing);
        assert_eq!(document(&mut core).subs.line(0).text, "typed");
        assert!(core.editor.modal.field_edit.is_none());
        let kept = core.editor.modal.timing_once.as_ref().unwrap();
        assert_eq!(kept.mode, VimMode::TextInsert);
        assert!(kept.field_edit.is_some());
    }

    #[test]
    fn it_does_nothing_twice_or_in_a_mode_with_no_timing_keys() {
        let (mut core, registry, _plugins) = setup(&["0"]);
        core.editor.modal.mode = VimMode::CommandLine;
        run(&mut core, &registry, "timing_once");
        assert_eq!(core.editor.modal.mode, VimMode::CommandLine);
        assert!(core.editor.modal.timing_once.is_none());
        core.editor.modal.mode = VimMode::Normal;
        run(&mut core, &registry, "timing_once");
        run(&mut core, &registry, "timing_once");
        assert_eq!(core.editor.modal.mode, VimMode::Timing);
        assert_eq!(
            core.editor.modal.timing_once.as_ref().unwrap().mode,
            VimMode::Normal
        );
    }
}

mod karaoke {
    use moosub_core::document::languages::{NEUTRAL, text_of};

    use super::*;

    fn timed(start_time_ms: i64, end_time_ms: i64, text: &str) -> SubtitleLine {
        SubtitleLine {
            start_time_ms,
            end_time_ms,
            ..SubtitleLine::with_text(text)
        }
    }

    /// A core on `lines`, the first current.
    fn on(lines: Vec<SubtitleLine>) -> (Core, Registry, Plugins) {
        let (mut core, registry, plugins) = setup(&[]);
        document(&mut core).subs = SubsNamespace::new(lines);
        (core, registry, plugins)
    }

    fn times(core: &mut Core) -> Vec<(i64, i64)> {
        let subs = &document(core).subs;
        subs.iter()
            .map(|line| (line.start_time_ms, line.end_time_ms))
            .collect()
    }

    fn select(core: &mut Core, anchor: usize, active: usize) {
        document(core).subs.selection = Some(Selection::range(anchor, active));
    }

    fn flash(core: &Core) -> Option<&str> {
        core.editor.flash.as_deref()
    }

    #[test]
    fn split_karaoke_splits_on_k_tags() {
        let (mut core, registry, _plugins) = on(vec![timed(0, 1000, r"{\k30}Hel{\k20}lo{\k50}!")]);
        run(&mut core, &registry, "sub_split_karaoke");
        assert_eq!(texts(&core), ["Hel", "lo", "!"]);
        assert_eq!(times(&mut core), [(0, 300), (300, 500), (500, 1000)]);
    }

    #[test]
    fn split_karaoke_keeps_other_tags_and_clamps_to_the_end() {
        let (mut core, registry, _plugins) = on(vec![timed(0, 1000, r"{\k30\b1}Hel{\k20}lo")]);
        run(&mut core, &registry, "sub_split_karaoke");
        assert_eq!(texts(&core), [r"{\b1}Hel", "lo"]);

        let (mut core, registry, _plugins) = on(vec![timed(0, 100, r"{\k30}Hel{\k20}lo{\k50}!")]);
        run(&mut core, &registry, "sub_split_karaoke");
        assert_eq!(times(&mut core).last(), Some(&(100, 100)));
    }

    #[test]
    fn split_karaoke_keeps_the_note_on_the_first_syllable_only() {
        let mut line = timed(0, 1000, r"{\k30}Hel{\k20}lo");
        line.note = "translator note".to_owned();
        let (mut core, registry, _plugins) = on(vec![line]);
        run(&mut core, &registry, "sub_split_karaoke");
        let subs = &document(&mut core).subs;
        let notes: Vec<&str> = subs.iter().map(|line| line.note.as_str()).collect();
        assert_eq!(notes, ["translator note", ""]);
        // the pieces are new lines
        assert_ne!(subs.line(0).id, subs.line(1).id);
    }

    #[test]
    fn split_karaoke_only_touches_lines_with_k_tags() {
        let (mut core, registry, _plugins) = on(vec![
            timed(0, 1000, r"{\k50}Hi{\k50}!"),
            timed(1000, 2000, "plain line"),
            timed(2000, 3000, r"{\k50}Yo{\k50}!"),
        ]);
        select(&mut core, 0, 2);
        run(&mut core, &registry, "sub_split_karaoke");
        assert_eq!(texts(&core), ["Hi", "!", "plain line", "Yo", "!"]);
        let subs = &document(&mut core).subs;
        assert_eq!(subs.selection, None);
        assert_eq!(subs.current_sub(), Some(0));
        run(&mut core, &registry, "undo");
        assert_eq!(document(&mut core).subs.count(), 3);
    }

    #[test]
    fn split_karaoke_says_when_there_are_no_k_tags() {
        let (mut core, registry, _plugins) = on(vec![timed(0, 1000, "line")]);
        run(&mut core, &registry, "sub_split_karaoke");
        assert_eq!(flash(&core), Some("No karaoke tags to split"));
    }

    #[test]
    fn merge_karaoke_adds_k_tags_between_lines() {
        let mut first = timed(0, 300, "Hel");
        first.note = "a".to_owned();
        let mut second = timed(300, 500, "lo");
        second.note = "b".to_owned();
        let (mut core, registry, _plugins) = on(vec![first, second, timed(500, 1000, "!")]);
        select(&mut core, 0, 2);
        run(&mut core, &registry, "sub_merge_karaoke");
        assert_eq!(texts(&core), [r"{\k30}Hel{\k20}lo{\k50}!"]);
        assert_eq!(times(&mut core), [(0, 1000)]);
        assert_eq!(document(&mut core).subs.line(0).note, "ab");
    }

    #[test]
    fn merge_karaoke_needs_two_selected_lines() {
        let (mut core, registry, _plugins) = on(vec![timed(0, 300, "a"), timed(300, 500, "b")]);
        run(&mut core, &registry, "sub_merge_karaoke");
        assert_eq!(flash(&core), Some("No visual selection"));
        select(&mut core, 1, 1);
        run(&mut core, &registry, "sub_merge_karaoke");
        assert_eq!(flash(&core), Some("Only 1 row selected, nothing to merge"));
        assert_eq!(document(&mut core).subs.count(), 2);
    }

    const TWO_LANGUAGES: &str = "[Script Info]
Languages: ja, en
Editing: ja

[Events]

0:00:00.000 0:00:01.000 Karaoke | [karaoke]
  note: a
  all: {\\k50}ど{\\k50}こ
  en: Where
";

    fn bilingual() -> (Core, Registry, Plugins) {
        let (mut core, registry, plugins) = setup(&[]);
        let document = moosub_core::bsub_format::parse_bsub(TWO_LANGUAGES, None).unwrap();
        core.documents.close(0).unwrap();
        core.open(document);
        (core, registry, plugins)
    }

    #[test]
    fn splitting_keeps_the_other_languages_on_the_first_piece() {
        let (mut core, registry, _plugins) = bilingual();
        run(&mut core, &registry, "sub_split_karaoke");
        let subs = &document(&mut core).subs;
        assert_eq!(subs.count(), 2);
        assert_eq!(subs.line(0).note, "a");
        assert_eq!(subs.line(1).note, "");
        let text_of = |index, language| text_of(subs.line(index), language);
        assert_eq!(text_of(0, "en"), "Where");
        assert_eq!(text_of(1, "en"), "");
        assert_eq!(text_of(0, NEUTRAL), "ど");
        assert_eq!(text_of(1, NEUTRAL), "こ");
    }

    #[test]
    fn merging_joins_the_other_languages_end_to_end() {
        let (mut core, registry, _plugins) = bilingual();
        run(&mut core, &registry, "sub_split_karaoke");
        select(&mut core, 0, 1);
        run(&mut core, &registry, "sub_merge_karaoke");
        let subs = &document(&mut core).subs;
        assert_eq!(subs.count(), 1);
        assert_eq!(text_of(subs.line(0), "en"), "Where");
        assert_eq!(text_of(subs.line(0), NEUTRAL), r"{\k50}ど{\k50}こ");
    }
}

/// The karaoke commands of timing mode's `s<key>` grammar.
mod boundaries {
    use moosub_core::document::languages::{NEUTRAL, text_of};
    use moosub_core::testing::machine::Machine;

    use super::*;

    const SONG: &str = r"{\k20}ど{\b1\k15}こ{\kf18}か{\K22}ら";

    /// Boundaries at 10200, 10350 and 10530.
    fn song() -> SubtitleLine {
        SubtitleLine {
            start_time_ms: 10000,
            end_time_ms: 10750,
            ..SubtitleLine::with_text(SONG)
        }
    }

    /// The song and a plain line, no video.
    fn bare() -> (Core, Registry, Plugins) {
        let (mut core, registry, plugins) = setup(&[]);
        let mut plain = SubtitleLine::with_text("plain");
        plain.start_time_ms = 12000;
        plain.end_time_ms = 13000;
        document(&mut core).subs = SubsNamespace::new(vec![song(), plain]);
        (core, registry, plugins)
    }

    /// The song and a plain line on the fake video, paused at `pts`: it
    /// shows a frame every 250 ms.
    fn on_video(pts: i64) -> (Machine, Plugins) {
        let mut m = Machine::new(0);
        let plugins = Plugins::load(None, None, &mut m.registry);
        assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
        let subs = &mut document(&mut m.core).subs;
        subs.set_lines([song()]);
        subs.set_current(Some(0));
        assert!(m.core.editor.services.media.seek(pts, true));
        (m, plugins)
    }

    fn text(core: &Core) -> String {
        texts(core).remove(0)
    }

    /// The picked boundary, 0-based, as the pane reads it.
    fn picked(core: &Core) -> Option<usize> {
        core.editor.karaoke_boundary.map(|(_, boundary)| boundary)
    }

    fn flash(core: &Core) -> Option<&str> {
        core.editor.flash.as_deref()
    }

    fn pick(core: &mut Core, registry: &Registry, count: u32, name: &str) {
        with_count(core, registry, name, count, &[]);
    }

    #[test]
    fn next_and_previous_pick_boundaries() {
        let (mut core, registry, _plugins) = bare();
        run(&mut core, &registry, "karaoke_next_boundary");
        assert_eq!(picked(&core), Some(0));
        pick(&mut core, &registry, 2, "karaoke_next_boundary");
        assert_eq!(picked(&core), Some(2));
        // no further: stays on the last
        run(&mut core, &registry, "karaoke_next_boundary");
        assert_eq!(picked(&core), Some(2));
        run(&mut core, &registry, "karaoke_previous_boundary");
        assert_eq!(picked(&core), Some(1));
        assert_eq!(text(&core), SONG);
    }

    #[test]
    fn previous_with_nothing_picked_picks_the_last() {
        let (mut core, registry, _plugins) = bare();
        run(&mut core, &registry, "karaoke_previous_boundary");
        assert_eq!(picked(&core), Some(2));
    }

    #[test]
    fn the_pick_belongs_to_its_line() {
        let (mut core, registry, _plugins) = bare();
        run(&mut core, &registry, "karaoke_next_boundary");
        document(&mut core).subs.set_current(Some(1));
        run(&mut core, &registry, "karaoke_next_boundary");
        assert_eq!(flash(&core), Some("No karaoke tags on this line"));
        document(&mut core).subs.set_current(Some(0));
        run(&mut core, &registry, "karaoke_next_boundary");
        assert_eq!(picked(&core), Some(1));
    }

    #[test]
    fn nudging_the_picked_boundary() {
        let cases = [
            (
                "karaoke_shift_boundary 10 --ms",
                1,
                r"{\k21}ど{\b1\k14}こ{\kf18}か{\K22}ら",
            ),
            (
                "karaoke_shift_boundary -10 --ms",
                1,
                r"{\k19}ど{\b1\k16}こ{\kf18}か{\K22}ら",
            ),
            (
                "karaoke_shift_boundary 10 --ms",
                3,
                r"{\k23}ど{\b1\k12}こ{\kf18}か{\K22}ら",
            ),
            // no video: a frame is a centisecond
            (
                "karaoke_shift_boundary 1 --frames",
                1,
                r"{\k21}ど{\b1\k14}こ{\kf18}か{\K22}ら",
            ),
            (
                "karaoke_shift_boundary -1 --frames",
                1,
                r"{\k19}ど{\b1\k16}こ{\kf18}か{\K22}ら",
            ),
        ];
        for (line, count, expected) in cases {
            let (mut core, registry, _plugins) = bare();
            run(&mut core, &registry, "karaoke_next_boundary");
            let words: Vec<&str> = line.split(' ').skip(1).collect();
            let id = registry.resolve("karaoke_shift_boundary").unwrap();
            cmd::run(&mut core, &registry, id, Some(count), Argv::Strs(&words)).unwrap();
            assert_eq!(text(&core), expected, "{line} x{count}");
        }
    }

    #[test]
    fn nudging_by_frames_goes_to_the_next_frame() {
        // frames every 250 ms: the boundary at 10200 goes to 10250 or 10000
        let cases = [
            (1, r"{\k25}ど{\b1\k10}こ{\kf18}か{\K22}ら"),
            (-1, r"{\k0}ど{\b1\k35}こ{\kf18}か{\K22}ら"),
        ];
        for (delta, expected) in cases {
            let (mut m, _plugins) = on_video(0);
            m.ex("karaoke_next_boundary");
            m.ex(&format!("karaoke_shift_boundary {delta} --frames"));
            assert_eq!(text(&m.core), expected, "{delta}");
        }
    }

    #[test]
    fn a_nudge_is_one_undo_step() {
        let (mut core, registry, _plugins) = bare();
        run(&mut core, &registry, "karaoke_next_boundary");
        run(&mut core, &registry, "karaoke_shift_boundary 10 --ms");
        run(&mut core, &registry, "karaoke_shift_boundary 10 --ms");
        assert!(text(&core).starts_with(r"{\k22}"));
        run(&mut core, &registry, "undo");
        assert!(text(&core).starts_with(r"{\k21}"));
        run(&mut core, &registry, "undo");
        assert_eq!(text(&core), SONG);
    }

    #[test]
    fn set_boundary_moves_the_picked_boundary_to_the_playhead() {
        let (mut m, _plugins) = on_video(10400);
        m.ex("karaoke_next_boundary");
        m.ex("karaoke_next_boundary");
        assert!(m.core.editor.services.media.seek(10400, true));
        m.ex("karaoke_set_boundary");
        assert_eq!(text(&m.core), r"{\k20}ど{\b1\k20}こ{\kf13}か{\K22}ら");
    }

    #[test]
    fn set_boundary_takes_a_boundary_and_pts() {
        let (mut core, registry, _plugins) = bare();
        run(
            &mut core,
            &registry,
            "karaoke_set_boundary --boundary 3 --pts 10700ms",
        );
        assert_eq!(text(&core), r"{\k20}ど{\b1\k15}こ{\kf35}か{\K5}ら");
        assert_eq!(picked(&core), Some(2));
        run(
            &mut core,
            &registry,
            "karaoke_set_boundary --boundary=4 --pts 10700ms",
        );
        assert_eq!(flash(&core), Some("No karaoke boundary 4"));
    }

    #[test]
    fn nudging_with_nothing_picked_takes_the_nearest_boundary() {
        let cases = [
            (9000, 0, r"{\k21}ど{\b1\k14}こ{\kf18}か{\K22}ら"),
            (10300, 1, r"{\k20}ど{\b1\k16}こ{\kf17}か{\K22}ら"),
            (10600, 2, r"{\k20}ど{\b1\k15}こ{\kf19}か{\K21}ら"),
        ];
        for (pts, boundary, expected) in cases {
            let (mut m, _plugins) = on_video(pts);
            m.ex("karaoke_shift_boundary 10 --ms");
            assert_eq!(text(&m.core), expected, "{pts}");
            assert_eq!(picked(&m.core), Some(boundary), "{pts}");
        }
    }

    #[test]
    fn the_nearest_boundary_stays_picked() {
        let (mut m, _plugins) = on_video(10300);
        m.ex("karaoke_shift_boundary 10 --ms");
        // nearer boundary 0 now, but the pick holds
        assert!(m.core.editor.services.media.seek(10000, true));
        m.ex("karaoke_shift_boundary 10 --ms");
        assert_eq!(text(&m.core), r"{\k20}ど{\b1\k17}こ{\kf16}か{\K22}ら");
        assert_eq!(picked(&m.core), Some(1));
    }

    #[test]
    fn a_pick_on_another_line_gives_way_to_the_nearest() {
        let (mut m, _plugins) = on_video(10600);
        document(&mut m.core).subs.push(song());
        m.ex("karaoke_next_boundary"); // boundary 0 of line 0
        document(&mut m.core).subs.set_current(Some(1));
        assert!(m.core.editor.services.media.seek(10600, true));
        m.ex("karaoke_set_boundary");
        assert_eq!(picked(&m.core), Some(2));
    }

    #[test]
    fn set_boundary_with_nothing_picked_moves_the_nearest_boundary() {
        let (mut m, _plugins) = on_video(10400);
        m.ex("karaoke_set_boundary");
        assert_eq!(text(&m.core), r"{\k20}ど{\b1\k20}こ{\kf13}か{\K22}ら");
        assert_eq!(picked(&m.core), Some(1));
    }

    #[test]
    fn what_the_boundary_commands_say_when_they_cannot_work() {
        // (line made current, its text, command, message)
        let cases = [
            (
                0,
                SONG,
                "karaoke_shift_boundary 10 --ms",
                "No karaoke boundary picked",
            ),
            (
                1,
                "plain",
                "karaoke_shift_boundary 10 --ms",
                "No karaoke tags on this line",
            ),
            (
                1,
                r"{\k100}ら",
                "karaoke_set_boundary",
                "No karaoke boundary on this line",
            ),
            (
                0,
                SONG,
                "karaoke_split_syllable",
                "No karaoke syllable at the playhead",
            ),
            (1, "plain", "karaoke_join_syllable", "No karaoke syllables"),
        ];
        for (index, line_text, command, message) in cases {
            let (mut core, registry, _plugins) = bare();
            let subs = &mut document(&mut core).subs;
            subs.line_mut(index).text = line_text.to_owned();
            subs.set_current(Some(index));
            run(&mut core, &registry, command);
            assert_eq!(texts(&core)[index], line_text, "{command}");
            assert_eq!(flash(&core), Some(message), "{command}");
        }
    }

    #[test]
    fn splitting_a_syllable_at_the_playhead() {
        let (mut m, _plugins) = on_video(10400);
        m.ex("karaoke_split_syllable");
        assert_eq!(text(&m.core), r"{\k20}ど{\b1\k15}こ{\kf5}か{\kf13}{\K22}ら");
        assert_eq!(picked(&m.core), Some(2));
    }

    #[test]
    fn splitting_off_a_syllable_changes_nothing() {
        for pts in [9000, 10200, 10800] {
            let (mut m, _plugins) = on_video(pts);
            m.ex("karaoke_split_syllable");
            assert_eq!(text(&m.core), SONG, "{pts}");
            assert!(flash(&m.core).is_some(), "{pts}");
        }
    }

    #[test]
    fn joining_the_syllable_after_the_picked_boundary() {
        let (mut core, registry, _plugins) = bare();
        run(&mut core, &registry, "karaoke_next_boundary");
        run(&mut core, &registry, "karaoke_join_syllable");
        assert_eq!(text(&core), r"{\k20}ど{\b1\k33}こか{\K22}ら");
        assert_eq!(picked(&core), Some(0));
        run(&mut core, &registry, "undo");
        assert_eq!(text(&core), SONG);
    }

    #[test]
    fn joining_without_a_pick_takes_the_syllable_at_the_playhead() {
        let (mut m, _plugins) = on_video(10100);
        m.ex("karaoke_join_syllable");
        assert_eq!(text(&m.core), r"{\k35}ど{\b1}こ{\kf18}か{\K22}ら");

        let (mut m, _plugins) = on_video(10600);
        m.ex("karaoke_join_syllable");
        assert_eq!(flash(&m.core), Some("No karaoke syllable after it to join"));
        assert_eq!(text(&m.core), SONG);
    }

    #[test]
    fn what_the_waveform_pane_invokes_does_what_the_ex_line_does() {
        // the boundary is 1-based, the pts a time
        let (mut core, registry, _plugins) = bare();
        Invoke::KaraokeSetBoundary {
            boundary: 3,
            pts: 10700,
        }
        .run(&mut core, &registry)
        .unwrap();
        assert_eq!(text(&core), r"{\k20}ど{\b1\k15}こ{\kf35}か{\K5}ら");
        assert_eq!(picked(&core), Some(2));
        let invoked = Invoke::KaraokeSetBoundary {
            boundary: 4,
            pts: 10700,
        }
        .run(&mut core, &registry);
        assert_eq!(invoked.unwrap_err().to_string(), "No karaoke boundary 4");

        // with no video both fail the same way, and so does a missing syllable
        for (syllable, message) in [(2, "No active video"), (5, "No karaoke syllable 5")] {
            let (mut typed, registry, _plugins) = bare();
            let invoked = Invoke::KaraokePlaySyllable { syllable }.run(&mut typed, &registry);
            let (mut line, registry, _plugins) = bare();
            let ex_line = format!("karaoke_play_syllable {syllable}");
            let executed = ex::execute(&mut line, &registry, &ex_line);
            assert_eq!(invoked.unwrap_err().to_string(), message);
            assert_eq!(executed.unwrap_err().to_string(), message);
            assert_eq!(typed.editor.flash, line.editor.flash);
        }

        // on a video, it plays the syllable's range
        let (mut m, _plugins) = on_video(0);
        Invoke::KaraokePlaySyllable { syllable: 2 }
            .run(&mut m.core, &m.registry)
            .unwrap();
        let playback = &m.core.editor.services.media.playback;
        assert_eq!(playback.active_range_end_ms(), Some(10350));
        assert!(!playback.paused());
    }

    #[test]
    fn playing_a_syllable_needs_one_and_a_video() {
        let (mut core, registry, _plugins) = bare();
        run(&mut core, &registry, "karaoke_play_syllable 5");
        assert_eq!(flash(&core), Some("No karaoke syllable 5"));
        run(&mut core, &registry, "karaoke_play_syllable 2");
        assert_eq!(flash(&core), Some("No active video"));
    }

    #[test]
    fn a_neutral_line_is_timed_in_its_neutral_text() {
        let document = moosub_core::bsub_format::parse_bsub(NEUTRAL_BSUB, None).unwrap();
        let (mut core, registry, _plugins) = bare();
        core.documents.close(0).unwrap();
        core.open(document);
        run(&mut core, &registry, "karaoke_next_boundary");
        run(&mut core, &registry, "karaoke_shift_boundary 10 --ms");
        let subs = &self::document(&mut core).subs;
        assert_eq!(
            text_of(subs.line(0), NEUTRAL),
            r"{\k21}ど{\b1\k14}こ{\kf18}か{\K22}ら"
        );
        assert_eq!(text_of(subs.line(0), "en"), "Where from");
    }

    const NEUTRAL_BSUB: &str = "[Script Info]
Languages: ja, en
Editing: ja

[Events]

0:00:10.000 0:00:10.750 Karaoke | [karaoke]
  all: {\\k20}ど{\\b1\\k15}こ{\\kf18}か{\\K22}ら
  en: Where from
";

    #[test]
    fn shift_boundary_needs_one_unit() {
        let (mut core, registry, _plugins) = bare();
        for line in [
            "karaoke_shift_boundary 10",
            "karaoke_shift_boundary 10 --ms --frames",
            "karaoke_shift_boundary x --ms",
        ] {
            assert!(ex::execute(&mut core, &registry, line).is_err(), "{line}");
        }
    }

    #[test]
    fn picking_a_boundary_seeks_to_it_paused() {
        let (mut m, _plugins) = on_video(0);
        m.ex("karaoke_next_boundary");
        m.ex("karaoke_next_boundary");
        let media = &m.core.editor.services.media;
        assert_eq!(media.position_ms(), Some(10350));
        assert!(media.playback.paused());
    }

    #[test]
    fn play_boundary_plays_around_the_nearest_boundary() {
        let (mut m, _plugins) = on_video(10500);
        m.ex("karaoke_play_boundary");
        assert_eq!(picked(&m.core), Some(2));
        let playback = &m.core.editor.services.media.playback;
        assert_eq!(playback.active_range_end_ms(), Some(11030));
        assert!(!playback.paused());
    }

    #[test]
    fn a_nudge_previews_the_moved_boundary() {
        let (mut m, _plugins) = on_video(0);
        m.ex("karaoke_next_boundary");
        m.ex("karaoke_shift_boundary 30 --ms");
        let playback = &m.core.editor.services.media.playback;
        assert_eq!(playback.active_range_end_ms(), Some(10730));
        assert_eq!(playback.restore_ms(), Some(10200));
    }
}

/// The commands that go to a counted line and move the selection's ends.
mod selection_ends {
    use super::*;

    fn current(core: &mut Core) -> Option<usize> {
        document(core).subs.current_sub()
    }

    fn selected(core: &mut Core) -> Option<Vec<usize>> {
        let selection = document(core).subs.selection.as_ref()?;
        Some(selection.ordered_indices().to_vec())
    }

    #[test]
    fn goto_counted_subtitle_goes_to_the_count() {
        let (mut core, registry, _plugins) = setup(&["a", "b", "c", "d", "e"]);
        let id = registry.resolve("goto_counted_subtitle").unwrap();
        cmd::run(&mut core, &registry, id, None, Argv::NONE).unwrap();
        assert_eq!(current(&mut core), Some(0));
        cmd::run(&mut core, &registry, id, Some(4), Argv::NONE).unwrap();
        assert_eq!(current(&mut core), Some(3));
    }

    #[test]
    fn swap_selection_ends_moves_to_the_other_end() {
        let (mut core, registry, _plugins) = setup(&["a", "b", "c", "d", "e"]);
        run(&mut core, &registry, "swap_selection_ends");
        assert_eq!(current(&mut core), Some(0));
        document(&mut core).subs.selection = Some(Selection::range(1, 3));
        document(&mut core).subs.set_current(Some(3));
        run(&mut core, &registry, "swap_selection_ends");
        assert_eq!(current(&mut core), Some(1));
        assert_eq!(
            document(&mut core).subs.selection.as_ref().unwrap().active,
            1
        );
    }

    #[test]
    fn toggle_current_selection_toggles_the_current_line() {
        let (mut core, registry, _plugins) = setup(&["a", "b", "c"]);
        document(&mut core).subs.set_current(Some(1));
        run(&mut core, &registry, "toggle_current_selection");
        assert_eq!(selected(&mut core), Some(vec![1]));
        run(&mut core, &registry, "toggle_current_selection");
        assert_eq!(selected(&mut core), None);
    }
}

/// `cycle_actor` and `cycle_style`.
mod cycle {
    use super::*;

    fn subs(core: &mut Core) -> &mut SubsNamespace {
        &mut document(core).subs
    }

    fn with_actors(core: &mut Core, actors: &[&str]) {
        subs(core).set_lines(actors.iter().map(|actor| SubtitleLine {
            actor: (*actor).to_owned(),
            ..SubtitleLine::default()
        }));
        subs(core).set_current(Some(0));
    }

    fn styled(core: &mut Core, defined: &[&str], used: &[&str]) {
        document(core).styles = defined
            .iter()
            .map(|name| AssStyle {
                name: (*name).to_owned(),
                ..AssStyle::default()
            })
            .collect();
        subs(core).set_lines(used.iter().map(|style| SubtitleLine {
            style: (*style).into(),
            ..SubtitleLine::default()
        }));
        subs(core).set_current(Some(0));
    }

    fn flash(core: &Core) -> Option<&str> {
        core.editor.flash.as_deref()
    }

    #[test]
    fn cycle_actor_wraps_through_the_actors_used() {
        let (mut core, registry, _plugins) = setup(&[]);
        with_actors(&mut core, &["Alice", "Bob", ""]);
        subs(&mut core).set_current(Some(2));
        let mut seen = Vec::new();
        for command in [
            "cycle_actor",
            "cycle_actor",
            "cycle_actor",
            "cycle_actor --reverse",
        ] {
            run(&mut core, &registry, command);
            seen.push(subs(&mut core).line(2).actor.clone());
        }
        assert_eq!(seen, ["Bob", "Alice", "Bob", "Alice"]);
        assert_eq!(flash(&core), Some("actor: Alice"));
    }

    #[test]
    fn cycle_style_wraps_through_the_defined_styles() {
        let (mut core, registry, _plugins) = setup(&[]);
        styled(&mut core, &["Default", "Alt"], &["Default"]);
        let mut seen = Vec::new();
        for command in ["cycle_style", "cycle_style", "cycle_style --reverse"] {
            run(&mut core, &registry, command);
            seen.push(subs(&mut core).line(0).style.to_string());
        }
        assert_eq!(seen, ["Alt", "Default", "Alt"]);
    }

    #[test]
    fn cycle_actor_sets_the_whole_selection() {
        let (mut core, registry, _plugins) = setup(&[]);
        with_actors(&mut core, &["Alice", "Bob", ""]);
        for index in [0, 2] {
            subs(&mut core).set_current(Some(index));
            subs(&mut core).toggle_current_in_selection();
        }
        run(&mut core, &registry, "cycle_actor");
        assert_eq!(subs(&mut core).line(0).actor, "Bob");
        assert_eq!(subs(&mut core).line(2).actor, "Bob");
    }

    #[test]
    fn cycle_actor_steps_by_the_count_either_way() {
        for words in [&[][..], &["--reverse"][..]] {
            let (mut core, registry, _plugins) = setup(&[]);
            with_actors(&mut core, &["Alice", "Bob", "Carol", "Dave"]);
            with_count(&mut core, &registry, "cycle_actor", 2, words);
            assert_eq!(subs(&mut core).line(0).actor, "Carol", "{words:?}");
        }
    }

    #[test]
    fn cycle_style_offers_the_most_recent_style_first() {
        let (mut core, registry, _plugins) = setup(&[]);
        let used = ["Sign", "Default", "Alternative", "Default", "Default"];
        styled(&mut core, &["Default", "Sign"], &used);
        subs(&mut core).set_current(Some(4));
        let mut seen = Vec::new();
        for command in ["cycle_style", "cycle_style", "cycle_style --reverse"] {
            run(&mut core, &registry, command);
            seen.push(subs(&mut core).line(4).style.to_string());
        }
        // Alternative is not even defined
        assert_eq!(seen, ["Alternative", "Sign", "Alternative"]);
    }

    #[test]
    fn cycle_actor_starts_from_the_last_actor_above() {
        let (mut core, registry, _plugins) = setup(&[]);
        with_actors(&mut core, &["Alice", "Bob", "Carol", ""]);
        subs(&mut core).set_current(Some(3));
        run(&mut core, &registry, "cycle_actor");
        assert_eq!(subs(&mut core).line(3).actor, "Carol");
    }

    #[test]
    fn cycle_style_goes_round_to_the_lines_own_style() {
        let (mut core, registry, _plugins) = setup(&[]);
        styled(
            &mut core,
            &["Default"],
            &["Sign", "Default", "Alternative", "Default"],
        );
        subs(&mut core).set_current(Some(3));
        let mut seen = Vec::new();
        for _ in 0..3 {
            run(&mut core, &registry, "cycle_style");
            seen.push(subs(&mut core).line(3).style.to_string());
        }
        assert_eq!(seen, ["Alternative", "Sign", "Default"]);
    }

    #[test]
    fn cycle_actor_offers_far_actors_by_use_after_the_nearby_ones() {
        let (mut core, registry, _plugins) = setup(&[]);
        let mut actors = vec!["Carol", "Bob", "Carol"];
        actors.extend([""; 12]);
        actors.extend(["Alice", ""]);
        with_actors(&mut core, &actors);
        let last = actors.len() - 1;
        subs(&mut core).set_current(Some(last));
        let mut seen = Vec::new();
        for _ in 0..3 {
            run(&mut core, &registry, "cycle_actor");
            seen.push(subs(&mut core).line(last).actor.clone());
        }
        assert_eq!(seen, ["Alice", "Carol", "Bob"]);
    }

    #[test]
    fn with_nothing_else_to_offer_it_says_so() {
        let (mut core, registry, _plugins) = setup(&[]);
        with_actors(&mut core, &["Alice", "Alice"]);
        run(&mut core, &registry, "cycle_actor");
        assert_eq!(flash(&core), Some("No other actors"));
    }
}

mod lint {
    use std::rc::Rc;

    use moosub_core::problems::{LineChecker, LineContext, Problem, TextChecker};

    use super::*;

    /// Flags `...`, fixed by `…`.
    struct Ellipsis;

    impl TextChecker for Ellipsis {
        fn check(&self, text: &str, _: &str, found: &mut Vec<Problem>) {
            for (start, _) in text.match_indices("...") {
                found.push(Problem::new(start, start + 3, "bad ellipsis").with_fix("…"));
            }
        }
    }

    /// Says how many scene cuts it was shown.
    struct CutCount;

    impl LineChecker for CutCount {
        fn check(&self, context: &LineContext<'_>, found: &mut Vec<Problem>) {
            let message = format!("{} cuts", context.scene_changes_ms.len());
            found.push(Problem::new(0, 1, message));
        }
    }

    fn machine(lines: &[&str]) -> (Core, Registry, Plugins) {
        let (core, registry, plugins) = setup(lines);
        core.editor
            .services
            .problems
            .borrow_mut()
            .register_text_checker("ellipsis", Rc::new(Ellipsis));
        (core, registry, plugins)
    }

    /// The popup's title and rows.
    fn popup(core: &Core) -> (&str, &[String]) {
        let overlay = core.editor.modal.overlay.as_ref().unwrap();
        (&overlay.title, &overlay.rows)
    }

    #[test]
    fn lint_lists_problems_with_their_lines_and_fixes() {
        let (mut core, registry, _plugins) = machine(&["ok", "ok", "x... y"]);
        run(&mut core, &registry, "lint");
        let (title, rows) = popup(&core);
        assert_eq!(title, "Problems (1)");
        assert_eq!(rows, ["   3  bad ellipsis  [fix]  x... y"]);
    }

    #[test]
    fn lint_shows_the_checkers_the_videos_scene_cuts() {
        let (mut core, registry, _plugins) = machine(&["ok"]);
        core.editor
            .services
            .problems
            .borrow_mut()
            .register_line_checker("cuts", Rc::new(CutCount));
        core.editor.services.media.set_scene_cuts(&[500, 900]);
        run(&mut core, &registry, "lint");
        let (_, rows) = popup(&core);
        assert!(rows.iter().any(|row| row.contains("2 cuts")), "{rows:?}");
    }

    #[test]
    fn lint_without_problems_has_an_empty_row() {
        let (mut core, registry, _plugins) = machine(&["ok"]);
        run(&mut core, &registry, "lint");
        let (title, rows) = popup(&core);
        assert_eq!(title, "Problems (0)");
        assert_eq!(rows, ["no problems"]);
    }

    #[test]
    fn an_excerpt_shows_the_surroundings_and_marks_the_cuts() {
        let text = format!("{}...{}\nz", "a".repeat(30), "b".repeat(30));
        let (mut core, registry, _plugins) = machine(&[&text, "a\nb...", "żółć..."]);
        run(&mut core, &registry, "lint");
        let (_, rows) = popup(&core);
        let shown = rows[0].rsplit("  ").next().unwrap();
        assert!(shown.starts_with('…') && shown.ends_with('…'), "{shown}");
        assert_eq!(shown.chars().count(), 2 + 18 + 3 + 18);
        assert!(rows[1].ends_with("  a⏎b..."), "{}", rows[1]);
        assert!(rows[2].ends_with("  żółć..."), "{}", rows[2]);
    }
}

mod settings {
    use moosub_core::settings::{
        Settings, Value, is_bool_setting, iter_setting_names, needs_restart,
    };

    use super::*;

    fn flash(core: &Core) -> String {
        core.editor.flash.clone().unwrap_or_default()
    }

    #[test]
    fn set_forms() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        run(&mut core, &registry, "set scrolloff=3");
        assert_eq!(
            (core.editor.settings.scrolloff, flash(&core).as_str()),
            (3, "scrolloff=3")
        );
        run(&mut core, &registry, "set scrolloff 4");
        assert_eq!(core.editor.settings.scrolloff, 4);
        run(&mut core, &registry, "set scrolloff&");
        assert_eq!(
            core.editor.settings.scrolloff,
            Settings::default().scrolloff
        );
        let flag = iter_setting_names()
            .find(|name| is_bool_setting(name) == Ok(true) && !needs_restart(name).unwrap())
            .unwrap();
        let value = |core: &Core| core.editor.settings.get_by_name(flag).unwrap();
        run(&mut core, &registry, &format!("set no{flag}"));
        assert_eq!(value(&core), Value::Bool(false));
        run(&mut core, &registry, &format!("set {flag}"));
        assert_eq!(value(&core), Value::Bool(true));
        run(&mut core, &registry, &format!("set inv{flag}"));
        assert_eq!(value(&core), Value::Bool(false));
        run(&mut core, &registry, &format!("set {flag}!"));
        assert_eq!(value(&core), Value::Bool(true));
        run(&mut core, &registry, &format!("set {flag}?"));
        // (and what it is for, when it says)
        assert!(flash(&core).starts_with(&format!("{flag}=True")));
        run(&mut core, &registry, "set scrolloff!");
        assert_eq!(flash(&core), "Not an on/off setting: scrolloff");
        run(&mut core, &registry, "set nosuch=1");
        assert_eq!(flash(&core), "Unknown setting: nosuch");
        run(&mut core, &registry, "set nosuch");
        assert_eq!(flash(&core), "Unknown setting: nosuch");
    }

    #[test]
    fn a_value_a_setting_does_not_take_is_refused_with_its_message() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        run(&mut core, &registry, "set scrolloff=abc");
        let message = flash(&core);
        assert!(
            !message.is_empty() && !message.contains("runtime error"),
            "{message}"
        );
        assert_eq!(
            core.editor.settings.scrolloff,
            Settings::default().scrolloff
        );
    }

    #[test]
    fn unset_resets_and_checks_its_word() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        run(&mut core, &registry, "set scrolloff=9");
        run(&mut core, &registry, "unset scrolloff");
        assert_eq!(
            core.editor.settings.scrolloff,
            Settings::default().scrolloff
        );
        let cases = [
            ("unset", "Usage: unset <setting>"),
            ("unset nosuch", "Unknown setting: nosuch"),
        ];
        for (line, message) in cases {
            run(&mut core, &registry, line);
            assert_eq!(flash(&core), message, "{line}");
        }
    }

    #[test]
    fn set_alone_lists_changed_settings() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        run(&mut core, &registry, "set");
        assert_eq!(flash(&core), "No settings changed from their defaults");
        run(&mut core, &registry, "set scrolloff=7");
        run(&mut core, &registry, "set");
        let overlay = core.editor.modal.overlay.clone().unwrap();
        assert_eq!(overlay.title, "Changed settings");
        assert_eq!(overlay.rows, ["scrolloff=7"]);
        assert_eq!(core.editor.modal.mode, VimMode::Overlay);
        run(&mut core, &registry, "set all");
        assert!(core.editor.modal.overlay.as_ref().unwrap().rows.len() > 10);
    }

    #[test]
    fn set_leaves_the_programs_own_state_out_of_the_changed_ones() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        run(&mut core, &registry, "set waveform_span_ms=5000");
        run(&mut core, &registry, "set ui.window_size=800,600");
        run(&mut core, &registry, "set");
        assert_eq!(flash(&core), "No settings changed from their defaults");
        run(&mut core, &registry, "set waveform_span_ms?");
        assert_eq!(flash(&core), "waveform_span_ms=5000");
    }

    #[test]
    fn set_name_question_mark_says_what_the_setting_is_for() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        run(&mut core, &registry, "set trust_all_scripts?");
        assert!(
            flash(&core).starts_with("trust_all_scripts=False: Run the documents' `[scripts]`"),
            "{}",
            flash(&core)
        );
    }

    #[test]
    fn set_refuses_an_unknown_theme_and_says_when_it_clamped() {
        let (mut core, registry, _plugins) = setup(&["a"]);
        run(&mut core, &registry, "set theme=nope");
        assert_eq!(flash(&core), "Unknown theme: nope");
        assert_ne!(core.editor.settings.theme, "nope");
        run(&mut core, &registry, "set undolevels=0");
        assert_eq!(flash(&core), "undolevels=1 (0 is below its minimum)");
        run(&mut core, &registry, "set undolevels=5");
        assert_eq!(flash(&core), "undolevels=5");
    }

    #[test]
    fn the_setting_names_are_offered_to_complete() {
        let (core, registry, _plugins) = setup(&[]);
        for name in ["set", "unset"] {
            let offered = registry
                .get(name)
                .unwrap()
                .handler
                .arg_candidates(&core.editor);
            assert!(offered.iter().any(|word| word == "scrolloff"), "{name}");
        }
    }
}

/// Runs the hidden `relative` as a key does, with an optional count;
/// the cursor's line afterwards, from 0.
fn relative(
    core: &mut Core,
    registry: &Registry,
    count: Option<u32>,
    delta: &str,
) -> Option<usize> {
    let id = registry.resolve("relative").unwrap();
    cmd::run(core, registry, id, count, Argv::Strs(&[delta])).unwrap();
    core.documents.active().unwrap().document.subs.current_sub()
}

#[test]
fn relative_moves_by_n_times_the_count_clamped() {
    let (mut core, registry, _plugins) = setup(&["a", "b", "c", "d", "e"]);
    assert_eq!(relative(&mut core, &registry, None, "1"), Some(1));
    assert_eq!(relative(&mut core, &registry, Some(2), "1"), Some(3));
    assert_eq!(relative(&mut core, &registry, None, "-1"), Some(2));
    assert_eq!(
        relative(&mut core, &registry, Some(9), "-1"),
        Some(0),
        "clamped at the top"
    );
    assert_eq!(
        relative(&mut core, &registry, Some(9), "1"),
        Some(4),
        "clamped at the end"
    );
}

#[test]
fn relative_without_lines_stays_and_a_motion_records_no_undo_step() {
    let (mut core, registry, _plugins) = setup(&[]);
    assert_eq!(relative(&mut core, &registry, Some(3), "1"), None);
    let (mut core, registry, _plugins) = setup(&["a", "b", "c"]);
    assert_eq!(relative(&mut core, &registry, Some(2), "1"), Some(2));
    assert_eq!(core.documents.active().unwrap().history.undo_len(), 0);
}

#[test]
fn relative_is_hidden_and_refuses_a_word_that_is_no_number() {
    let (mut core, registry, _plugins) = setup(&["a", "b"]);
    assert!(!registry.ex_names().contains(&"relative"));
    let error = check_target(&registry, "relative", &["x".to_owned()]);
    assert!(error.is_err(), "{error:?}");
    assert!(check_target(&registry, "relative", &["-1".to_owned()]).is_ok());
    assert_eq!(relative(&mut core, &registry, None, "1"), Some(1));
}

/// The editor's keys over the commands (the Lua ones too), on the grid's
/// own normal mode: `line 0` .. `line N`.
struct Keys {
    core: Core,
    registry: Registry,
    _plugins: Plugins,
}

impl Keys {
    /// `lines` lines in timing mode, where `d`, `y` and `_` are the line
    /// operators.
    fn new(lines: usize) -> Self {
        let mut keys = Self::merged(lines);
        keys.core.editor.modal.field_edit = None;
        keys.core.editor.modal.mode = VimMode::Timing;
        keys
    }

    /// `lines` lines in the merged normal mode the editor starts in.
    fn merged(lines: usize) -> Self {
        let texts: Vec<String> = (0..lines).map(|i| format!("line {i}")).collect();
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        let (mut core, registry, plugins) = setup(&texts);
        let mut keymap = Keymap::new();
        let warnings =
            load_keymap_overlay(&mut keymap, BUNDLED_BINDINGS, "bindings.txt", &registry);
        assert_eq!(warnings, Vec::<String>::new());
        core.editor.keymap = Arc::new(keymap);
        core.sync_merged_edit();
        Self {
            core,
            registry,
            _plugins: plugins,
        }
    }

    /// Types `keys`, one token per space-separated word.
    fn press(&mut self, keys: &str) {
        for key in keys.split(' ') {
            dispatch_key(&mut self.core, &self.registry, key).unwrap();
        }
    }

    fn current(&self) -> Option<usize> {
        self.core
            .documents
            .active()
            .unwrap()
            .document
            .subs
            .current_sub()
    }
}

#[test]
fn ctrl_w_resizes_the_panes_in_normal_and_timing_mode() {
    for mut keys in [Keys::merged(2), Keys::new(2)] {
        keys.press("<c-w> + <c-w> + <c-w> - 3 <c-w> <gt> <c-w> <lt>");
        assert_eq!(
            keys.core.editor.pane_resize_requested,
            PaneResize { media: 1, video: 2 }
        );
    }
}

#[test]
fn j_and_k_move_by_the_count() {
    let mut keys = Keys::new(8);
    keys.press("j");
    assert_eq!(keys.current(), Some(1));
    keys.press("3 j");
    assert_eq!(keys.current(), Some(4));
    keys.press("2 k");
    assert_eq!(keys.current(), Some(2));
    keys.press("9 k");
    assert_eq!(keys.current(), Some(0));
}

#[test]
fn an_operator_takes_the_lua_motion_and_both_counts() {
    let mut keys = Keys::new(8);
    keys.press("d j");
    assert_eq!(texts(&keys.core)[..2], ["line 2", "line 3"]);
    // 2d2j: four lines further, five lines gone
    keys.press("2 d 2 j");
    assert_eq!(texts(&keys.core), ["line 7"]);
}

#[test]
fn dd_deletes_count_lines_from_the_current_one() {
    let mut keys = Keys::new(6);
    keys.press("j 2 d d");
    assert_eq!(texts(&keys.core), ["line 0", "line 3", "line 4", "line 5"]);
    assert_eq!(keys.core.editor.modal.mode, VimMode::Timing);
    keys.press("u");
    assert_eq!(texts(&keys.core).len(), 6);
}

#[test]
fn escape_drops_a_pending_operator_then_leaves_visual_mode() {
    let mut keys = Keys::new(4);
    keys.press("d");
    assert_eq!(keys.core.editor.modal.mode, VimMode::OpPending);
    keys.press("<esc>");
    assert_eq!(keys.core.editor.modal.mode, VimMode::Timing);
    keys.press("j");
    assert_eq!((keys.current(), texts(&keys.core).len()), (Some(1), 4));
    let mut keys = Keys::merged(4);
    keys.press("V 2 <esc>");
    // the first <esc> drops the count, the second leaves the mode
    assert_eq!(keys.core.editor.modal.mode, VimMode::Visual);
    keys.press("<esc>");
    assert_eq!(keys.core.editor.modal.mode, VimMode::TextNormal);
}

#[test]
fn an_unbound_key_in_op_pending_cancels_the_operator() {
    let mut keys = Keys::new(4);
    keys.press("d Z j");
    assert_eq!(texts(&keys.core).len(), 4);
}

#[test]
fn v_d_deletes_the_selected_subs_and_leaves_visual_mode() {
    let mut keys = Keys::new(6);
    keys.press("j v j d");
    assert_eq!(texts(&keys.core), ["line 0", "line 3", "line 4", "line 5"]);
    assert_eq!(keys.core.editor.modal.mode, VimMode::TextNormal);
    assert_eq!(keys.current(), Some(1));
    keys.press("u");
    assert_eq!(texts(&keys.core).len(), 6);
}

#[test]
fn a_delete_of_a_non_contiguous_selection_is_one_undo_step() {
    let mut keys = Keys::new(6);
    document(&mut keys.core).subs.selection = Some(Selection::with_indices(0, 4, [0, 4]));
    keys.core.editor.set_mode(VimMode::Visual);
    keys.press("d");
    assert_eq!(texts(&keys.core), ["line 1", "line 2", "line 3", "line 5"]);
    keys.press("u");
    assert_eq!(texts(&keys.core).len(), 6);
}

#[test]
fn yank_copies_the_lines_flashes_and_leaves_visual_mode() {
    let mut keys = Keys::new(5);
    keys.press("y y");
    assert_eq!(keys.core.editor.flash.as_deref(), Some("yanked 1 sub"));
    assert_eq!(texts(&keys.core).len(), 5);
    keys.press("j v j y");
    assert_eq!(keys.core.editor.flash.as_deref(), Some("yanked 2 subs"));
    assert_eq!(keys.core.editor.modal.mode, VimMode::TextNormal);
    // the cursor goes to the first yanked line, as in vim
    assert_eq!(keys.current(), Some(1));
    let lines = keys.core.editor.registers.unnamed().lines().unwrap();
    let yanked: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(yanked, ["line 1", "line 2"]);
}

fn held(keys: &Keys, name: char) -> (String, usize) {
    let register = keys
        .core
        .editor
        .registers
        .get(RegisterName::from_char(name).unwrap());
    (
        register.text().to_owned(),
        register.lines().map_or(0, <[_]>::len),
    )
}

#[test]
fn a_typed_register_names_where_yank_and_delete_put_the_lines() {
    let cases = [
        // (keys, register, what it holds, lines left)
        ("\" a y y", 'a', "line 0", 5),
        ("\" a 2 y y", 'a', "line 0\nline 1", 5),
        ("2 \" a y y", 'a', "line 0\nline 1", 5),
        ("\" a y 2 j", 'a', "line 0\nline 1\nline 2", 5),
        ("\" a d d", 'a', "line 0", 4),
        ("2 \" a d d", 'a', "line 0\nline 1", 3),
        ("\" a d G", 'a', "line 0\nline 1\nline 2\nline 3\nline 4", 0),
    ];
    for (typed, name, text, left) in cases {
        let mut keys = Keys::new(5);
        keys.press(typed);
        assert_eq!(held(&keys, name).0, text, "{typed}");
        assert_eq!(texts(&keys.core).len(), left, "{typed}");
    }
}

#[test]
fn dd_sets_the_unnamed_register_and_yy_sets_both() {
    let mut keys = Keys::new(4);
    keys.press("d d");
    assert_eq!(held(&keys, '"'), ("line 0".to_owned(), 1));
    assert_eq!(held(&keys, '0'), (String::new(), 0));
    keys.press("y y");
    assert_eq!(held(&keys, '"'), ("line 1".to_owned(), 1));
    assert_eq!(held(&keys, '0'), ("line 1".to_owned(), 1));
    keys.press("\" b d d");
    assert_eq!(held(&keys, '"'), ("line 1".to_owned(), 1));
    assert_eq!(
        held(&keys, '0'),
        ("line 1".to_owned(), 1),
        "a delete leaves 0"
    );
    keys.press("j \" B d d");
    assert_eq!(held(&keys, 'b').0, "line 1\nline 3");
}

#[test]
fn deleted_subs_are_put_back_by_p() {
    let mut keys = Keys::merged(4);
    keys.press("V j d");
    assert_eq!(texts(&keys.core), ["line 2", "line 3"]);
    assert_eq!(held(&keys, '"').1, 2);
    keys.press("p");
    assert_eq!(texts(&keys.core), ["line 2", "line 0", "line 1", "line 3"]);
}

#[test]
fn sub_delete_and_sub_yank_take_no_words() {
    let mut keys = Keys::new(3);
    for line in ["d foo", "y foo"] {
        let result = ex::execute(&mut keys.core, &keys.registry, line);
        assert!(result.is_err(), "{line}");
    }
    assert_eq!(texts(&keys.core).len(), 3);
}

mod merge {
    use std::sync::Arc;

    use moosub_core::ass::DumpOptions;
    use moosub_core::disk_sync::{DiskSync, Taken, Viewer};
    use moosub_core::document::languages::arrange;
    use moosub_core::document::{Document, Selection, SubsNamespace, SubtitleLine};
    use moosub_core::includes::IncludeCache;
    use moosub_core::state::VimMode;
    use moosub_core::subtitle_files::{load_subtitles, save_subtitles};

    use super::{Keys, document, texts};

    fn timed(text: &str, start: i64, end: i64) -> SubtitleLine {
        SubtitleLine {
            start_time_ms: start,
            end_time_ms: end,
            ..SubtitleLine::with_text(text)
        }
    }

    fn merging(current: usize) -> Keys {
        let mut keys = Keys::new(1);
        let subs = &mut document(&mut keys.core).subs;
        *subs = SubsNamespace::new(vec![
            timed("a", 0, 1000),
            timed("b", 1000, 2000),
            timed("\nc\n", 2500, 3000),
            timed("", 3000, 3500),
            timed("e", 4000, 5000),
        ]);
        subs.set_current(Some(current));
        keys
    }

    fn times(keys: &mut Keys) -> Vec<(i64, i64)> {
        let subs = &document(&mut keys.core).subs;
        subs.iter()
            .map(|line| (line.start_time_ms, line.end_time_ms))
            .collect()
    }

    #[test]
    fn merging_joins_the_lines_a_motion_covers() {
        // (current, keys, texts, times)
        type Case = (
            usize,
            &'static str,
            &'static [&'static str],
            &'static [(i64, i64)],
        );
        let cases: [Case; 5] = [
            (
                0,
                "_ _",
                &["a\nb", "\nc\n", "", "e"],
                &[(0, 2000), (2500, 3000), (3000, 3500), (4000, 5000)],
            ),
            // doubled merges the next line only, whatever the count
            (
                0,
                "3 _ _",
                &["a\nb", "\nc\n", "", "e"],
                &[(0, 2000), (2500, 3000), (3000, 3500), (4000, 5000)],
            ),
            (
                1,
                "_ 2 j",
                &["a", "b\nc", "e"],
                &[(0, 1000), (1000, 3500), (4000, 5000)],
            ),
            (
                3,
                "_ k",
                &["a", "b", "c", "e"],
                &[(0, 1000), (1000, 2000), (2500, 3500), (4000, 5000)],
            ),
            // the last line has no next one to merge with
            (
                4,
                "_ _",
                &["a", "b", "\nc\n", "", "e"],
                &[
                    (0, 1000),
                    (1000, 2000),
                    (2500, 3000),
                    (3000, 3500),
                    (4000, 5000),
                ],
            ),
        ];
        for (current, typed, expected_texts, expected_times) in cases {
            let mut keys = merging(current);
            keys.press(typed);
            assert_eq!(texts(&keys.core), expected_texts, "{typed} from {current}");
            assert_eq!(times(&mut keys), expected_times, "{typed} from {current}");
            assert_eq!(keys.core.editor.modal.mode, VimMode::Timing);
        }
    }

    #[test]
    fn a_merge_lands_on_the_merged_line_as_one_undo_step() {
        let mut keys = merging(3);
        document(&mut keys.core).subs.selection = Some(Selection::range(3, 4));
        keys.press("_ G");
        assert_eq!(texts(&keys.core), ["a", "b", "\nc\n", "e"]);
        assert_eq!(keys.current(), Some(3));
        assert_eq!(document(&mut keys.core).subs.selection, None);
        let open = keys.core.documents.active().unwrap();
        assert_eq!(open.history.undo_len(), 1);
    }

    #[test]
    fn a_doubled_merge_ignores_a_selection() {
        let mut keys = merging(0);
        document(&mut keys.core).subs.selection = Some(Selection::range(2, 4));
        keys.press("_ _");
        assert_eq!(texts(&keys.core), ["a\nb", "\nc\n", "", "e"]);
        assert_eq!(document(&mut keys.core).subs.selection, None);
    }

    #[test]
    fn visual_merge_joins_the_selection() {
        let mut keys = merging(0);
        keys.press("v 2 j _");
        assert_eq!(texts(&keys.core), ["a\nb\nc", "", "e"]);
        assert_eq!(
            keys.core.editor.flash.as_deref(),
            Some("merged 3 lines, rows joined by \\N")
        );
        assert_eq!(keys.current(), Some(0));
        // visual_apply reopens the field editor, as for any operator
        assert_eq!(keys.core.editor.modal.mode, VimMode::TextNormal);
    }

    #[test]
    fn merging_keeps_the_first_lines_note_in_a_new_line() {
        let mut keys = merging(0);
        let subs = &mut document(&mut keys.core).subs;
        subs.line_mut(0).note = "first".into();
        subs.line_mut(1).note = "second".into();
        let id = subs.line(0).id;
        keys.press("_ _");
        let line = document(&mut keys.core).subs.line(0);
        assert_eq!((line.text.as_str(), line.note.as_str()), ("a\nb", "first"));
        assert_ne!(line.id, id);
    }

    #[test]
    fn merging_stacks_every_language_a_row_each() {
        let view = Arc::new(("en".to_owned(), "ja".to_owned()));
        let line = |pairs: &[(&str, &str)]| {
            let mut line = SubtitleLine::default();
            let contents = pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect();
            arrange(&mut line, &view, contents);
            line
        };
        let mut keys = merging(0);
        let open = document(&mut keys.core);
        open.languages = vec!["ja".into(), "pl".into(), "en".into()];
        open.view = Some(Arc::clone(&view));
        open.subs = SubsNamespace::new(vec![
            line(&[("en", "one"), ("ja", "ichi"), ("pl", "\njeden")]),
            line(&[("en", "two"), ("ja", "ni"), ("pl", "dwa\n")]),
        ]);
        open.subs.set_current(Some(0));
        keys.press("_ _");
        let merged = document(&mut keys.core).subs.line(0);
        assert_eq!(
            (merged.text.as_str(), merged.note.as_str()),
            ("one\ntwo", "ichi\nni")
        );
        assert_eq!(merged.texts, [("pl".to_owned(), "jeden\ndwa".to_owned())]);
    }

    #[test]
    fn a_disk_conflict_on_the_first_line_does_not_land_on_the_merged_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("subs.ass");
        let save = |document: &Document| {
            let options = DumpOptions::default();
            save_subtitles(document, &path, &mut IncludeCache::new(), options).unwrap();
        };
        let mut keys = Keys::new(3);
        let open = keys.core.documents.active_mut().unwrap();
        open.document.source_path = Some(path.clone());
        save(&open.document);
        open.document = load_subtitles(&path).unwrap();
        open.sync = DiskSync::open(&open.document, &mut open.history);
        // the first line changes here and on disk
        open.history.dispatch(&mut open.document, None, |document| {
            document.subs.line_mut(0).text = "mine".into();
        });
        let mut theirs = load_subtitles(&path).unwrap();
        theirs.subs.line_mut(0).text = "theirs".into();
        save(&theirs);
        let (document, history) = (&mut open.document, &mut open.history);
        open.sync.check(document, history, Viewer::background());
        assert_eq!(open.sync.conflict_count(), 1);
        document.subs.set_current(Some(0));
        keys.press("_ _");
        let open = keys.core.documents.active_mut().unwrap();
        let taken = open
            .sync
            .take_conflict(&mut open.document, &mut open.history, 0);
        assert_eq!(taken, Taken::LineGone);
        assert_eq!(texts(&keys.core), ["mine\nline 1", "line 2"]);
    }
}

// normal mode's <c--> <c-=> <c-0> zoom the spectrogram as timing mode's
// do, over the `any` window zoom, which the other modes keep
#[test]
fn ctrl_minus_zooms_the_waveform_in_normal_mode_and_the_window_elsewhere() {
    let mut keys = Keys::merged(2);
    let span = keys.core.editor.settings.waveform_span_ms;
    keys.press("<c-->");
    assert_eq!(keys.core.editor.settings.waveform_span_ms, span + 1000);
    keys.press("<c-=> <c-=>");
    assert_eq!(keys.core.editor.settings.waveform_span_ms, span - 1000);
    keys.press("<c-0>");
    assert_eq!(keys.core.editor.settings.waveform_span_ms, span);
    assert!((keys.core.editor.settings.ui.scale - 1.0).abs() < 1e-9);
    keys.press("V <c-->");
    assert_eq!(keys.core.editor.settings.waveform_span_ms, span);
    assert!((keys.core.editor.settings.ui.scale - 0.9).abs() < 1e-9);
}

#[test]
fn marks_jumps_and_changes_list_their_places() {
    let (mut core, registry, _plugins) = setup(&["one", "two", "three"]);
    for (command, empty) in [
        ("marks", "no marks set"),
        ("jumps", "no jumps"),
        ("changes", "no changes"),
    ] {
        run(&mut core, &registry, command);
        assert_eq!(core.editor.flash.as_deref(), Some(empty));
    }
    let ids: Vec<_> = {
        let subs = &core.documents.active().unwrap().document.subs;
        subs.iter().map(|line| line.id).collect()
    };
    let at = |row: usize, column| MarkPos {
        line: ids[row],
        column,
    };
    core.editor.marks.set('b', at(2, 1));
    core.editor.marks.set('a', at(0, 0));
    core.editor.jumps.push(ids[1]);
    core.editor.change_list.push(at(2, 2));
    for (command, title, rows) in [
        (
            "marks",
            "Marks",
            vec!["'a     1   0  one", "'b     3   1  three"],
        ),
        ("jumps", "Jumps", vec!["    2   0  two"]),
        ("changes", "Changes", vec!["    3   2  three"]),
    ] {
        core.editor.modal.overlay = None;
        run(&mut core, &registry, command);
        let overlay = core.editor.modal.overlay.as_ref().unwrap();
        assert_eq!(overlay.title, title);
        assert_eq!(overlay.rows, rows, "{command}");
    }
}
