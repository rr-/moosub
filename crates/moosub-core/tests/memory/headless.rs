//! Memory budgets of the headless round: an idle loop turn, and `moosub run
//! FILE -c CMD` on a 10k-line file. Each budget is the value measured (in
//! a comment) plus modest headroom.

use std::fs;
use std::path::PathBuf;

use std::path::Path;

use moosub_core::app_setup::PluginHost;
use moosub_core::cmd::{
    ArgError, Argv, AsOperator, Command, CommandResult, Cx, Operator, ParseArgs, Registry, Span,
    StaticSpec, builtin, ex, no_args,
};
use moosub_core::document::{Document, SubsNamespace, SubtitleLine};
use moosub_core::headless::{Headless, Options};
use moosub_core::session::Core;
use moosub_core::settings::Settings;

use crate::common;

const LINES: usize = 10_000;

/// A file of `LINES` timed lines in a fresh directory; the directory goes
/// when the guard drops.
struct Subtitles(PathBuf);

impl Subtitles {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("moosub-memory-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut core = Core::default();
        let mut document = Document::new();
        document.subs = SubsNamespace::new(
            (0..LINES)
                .map(|i| SubtitleLine {
                    start_time_ms: i64::try_from(i).unwrap() * 2000,
                    end_time_ms: i64::try_from(i).unwrap() * 2000 + 1500,
                    ..SubtitleLine::with_text(&format!("line {i} of the episode"))
                })
                .collect(),
        );
        core.open(document);
        let mut registry = Registry::new();
        builtin::register(&mut registry).unwrap();
        let write = format!("w {}", dir.join("subs.ass").display());
        ex::execute(&mut core, &registry, &write).unwrap();
        Self(dir)
    }

    fn path(&self) -> PathBuf {
        self.0.join("subs.ass")
    }

    fn bytes(&self) -> usize {
        usize::try_from(fs::metadata(self.path()).unwrap().len()).unwrap()
    }
}

impl Drop for Subtitles {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What `sub_delete` (Lua, so not in the built-in registry) does with a
/// range: the lines from the cursor to its end go.
#[derive(Default)]
struct SubDelete;

impl Command for SubDelete {
    const SPEC: StaticSpec = StaticSpec::named("sub_delete")
        .about("delete the lines")
        .aliases(&["d"]);
    type Kind = AsOperator;
}

impl ParseArgs for SubDelete {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl Operator for SubDelete {
    fn run(&self, cx: &mut Cx<'_>, span: Span, _: Option<u32>, (): ()) -> CommandResult {
        let (document, ..) = cx.parts();
        let subs = &mut document.unwrap().subs;
        let Some(current) = subs.current_sub() else {
            return Ok(());
        };
        let Span::To(target) = span else {
            return Ok(());
        };
        let target = subs.clamp_index(target);
        subs.delete_indices(current.min(target)..=current.max(target));
        Ok(())
    }
}

struct Plugins;

impl PluginHost for Plugins {
    fn load(&mut self, _: Option<&Path>, _: &mut Core, registry: &mut Registry) -> Vec<String> {
        registry.add::<SubDelete>().unwrap();
        Vec::new()
    }
}

fn open(subtitles: &Subtitles) -> Headless {
    Headless::open(
        &[subtitles.path()],
        Options {
            settings: Some(Settings::default()),
            plugins: Some(Box::leak(Box::new(Plugins))),
            ..Options::default()
        },
    )
    .unwrap()
}

#[test]
fn an_idle_loop_turn_allocates_nothing() {
    let subtitles = Subtitles::new("idle");
    let mut bsub = open(&subtitles);
    bsub.run("1", true, None).unwrap();
    // warm: the first pump delivers the opening's events
    bsub.session.pump().unwrap();

    let (topics, usage) = common::measure(|| {
        let mut topics = bsub.session.pump().unwrap();
        for _ in 0..100 {
            topics |= bsub.session.pump().unwrap();
        }
        topics
    });

    eprintln!("idle pump x101: {usage:?}");
    assert!(topics.is_empty(), "{topics:?}");
    // measured: nothing, 0 B
    assert_eq!(usage.allocations, 0, "{usage:?}");
}

#[test]
fn a_run_on_a_long_file_stays_in_proportion_to_it() {
    let subtitles = Subtitles::new("run");
    let bytes = subtitles.bytes();

    let ((), usage) = common::measure(|| {
        let mut bsub = open(&subtitles);
        bsub.run("%s/episode/show/", true, None).unwrap();
        bsub.run("w", true, None).unwrap();
    });

    eprintln!("open, %s and w on {LINES} lines ({bytes} B): {usage:?}");
    // measured: 141119 allocations (14 a line), peak 11.6 MB for a 749 KB
    // file (15.5 times), nothing retained: the parsed document, its undo
    // steps and the text written, each in proportion to the file
    assert!(usage.allocations <= LINES * 16, "{usage:?}");
    assert!(usage.peak <= bytes * 18, "{usage:?}");
    assert_eq!(usage.retained, 0, "{usage:?}");
}

#[test]
fn a_one_line_command_copies_pointers_not_lines() {
    let subtitles = Subtitles::new("one");
    let mut bsub = open(&subtitles);
    bsub.run("1", true, None).unwrap();

    let (messages, usage) = common::measure(|| bsub.run("5000d", true, None).unwrap());

    eprintln!("5000d on {LINES} lines: {usage:?}");
    assert_eq!(messages, Vec::<String>::new());
    // measured: 11 allocations, peak 81 KB, 81 KB retained: the undo step
    // keeps the old line list, a pointer a line, not the lines
    assert!(usage.allocations <= 16, "{usage:?}");
    assert!(usage.peak <= LINES * 9, "{usage:?}");
}
