//! The built-in commands written in Lua, the repo's `commands/*.lua`,
//! run as the editor runs them: loaded with no plugins of the user's.

use std::sync::Arc;

use moosub_core::cmd::{Registry, builtin, ex};
use moosub_core::document::{AssStyle, Document, SubsNamespace, SubtitleLine};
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
            ("fade in 100 -c nope", "unknown color 'nope'"),
            ("fade up 5", "invalid mode 'up' (choose from in, out, both)"),
            ("fade in 1.5", "invalid duration '1.5'"),
            (
                "fade in",
                "expected a mode (in, out or both) and a duration in ms",
            ),
            ("fade in 5 -c", "argument --color: expected one argument"),
        ];
        for (command, message) in cases {
            let (mut core, registry, _plugins) = machine("Red");
            run(&mut core, &registry, command);
            assert_eq!(texts(&core)[0], "line 0", "{command}");
            assert_eq!(core.editor.flash.as_deref(), Some(message), "{command}");
        }
    }
}
