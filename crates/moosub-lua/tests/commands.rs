//! The built-in commands written in Lua, the repo's `commands/*.lua`,
//! run as the editor runs them: loaded with no plugins of the user's.

use std::sync::Arc;

use moosub_core::cmd::{self, Argv, Registry, builtin, ex};
use moosub_core::document::{AssStyle, Document, LineKind, Selection, SubsNamespace, SubtitleLine};
use moosub_core::keymap::{BUNDLED_BINDINGS, check_target};
use moosub_core::session::Core;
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
fn run(core: &mut Core, registry: &Registry, line: &str) {
    if let Err(error) = ex::execute(core, registry, line) {
        core.editor.flash(error.to_string());
    }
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
fn fit_video_asks_the_frontend() {
    let (mut core, registry, _plugins) = setup(&["a"]);
    run(&mut core, &registry, "fit_video");
    assert!(core.editor.fit_video_requested);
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
            ("fade in 100 -c nope", "fade: unknown color 'nope'"),
            (
                "fade up 5",
                "fade: invalid mode 'up' (choose from in, out, both)",
            ),
            ("fade in 1.5", "fade: invalid duration '1.5'"),
            (
                "fade in",
                "fade: expected a mode (in, out or both) and a duration in ms",
            ),
            (
                "fade in 5 -c",
                "fade: argument --color: expected one argument",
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
        Some("toggle_comment: unexpected argument: now")
    );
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
                "actor_rename: needs the old and the new name",
            ),
            ("actor_rename a b c", "actor_rename: unexpected argument: c"),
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

    fn with_count(core: &mut Core, registry: &Registry, name: &str, count: u32, words: &[&str]) {
        let id = registry.resolve(name).unwrap();
        cmd::run(core, registry, id, Some(count), Argv::Strs(words)).unwrap();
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
                "adjust_playback_speed: not a number: fast",
            ),
            (
                "adjust_playback_speed 0x10",
                "adjust_playback_speed: not a number: 0x10",
            ),
            ("adjust_volume", "adjust_volume: expected a delta"),
            ("adjust_volume 1.5", "adjust_volume: not a number: 1.5"),
            ("toggle_mute now", "toggle_mute: unexpected argument: now"),
            ("volume 1 2", "volume: unexpected argument: 2"),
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
            ("speed -inf", "speed=0.10"),
            ("mute", "muted=False"),
            ("mute 1", "muted=True"),
            ("mute --toggle", "muted=False"),
            ("mute --toggle", "muted=True"),
            ("unmute", "muted=False"),
            ("mute 2", "mute: expected 0, 1 or --toggle, got 2"),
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
