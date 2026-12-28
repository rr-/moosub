//! `moosub run`, ex commands on subtitle files without the editor's UI,
//! printing what they flashed.
//!
//! ```text
//! moosub run ep01.bsub -c '%s/\.\.\./…/g' -c w
//! moosub run ep01.bsub --problems
//! moosub run --commands time
//! ```
//!
//! Commands run in order on the first file, each as typed after `:`, and
//! each waits for the background jobs it starts. Nothing is saved unless a
//! command says so (`w`). See `moosub_core::headless` for doing the same
//! from Rust.
//!
//! Differences from Python: the arguments are parsed by hand, the way
//! argparse would (usage errors exit 2), without argparse's prefix
//! matching of long options; `--commands` prints a command's name where
//! Python prints its argparse usage; `-v` is accepted and does nothing
//! until moosub logs.
//!
//! The editor opens as every frontend's does: the user's plugins, the
//! problems engine, ffmpeg media and libass measuring (see
//! [`crate::App`]); what failed in the checkers is printed to
//! stderr after the rest.

use std::fmt::Write as _;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use crate::bench;
use crate::{App, Options, SceneCuts};
use moosub_core::config::Paths;
use moosub_core::headless::{Headless, HeadlessError};
use moosub_core::stderr_log;

const PROG: &str = "moosub run";

pub const USAGE: &str = "usage: moosub run [-h] [-c COMMAND] [--video] [--no-plugins] \
[--timeout TIMEOUT] [--problems] [--commands [QUERY]] [-v] [paths ...]";

const HELP: &str = "\
Run ex commands on subtitle files without the editor's UI, with the
user's plugins, and print what they flashed.

positional arguments:
  paths                 files to open

options:
  -h, --help            show this help message and exit
  -c, --command COMMAND
                        an ex command to run (repeatable)
  --video               load the video's frames and scene cuts first, for
                        commands that snap to them
  --no-plugins          don't load the user's plugins
  --timeout TIMEOUT     seconds each command may wait for its jobs (default:
                        no limit)
  --problems            after the commands, list what the editor's checks
                        find
  --commands [QUERY]    list the ex commands (plugins' too) whose name or
                        description has QUERY, and exit
  -v, --verbose         log debug output to stderr";

#[derive(Debug, Default, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "a flag each, as argparse's namespace"
)]
struct Args {
    paths: Vec<PathBuf>,
    commands: Vec<String>,
    video: bool,
    no_plugins: bool,
    timeout: Option<Duration>,
    problems: bool,
    list_commands: Option<String>,
    verbose: bool,
    help: bool,
    /// Hidden: `scripts/golden/`'s cases to run (see `crate::bench`).
    bench_postprocess: Option<PathBuf>,
    /// Hidden: scripts to run in place of the documents' own, with
    /// `--bench-postprocess`.
    scripts_override: Option<PathBuf>,
    /// Hidden: where `--bench-postprocess` keeps its cache, in a
    /// `moosub_run` folder of its own, the only one it empties.
    bench_cache: Option<PathBuf>,
    /// Hidden: the fonts directory `--bench-postprocess`'s scripts lay
    /// text out with, as the `fonts_dir` setting names it.
    bench_fonts_dir: Option<String>,
}

/// Why the arguments did not parse, as argparse says it.
#[derive(Debug, PartialEq, Eq)]
struct Usage(String);

