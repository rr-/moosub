//! `moosub run ROOT --bench-postprocess CASES --cache DIR
//! [--scripts-override FILE]`:
//! the moosub side of `scripts/parity/` (hidden from `--help`).
//!
//! Runs each case of CASES (see `scripts/parity/py_run.py` for the
//! format) on the documents under ROOT and prints one JSON object a case,
//! the same `py_run.py` prints, for `scripts/parity/compare.py`:
//!
//! - `FILE:LINE LANGUAGE`: the events the postprocess of the event the
//!   file's line LINE is in becomes, exported in LANGUAGE, run cold (no
//!   cache: `DIR/moosub_run` emptied) then warm (only the
//!   postprocess results deleted), each with a new runner;
//! - `FILE lint`: what the document's `lint` finds in each of its lines,
//!   cold (a new runner) then warm (the same one again).
//!
//! Spans are counted in characters, as Python's are. `--scripts-override`
//! runs FILE in place of every document's own scripts. The scripts run
//! trusted; documents are only read. The only cache emptied is the
//! bench's own `DIR/moosub_run`, never the user's, as `py_run.py` keeps
//! to its `DIR/py_run`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use moosub_core::document::{Document, SubtitleLine};
use moosub_core::headless::{self, Headless};
use moosub_core::media::span_frames::{self, SpanFrames};
use moosub_core::problems::checking_language;
use moosub_core::script_cache::{self, ScriptCache};
use moosub_core::scripting::{ScriptHost, TrustStore};
use moosub_ffmpeg::FfmpegSpans;
use moosub_lua::Fonts;
use moosub_lua::runner::{LintInput, LintProblem, ScriptEvent, ScriptRunner};
use moosub_render::fonts;
use serde_json::{Value, json};

/// A line of CASES.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Case {
    text: String,
    file: String,
    /// The file's line (from 1), for a postprocess case.
    line: Option<usize>,
    /// The language for a postprocess case, `lint` for a lint case.
    what: String,
}

fn read_cases(text: &str) -> Result<Vec<Case>, String> {
    let mut cases = Vec::new();
    for (number, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let bad = || {
            format!(
                "cases line {}: not FILE:LINE LANGUAGE or FILE lint: {raw:?}",
                number + 1
            )
        };
        let mut words = line.split_whitespace();
        let (Some(at), Some(what), None) = (words.next(), words.next(), words.next()) else {
            return Err(bad());
        };
        let (file, line) = match at.rsplit_once(':') {
            Some((file, n)) if what != "lint" => (file, Some(n.parse().map_err(|_| bad())?)),
            None if what == "lint" => (at, None),
            _ => return Err(bad()),
        };
        cases.push(Case {
            text: format!("{at} {what}"),
            file: file.to_owned(),
            line,
            what: what.to_owned(),
        });
    }
    Ok(cases)
}

/// The file line (from 1) each event of a .bsub starts at: in `[Events]`,
/// each line that isn't blank and isn't indented.
fn event_starts(text: &str) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut events = false;
    for (number, line) in text.lines().enumerate() {
        if line.starts_with('[') {
            events = line.trim() == "[Events]";
        } else if events && !line.trim().is_empty() && !line.starts_with(char::is_whitespace) {
            starts.push(number + 1);
        }
    }
    starts
}

fn event_index(path: &Path, starts: &[usize], line: usize, count: usize) -> Result<usize, String> {
    if starts.len() != count {
        return Err(format!(
            "{}: {} event starts for {count} events",
            path.display(),
            starts.len()
        ));
    }
    starts
        .iter()
        .rposition(|&start| start <= line)
        .ok_or_else(|| format!("{}:{line}: before the first event", path.display()))
}

fn event_json(line: &SubtitleLine) -> Value {
    json!({
        "text": line.text.replace('\n', "\\N"),
        "start": line.start_time_ms,
        "end": line.end_time_ms,
        "style": &*line.style,
        "actor": line.actor,
        "layer": line.layer,
        "margin_l": line.margin_l,
        "margin_r": line.margin_r,
        "margin_v": line.margin_v,
        "effect": line.extras().effect,
    })
}

/// A byte offset into `text` as a count of characters.
fn chars(text: &str, at: usize) -> usize {
    text.char_indices().take_while(|&(i, _)| i < at).count()
}

fn problem_json(number: usize, text: &str, problem: &LintProblem) -> Value {
    json!([
        number,
        chars(text, problem.start),
        chars(text, problem.end),
        problem.message,
        problem.fix,
    ])
}

fn milliseconds(began: Instant) -> f64 {
    (began.elapsed().as_secs_f64() * 1e6).round() / 1e3
}

struct Bench<'a> {
    cache: PathBuf,
    scripts: Option<&'a str>,
    trust: TrustStore,
    /// Shared by every case's runners, as Python's font cache is.
    fonts: Fonts,
}

