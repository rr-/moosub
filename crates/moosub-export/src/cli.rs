//! The command line: `moosub-export FILE LANG... [-o DIR] [--fonts-dir DIR]
//! [--progress]`, also `moosub export ...`.
//!
//! It writes `DIR/STEM-LANG.ass` for each language and prints each path
//! written on stdout, one a line. With `--progress` it prints `progress
//! DONE TOTAL` to stderr, flushed, as each line with a postprocess is done.
//! Exit codes: 0 done, 1 the export failed (`PROG: reason` on stderr,
//! nothing more written), 2 the arguments were wrong.
//!
//! Differences from Python: the arguments are parsed by hand, the way
//! argparse would, without its prefix matching of long options; the files
//! are `.moo` or `.bsub` with Lua scripts, and Python scripts are refused
//! (see `moosub_core::export`).

use std::io::Write;
use std::path::{Path, PathBuf};

use moosub_core::ass::AutoBreaker;
use moosub_core::autobreak::{AutoBreak, TextMeasurer};
use moosub_core::config::Paths;
use moosub_core::export::{ExportError, export, export_file_name};
#[cfg(feature = "video")]
use moosub_core::media::span_frames::{self, SpanFrames};
use moosub_core::script_cache::{self, ScriptCache};
use moosub_core::scripting::{TRUST_FILE, TrustStore};
use moosub_core::settings::{Settings, load_settings};
use moosub_lua::{Fonts, ScriptRunner};
use moosub_render::fonts;

use crate::host::ExportRunner;
use crate::measure::VideoMeasurer;

const HELP: &str = "\
Export a .moo's (or .bsub's) languages as .ass files without the editor, for
release tools to bake a document in.

  moosub-export 01.moo pl en -o out/

writes out/01.pl.ass and out/01.en.ass and prints their paths, one a line;
with --progress, it also prints `progress DONE TOTAL` to stderr as each line
with a postprocess is run. They come out as `:export` writes them, with the
user's settings: the fonts dir, autobreak and the documents' scripts
(trust_all_scripts, or scripts trusted before). Unlike the editor, it fails
rather than write a line as it is: scripts that aren't trusted or that go
wrong stop the export, so a release never quietly loses its effects.

positional arguments:
  FILE                  the .moo (or .bsub) file
  LANG                  language codes, e.g. pl en

options:
  -h, --help            show this help message and exit
  -o, --output-dir DIR  where the .ass files go (default: here)
  --fonts-dir DIR       where the scripts find fonts first (default: the
                        fonts_dir setting)
  --progress            print `progress DONE TOTAL` to stderr as the
                        scripts run";

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub file: PathBuf,
    pub languages: Vec<String>,
    pub output_dir: PathBuf,
    pub fonts_dir: Option<String>,
    pub progress: bool,
}

/// What [`parse`] makes of the arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Help,
    Run(Args),
}

fn usage(prog: &str) -> String {
    format!("usage: {prog} [-h] [-o DIR] [--fonts-dir DIR] [--progress] FILE LANG [LANG ...]")
}

/// The arguments after the program's name; the complaint when they are
/// wrong.
pub fn parse(argv: &[String]) -> Result<Parsed, String> {
    let mut positional: Vec<&str> = Vec::new();
    let mut output_dir = None;
    let mut fonts_dir = None;
    let mut progress = false;
    let mut words = argv.iter().map(String::as_str);
    let mut only_positional = false;
    while let Some(arg) = words.next() {
        if only_positional || arg == "-" || !arg.starts_with('-') {
            positional.push(arg);
            continue;
        }
        let (name, attached) = match arg.split_once('=') {
            Some((name, value)) if arg.starts_with("--") => (name, Some(value.to_owned())),
            _ if !arg.starts_with("--") && arg.len() > 2 => (&arg[..2], Some(arg[2..].to_owned())),
            _ => (arg, None),
        };
        let mut value = |name: &str| {
            attached
                .clone()
                .or_else(|| words.next().map(str::to_owned))
                .ok_or_else(|| format!("argument {name}: expected one argument"))
        };
        match name {
            "--" => only_positional = true,
            "-h" | "--help" => return Ok(Parsed::Help),
            "-o" | "--output-dir" => output_dir = Some(PathBuf::from(value(name)?)),
            "--fonts-dir" => fonts_dir = Some(value(name)?),
            "--progress" if attached.is_none() => progress = true,
            _ => return Err(format!("unrecognized arguments: {arg}")),
        }
    }
    let mut positional = positional.into_iter();
    let Some(file) = positional.next() else {
        return Err("the following arguments are required: FILE, LANG".to_owned());
    };
    let languages: Vec<String> = positional.map(str::to_owned).collect();
    if languages.is_empty() {
        return Err("the following arguments are required: LANG".to_owned());
    }
    Ok(Parsed::Run(Args {
        file: PathBuf::from(file),
        languages,
        output_dir: output_dir.unwrap_or_default(),
        fonts_dir,
        progress,
    }))
}