fn parse(words: &[String]) -> Result<Args, Usage> {
    let mut args = Args::default();
    let mut rest = words.iter();
    let mut positional_only = false;
    while let Some(arg) = rest.next() {
        if positional_only || arg == "-" || !arg.starts_with('-') {
            args.paths.push(PathBuf::from(arg));
            continue;
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
            _ => match arg.strip_prefix("-c").filter(|value| !value.is_empty()) {
                Some(value) => ("-c", Some(value)),
                None => (arg.as_str(), None),
            },
        };
        let mut value = |name: &str| match inline {
            Some(value) => Ok(value.to_owned()),
            None => rest
                .next()
                .cloned()
                .ok_or_else(|| Usage(format!("argument {name}: expected one argument"))),
        };
        match flag {
            "--" => positional_only = true,
            "-h" | "--help" => args.help = true,
            "-c" | "--command" => args.commands.push(value("-c/--command")?),
            "--video" => args.video = true,
            "--no-plugins" => args.no_plugins = true,
            "--problems" => args.problems = true,
            "-v" | "--verbose" => args.verbose = true,
            "--bench-postprocess" => {
                args.bench_postprocess = Some(value("--bench-postprocess")?.into());
            }
            "--cache" => args.bench_cache = Some(value("--cache")?.into()),
            "--fonts-dir" => args.bench_fonts_dir = Some(value("--fonts-dir")?),
            "--scripts-override" => {
                args.scripts_override = Some(value("--scripts-override")?.into());
            }
            "--timeout" => {
                let text = value("--timeout")?;
                let seconds = text
                    .parse::<f64>()
                    .ok()
                    .and_then(|seconds| Duration::try_from_secs_f64(seconds.max(0.0)).ok())
                    .ok_or_else(|| {
                        Usage(format!("argument --timeout: invalid float value: '{text}'"))
                    })?;
                args.timeout = Some(seconds);
            }
            "--commands" => {
                let query = match inline {
                    Some(query) => query.to_owned(),
                    None => match rest.as_slice().first() {
                        Some(next) if !next.starts_with('-') => {
                            rest.next();
                            next.clone()
                        }
                        _ => String::new(),
                    },
                };
                args.list_commands = Some(query);
            }
            _ => return Err(Usage(format!("unrecognized arguments: {arg}"))),
        }
    }
    Ok(args)
}

/// `moosub run`: the exit code.
pub fn main(words: &[String], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let args = match parse(words) {
        Ok(args) => args,
        Err(Usage(message)) => return usage_error(err, &message),
    };
    if args.help {
        let _ = writeln!(out, "{USAGE}\n\n{HELP}");
        return 0;
    }
    stderr_log::init(if args.verbose {
        log::LevelFilter::Debug
    } else {
        log::LevelFilter::Info
    });
    if args.list_commands.is_none() && args.paths.is_empty() {
        return usage_error(err, "no files given");
    }
    if args.bench_postprocess.is_none() {
        if args.scripts_override.is_some() {
            return usage_error(err, "--scripts-override goes with --bench-postprocess");
        }
        if args.bench_cache.is_some() {
            return usage_error(err, "--cache goes with --bench-postprocess");
        }
        if args.bench_fonts_dir.is_some() {
            return usage_error(err, "--fonts-dir goes with --bench-postprocess");
        }
    }
    let ran = match (&args.bench_postprocess, &args.bench_cache) {
        (Some(_), None) => return usage_error(err, "--bench-postprocess wants --cache DIR"),
        (Some(cases), Some(cache)) => match args.paths.as_slice() {
            [root] => bench::run(
                root,
                cases,
                cache,
                args.scripts_override.as_deref(),
                args.bench_fonts_dir.as_deref(),
                out,
            ),
            _ => return usage_error(err, "--bench-postprocess takes one directory"),
        },
        (None, _) => session(&args, out, err).map_err(|error| error.to_string()),
    };
    match ran {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(err, "{PROG}: {error}");
            1
        }
    }
}

fn usage_error(err: &mut dyn Write, message: &str) -> u8 {
    let _ = writeln!(err, "{USAGE}\n{PROG}: error: {message}");
    2
}

fn session(args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), HeadlessError> {
    let mut app = App::open(
        &args.paths,
        Options {
            paths: Paths::discover(),
            plugins: !args.no_plugins,
            require_video: args.video,
            scene_cuts: if args.video {
                SceneCuts::Wait
            } else {
                SceneCuts::Unfound
            },
            player: None,
        },
    )?;
    let bsub = app.headless_mut();
    for error in &bsub.plugin_errors {
        let _ = writeln!(err, "{PROG}: plugin failed: {error}");
    }
    if let Some(query) = &args.list_commands {
        print_commands(bsub, query, out);
        return Ok(());
    }
    let ran = run_commands(bsub, args, out);
    // (also when a command failed: what the checkers said until then)
    for failure in app.take_failures() {
        let _ = writeln!(err, "{PROG}: {failure}");
    }
    ran
}

/// Runs the commands, printing what they flashed, then the problems if
/// asked for.
fn run_commands(
    bsub: &mut Headless,
    args: &Args,
    out: &mut dyn Write,
) -> Result<(), HeadlessError> {
    for command in &args.commands {
        for message in bsub.run(command, true, args.timeout)? {
            let _ = writeln!(out, "{message}");
        }
    }
    if args.problems {
        print_problems(bsub, out);
    }
    Ok(())
}