impl Bench<'_> {
    fn runner(&self, frames: &SpanFrames) -> ScriptRunner {
        let mut runner =
            ScriptRunner::new(Some(ScriptCache::new(self.cache.join(script_cache::DIR))));
        runner.set_source_override(self.scripts);
        runner.set_fonts(&self.fonts);
        runner.set_video_frames(frames);
        runner
    }

    /// Frames decoded anew, kept on disk under the cache.
    fn frames(&self) -> SpanFrames {
        SpanFrames::new(
            Box::new(FfmpegSpans),
            Some(self.cache.join(span_frames::DIR)),
            span_frames::BUDGET,
        )
    }

    fn postprocess(&self, document: &Document, index: usize, language: &str) -> Value {
        let line = &document.subs.lines()[index];
        let mut errors = Vec::new();
        let _ = fs::remove_dir_all(&self.cache);
        // cold decodes; warm finds the frames in memory, as a second
        // export or the preview after it does
        let frames = self.frames();
        let mut times = Vec::new();
        let mut events = Vec::new();
        for _ in ["cold", "warm"] {
            let _ = fs::remove_dir_all(self.cache.join(script_cache::DIR));
            let mut runner = self.runner(&frames);
            let began = Instant::now();
            events = runner
                .host(&self.trust, true)
                .expand(document, line, language);
            times.push(milliseconds(began));
            errors.extend(failures(&mut runner));
        }
        errors.sort();
        errors.dedup();
        json!({
            "events": events.iter().map(event_json).collect::<Vec<_>>(),
            "errors": errors,
            "ms_cold": times[0],
            "ms_warm": times[1],
        })
    }

    fn lint(&self, document: &Document) -> Value {
        let language = checking_language(document);
        let lines = document.subs.lines();
        let mut runner = self.runner(&self.frames());
        let mut errors = Vec::new();
        let mut times = Vec::new();
        let mut found = Vec::new();
        for _ in ["cold", "warm"] {
            let inputs = (0..lines.len()).map(|index| LintInput {
                index,
                language: &language,
                scene_changes_ms: &[],
                frame_times_ms: &[],
            });
            let began = Instant::now();
            let problems = runner.lint_lines(document, inputs, &self.trust, true);
            times.push(milliseconds(began));
            found = problems
                .iter()
                .zip(lines)
                .enumerate()
                .flat_map(|(index, (problems, line))| {
                    problems
                        .iter()
                        .map(move |p| problem_json(index + 1, &line.text, p))
                })
                .collect::<Vec<_>>();
            errors.extend(failures(&mut runner));
        }
        errors.sort();
        errors.dedup();
        json!({
            "problems": found,
            "errors": errors,
            "ms_cold": times[0],
            "ms_warm": times[1],
        })
    }
}

fn failures(runner: &mut ScriptRunner) -> Vec<String> {
    runner
        .take_events()
        .into_iter()
        .filter_map(|event| match event {
            ScriptEvent::Failed(message) => Some(message),
            ScriptEvent::Untrusted => None,
        })
        .collect()
}

/// Runs the cases in `cases` on the documents under `root`, printing a
/// JSON line each to `out`.
pub(crate) fn run(
    root: &Path,
    cases: &Path,
    cache: &Path,
    scripts: Option<&Path>,
    fonts_dir: Option<&str>,
    out: &mut dyn Write,
) -> Result<(), String> {
    // only our own directory in it is ever emptied
    let cache = cache.join("moosub_run");
    fs::create_dir_all(&cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    let text = fs::read_to_string(cases).map_err(|e| format!("{}: {e}", cases.display()))?;
    let cases = read_cases(&text)?;
    let scripts = scripts
        .map(|path| fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display())))
        .transpose()?;
    let bench = Bench {
        cache,
        scripts: scripts.as_deref(),
        trust: TrustStore::in_memory(),
        fonts: Fonts::new(fonts_dir.and_then(fonts::resolve)),
    };
    let mut files: Vec<&str> = Vec::new();
    for case in &cases {
        if !files.contains(&case.file.as_str()) {
            files.push(&case.file);
        }
    }
    for file in files {
        let path = root.join(file);
        // the cases read only the document: no video, audio or settings
        let bsub = Headless::open(std::slice::from_ref(&path), headless::Options::default())
            .map_err(|e| e.to_string())?;
        let Some(open) = bsub.core().documents.active() else {
            return Err(format!("{file}: no document"));
        };
        let document = &open.document;
        // the file's event starts, read once, for its postprocess cases
        let mut starts = None;
        for case in cases.iter().filter(|case| case.file == file) {
            let mut result = match case.line {
                None => bench.lint(document),
                Some(line) => {
                    if starts.is_none() {
                        let text = fs::read_to_string(&path)
                            .map_err(|e| format!("{}: {e}", path.display()))?;
                        starts = Some(event_starts(&text));
                    }
                    let starts = starts.as_deref().unwrap_or_default();
                    let index = event_index(&path, starts, line, document.subs.lines().len())?;
                    bench.postprocess(document, index, &case.what)
                }
            };
            result["case"] = json!(case.text);
            // a closed pipe ends the bench
            writeln!(out, "{result}").map_err(|e| format!("output: {e}"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cases_are_postprocess_or_lint() {
        let cases = read_cases("# heading\n01.bsub:33 en  # water_in()\n\n02.bsub lint\n").unwrap();
        assert_eq!(cases.len(), 2);
        assert_eq!(cases[0].text, "01.bsub:33 en");
        assert_eq!((cases[0].line, cases[0].what.as_str()), (Some(33), "en"));
        assert_eq!((cases[1].file.as_str(), cases[1].line), ("02.bsub", None));
        for bad in ["01.bsub en", "01.bsub:3 lint", "01.bsub:x en", "01.bsub"] {
            assert!(read_cases(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn events_start_unindented_in_their_section() {
        let text = "[Info]\nTitle: x\n[Events]\n0:00 0:01 Default\n  text: a\n\n# 0:01 0:02 Default\n  text: b\n";
        assert_eq!(event_starts(text), [4, 7]);
    }

    #[test]
    fn spans_count_characters() {
        assert_eq!(chars("żółw", "żó".len()), 2);
        assert_eq!(chars("ab", 9), 2);
    }
}