/// Runs the command `argv` (the arguments after its name, which is `prog`
/// in what it prints) names; the exit code. `paths` is where the user's
/// settings, trust file and caches are (`None`: defaults, nothing trusted
/// but by `trust_all_scripts`).
pub fn main(
    prog: &str,
    argv: &[String],
    paths: Option<&Paths>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let parsed = match parse(argv) {
        Ok(Parsed::Help) => {
            let _ = writeln!(out, "{}\n\n{HELP}", usage(prog));
            return 0;
        }
        Ok(Parsed::Run(run_args)) => run_args,
        Err(complaint) => {
            let _ = writeln!(err, "{}\n{prog}: error: {complaint}", usage(prog));
            return 2;
        }
    };
    match run(&parsed, paths, err) {
        Ok(written) => {
            for target in written {
                let _ = writeln!(out, "{}", target.display());
            }
            let _ = out.flush();
            0
        }
        Err(error) => {
            let _ = writeln!(err, "{prog}: {error}");
            1
        }
    }
}

/// Writes the languages of `args.file`; the paths written.
///
/// # Errors
///
/// As [`export`], and when autobreak is on and libass cannot measure.
pub fn run(
    args: &Args,
    paths: Option<&Paths>,
    err: &mut dyn Write,
) -> Result<Vec<PathBuf>, ExportError> {
    let mut settings = Settings::default();
    if let Some(paths) = paths {
        let loaded = load_settings(&paths.settings_path());
        for warning in &loaded.warnings {
            let _ = writeln!(err, "{warning}");
        }
        settings = loaded.value;
    }
    if let Some(dir) = &args.fonts_dir {
        settings.fonts_dir.clone_from(dir);
    }
    let trust = paths.map_or_else(TrustStore::in_memory, |paths| {
        TrustStore::at(paths.config_dir().join(TRUST_FILE))
    });
    let cache = paths.map(|paths| ScriptCache::new(paths.cache_dir().join(script_cache::DIR)));
    let mut runner = ScriptRunner::new(cache);
    runner.set_fonts(&Fonts::new(fonts::resolve(&settings.fonts_dir)));
    #[cfg(feature = "video")]
    runner.set_video_frames(&video_frames(paths));
    let mut measurer = settings
        .autobreak
        .then(|| VideoMeasurer::new(&settings.fonts_dir))
        .map(|measurer| {
            measurer.ok_or_else(|| {
                ExportError("autobreak is on but libass cannot measure text".to_owned())
            })
        })
        .transpose()?;
    let mut breaker = measurer
        .as_mut()
        .map(|measurer| AutoBreak::new(measurer as &mut dyn TextMeasurer));
    let mut host = ExportRunner::new(runner.host(&trust, settings.trust_all_scripts), &trust);
    let mut tell = |done: usize, total: usize| {
        let _ = writeln!(err, "progress {done} {total}");
        let _ = err.flush();
    };
    let languages: Vec<&str> = args.languages.iter().map(String::as_str).collect();
    let stem = args
        .file
        .file_stem()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    let existing: Vec<PathBuf> = languages
        .iter()
        .map(|language| args.output_dir.join(export_file_name(&stem, language)))
        .filter(|target| target.exists())
        .collect();
    let written = export(
        Path::new(&args.file),
        &languages,
        &args.output_dir,
        &settings,
        Some(&mut host),
        breaker.as_mut().map(|b| b as &mut dyn AutoBreaker),
        args.progress
            .then_some(&mut tell as &mut dyn FnMut(usize, usize)),
    )?;
    for target in existing.iter().filter(|target| written.contains(target)) {
        let _ = writeln!(err, "overwrote {}", target.display());
    }
    Ok(written)
}

/// One decode of a span for the scripts, cached in the user's cache
/// directory as the editor's is.
#[cfg(feature = "video")]
fn video_frames(paths: Option<&Paths>) -> SpanFrames {
    SpanFrames::new(
        Box::new(moosub_ffmpeg::FfmpegSpans),
        paths.map(|p| p.cache_dir().join(span_frames::DIR)),
        span_frames::BUDGET,
    )
}