fn print_commands(bsub: &Headless, query: &str, out: &mut dyn Write) {
    let needle = query.to_lowercase();
    let mut specs: Vec<_> = bsub
        .registry
        .entries()
        .iter()
        .map(|entry| &entry.spec)
        .filter(|spec| spec.ex_visible)
        .filter(|spec| {
            format!("{} {}", spec.name, spec.description)
                .to_lowercase()
                .contains(&needle)
        })
        .collect();
    specs.sort_by(|a, b| a.name.cmp(&b.name));
    for spec in specs {
        let _ = writeln!(out, "{}\n    {}", spec.name, spec.description);
    }
}

fn print_problems(bsub: &mut Headless, out: &mut dyn Write) {
    let problems = bsub.problems();
    let Some(open) = bsub.core().documents.active() else {
        return;
    };
    let lines = open.document.subs.lines();
    for (number, found) in problems {
        let text = lines.get(number - 1).map_or("", |line| line.text.as_str());
        for problem in found {
            let span = text.get(problem.start..problem.end).unwrap_or("");
            let fix = problem
                .fix
                .as_deref()
                .map_or_else(String::new, |fix| format!(" -> {}", py_repr(fix)));
            let _ = writeln!(out, "{number}: {}: {}{fix}", problem.message, py_repr(span));
        }
    }
}

/// `text` as Python's `repr` writes a string: single quotes unless it has
/// a single quote and no double one, escapes for the quote, backslashes
/// and control characters.
fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if u32::from(c) < 0x20 || u32::from(c) == 0x7f => {
                let _ = write!(out, "\\x{:02x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(args: &[&str]) -> Vec<String> {
        args.iter().map(|&arg| arg.to_owned()).collect()
    }

    #[test]
    fn options_parse_as_argparse_does() {
        let args = parse(&words(&[
            "a.ass",
            "-c",
            "1d",
            "-c:w",
            "--command=undo",
            "--timeout",
            "1.5",
            "--video",
            "--no-plugins",
            "--problems",
            "-v",
            "--",
            "-b.ass",
        ]))
        .unwrap();
        assert_eq!(
            args.paths,
            [PathBuf::from("a.ass"), PathBuf::from("-b.ass")]
        );
        assert_eq!(args.commands, ["1d", ":w", "undo"]);
        assert_eq!(args.timeout, Some(Duration::from_millis(1500)));
        assert!(args.video && args.no_plugins && args.problems && args.verbose);
    }

    #[test]
    fn commands_takes_an_optional_query() {
        let query = |args: &[&str]| parse(&words(args)).unwrap().list_commands;
        assert_eq!(query(&["--commands"]), Some(String::new()));
        assert_eq!(query(&["--commands", "time"]), Some("time".to_owned()));
        assert_eq!(query(&["--commands", "-v"]), Some(String::new()));
        assert_eq!(query(&["--commands=as ASS"]), Some("as ASS".to_owned()));
        assert_eq!(query(&[]), None);
    }

    #[test]
    fn bad_arguments_are_usage_errors() {
        let error = |args: &[&str]| parse(&words(args)).unwrap_err().0;
        assert_eq!(
            error(&["-c"]),
            "argument -c/--command: expected one argument"
        );
        assert_eq!(
            error(&["--timeout", "soon"]),
            "argument --timeout: invalid float value: 'soon'"
        );
        assert_eq!(
            error(&["--frobnicate"]),
            "unrecognized arguments: --frobnicate"
        );
    }

    #[test]
    fn the_bench_wants_its_own_cache() {
        let error = |args: &[&str]| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            assert_eq!(main(&words(args), &mut out, &mut err), 2);
            String::from_utf8(err).unwrap()
        };
        let without = error(&["subs", "--bench-postprocess", "cases.txt"]);
        assert!(
            without.ends_with("--bench-postprocess wants --cache DIR\n"),
            "{without}"
        );
        let alone = error(&["subs", "--cache", "scratch"]);
        assert!(
            alone.ends_with("--cache goes with --bench-postprocess\n"),
            "{alone}"
        );
    }

    #[test]
    fn repr_quotes_as_python_does() {
        assert_eq!(py_repr("a b"), "'a b'");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("'\""), "'\\'\"'");
        assert_eq!(py_repr("a\\b\nc\u{1}"), "'a\\\\b\\nc\\x01'");
        assert_eq!(py_repr("…"), "'…'");
    }
}
