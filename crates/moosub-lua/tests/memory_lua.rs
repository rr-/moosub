//! Memory budgets for Lua scripting (round "lua").
//!
//! A cached script is loaded once however many lines call it, and a lint
//! reading its neighbours through `context.lines` costs the same over a
//! 10k-line document as over a 10-line one: nothing copies the lines.
//! Each budget sits a little above the number measured when it was
//! written (noted beside it).

#[path = "../../moosub-core/tests/memory/common.rs"]
mod common;

use moosub_core::ass::{DumpOptions, dump_ass};
use moosub_core::document::{Document, SubsNamespace, SubtitleLine};
use moosub_core::includes::IncludeCache;
use moosub_core::scripting::{TrustStore, runnable_source, set_scripts_source, source_digest};
use moosub_lua::{LintInput, ScriptRunner};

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
