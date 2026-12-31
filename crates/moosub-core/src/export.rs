//! Export a .bsub's languages as .ass files without the editor, for release
//! tools to bake a document in.
//!
//! [`export`] writes `STEM-LANGUAGE.ass` into a directory for each language
//! asked for, as `:export` writes them, with the user's settings
//! (autobreak, the documents' scripts). Unlike the editor, it fails rather
//! than write a line as it is: scripts that aren't trusted or that go
//! wrong stop the export, so a release never quietly loses its effects.
//!
//! Differences from Python:
//! - It is a library function: the command line is `moosub-export`'s
//!   (the `moosub-export` crate), which also holds the fonts: whoever
//!   does makes the script runner and the autobreaker use them.
//! - A document whose `[scripts]` are Python is refused: moosub runs Lua.
//! - The script runner and the autobreaker are passed in: the runner as an
//!   [`ExportHost`] (a [`ScriptHost`] that also says whether a document's
//!   scripts are trusted), the breaker as an [`AutoBreaker`], used only if
//!   `settings.autobreak`.
//! - The file is read once and every language is parsed from those bytes,
//!   so the trust check holds for all of them even if the file is saved
//!   during the export.
//! - Memory: the document is parsed once per language and turned into that
//!   language's single-language form in place (a line's own text is
//!   moved into place, nothing else of the document is copied), so what
//!   an export holds is the file's bytes, the document, a per-line
//!   index and the output.
//!   [`bsub_format::export_ass`](crate::bsub_format::export_ass) builds
//!   the same ASS from a copy of the document.

use std::fmt;
use std::fs;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::ass::{AutoBreaker, DumpOptions, dump_ass};
use crate::burned::is_burned_in;
use crate::document::Document;
use crate::document::SubsNamespace;
use crate::document::languages::NEUTRAL;
use crate::document::subtitle::{LineKind, SubtitleLine};
use crate::includes::IncludeCache;
use crate::scripting::{ScriptHost, scripts_source};
use crate::settings::Settings;
use crate::subtitle_files::parse_subtitles;

/// Why an export stopped; the message says which file and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportError(pub String);

impl fmt::Display for ExportError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.0)
    }
}

impl std::error::Error for ExportError {}

/// Whether `source` is bubblesub2's Python rather than Lua: a line that
/// defines a function the Python way (`def name(...):`) or imports a
/// module. Lua has no such statement, so no Lua source matches.
fn is_python_source(source: &str) -> bool {
    source.lines().map(str::trim).any(|line| {
        (line.starts_with("def ") && line.ends_with(':'))
            || line.starts_with("import ")
            || (line.starts_with("from ") && line.contains(" import "))
    })
}

/// The first file `document`'s header includes whose scripts are Python.
/// An include that can't be read is left to the export to report.
fn python_header_include(document: &Document, includes: &mut IncludeCache) -> Option<PathBuf> {
    let paths = includes.header_include_paths(document).ok()?;
    paths.into_iter().find(|path| {
        includes
            .get(path)
            .is_some_and(|included| is_python_source(&scripts_source(included)))
    })
}

/// A script runner an export can use.
pub trait ExportHost: ScriptHost {
    /// Whether `document`'s scripts may run: there are none, or they were
    /// trusted before, or `trust_all`.
    fn trusted(&self, document: &Document, trust_all: bool) -> bool;

    /// What went wrong (reported while expanding or by `dump_ass`) since
    /// the last call; emptied by it. Python's `runner.failed`.
    fn take_failures(&mut self) -> Vec<String>;
}

/// Told how many of the lines with a postprocess, over every language,
/// are done, out of how many.
pub type Progress<'a> = &'a mut dyn FnMut(usize, usize);

fn scripted(line: &SubtitleLine) -> bool {
    !line.extras().postprocess.is_empty() && line.kind == LineKind::Dialogue
}

/// `host`, telling `progress` each time it has run a line's script.
struct Counting<'a, 'p> {
    host: &'a mut dyn ExportHost,
    progress: Option<Progress<'p>>,
    total: usize,
    done: &'a mut usize,
}

impl ScriptHost for Counting<'_, '_> {
    fn expand(
        &mut self,
        owner: &Document,
        line: &SubtitleLine,
        language: &str,
    ) -> Vec<SubtitleLine> {
        let lines = self.host.expand(owner, line, language);
        if scripted(line) {
            *self.done = (*self.done + 1).min(self.total);
            if let Some(progress) = self.progress.as_mut() {
                progress(*self.done, self.total);
            }
        }
        lines
    }

    fn report(&mut self, message: &str) {
        self.host.report(message);
    }
}

/// How many lines with a postprocess `document` shows in `language`: its
/// own and those of the files it includes.
fn count_scripted(document: &Document, language: &str, includes: &mut IncludeCache) -> usize {
    let mut total = 0;
    for line in document.subs.iter() {
        if line.extras().include.is_empty() {
            total += usize::from(!is_burned_in(document, line, language) && scripted(line));
        } else if let Ok(inclusion) = includes.inclusion(document, line, Some(language))
            && let Some(source) = includes.get(&inclusion.path)
        {
            total += inclusion
                .lines
                .iter()
                .zip(&inclusion.sources)
                .filter(|(shown, at)| {
                    !is_burned_in(source, source.subs.line(**at), language) && scripted(shown)
                })
                .count();
        }
    }
    total
}

/// Turns `document` into what [`export_ass`](crate::bsub_format::export_ass)
/// would dump, in place: one `language`'s text on each line (its
/// language-neutral text where it has none), no notes, no view, and
/// without the lines the video already shows in it.
fn single_language(document: &mut Document, language: &str) {
    let keep: Vec<bool> = document
        .subs
        .iter()
        .map(|line| !is_burned_in(document, line, language))
        .collect();
    let mut kept = keep.iter();
    let mut lines = mem::take(&mut document.subs).into_lines();
    lines.retain(|_| *kept.next().expect("one flag a line"));
    for shared in &mut lines {
        let line = Arc::make_mut(shared);
        let mut text = take_text_in(line, language);
        if text.is_empty() {
            text = take_text_in(line, NEUTRAL);
        }
        line.text = text;
        line.note.clear();
        line.texts = Vec::new();
        line.view = None;
    }
    document.subs = SubsNamespace::from_shared(lines);
    document.view = None;
    document.columns = None;
    document.languages = Vec::new();
    document.remembered_videos = Vec::new();
    document.remembered_audios = Vec::new();
    document.script_info.insert("Language", language.to_owned());
}

/// What [`SubtitleLine::text_in`] finds for `key`, moved out of the line
/// when it is one of its other languages' texts, copied otherwise.
fn take_text_in(line: &mut SubtitleLine, key: &str) -> String {
    let (active, side) = line.active_and_side();
    if key == active || key == side || (key.is_empty() && line.view.is_some()) {
        return line.text_in(key).to_owned();
    }
    line.texts
        .iter_mut()
        .find(|(name, _)| name == key)
        .map_or_else(String::new, |(_, text)| mem::take(text))
}

/// `document` as ASS, its scripts run by `host`; the reasons if a script
/// failed.
fn dump_language(
    document: &Document,
    includes: &mut IncludeCache,
    host: Option<&mut dyn ExportHost>,
    breaker: Option<&mut dyn AutoBreaker>,
    progress: Option<Progress<'_>>,
    total: usize,
    done: &mut usize,
) -> Result<String, String> {
    let mut counting = host.map(|host| Counting {
        host,
        progress,
        total,
        done,
    });
    let text = dump_ass(
        document,
        includes,
        DumpOptions {
            autobreak: breaker.map(|b| -> &mut dyn AutoBreaker { b }),
            scripts: counting.as_mut().map(|c| -> &mut dyn ScriptHost { c }),
            export: true,
        },
    );
    if let Some(counting) = counting {
        let failures = counting.host.take_failures();
        if !failures.is_empty() {
            return Err(failures.join("; "));
        }
    }
    text.map_err(|error| error.to_string())
}

/// Writes each of `languages` of the .bsub at `path` into `output_dir` as
/// `STEM-LANGUAGE.ass`; the paths written. `host` runs the documents'
/// scripts (a document that has scripts or a postprocess line needs
/// one); `breaker` breaks lines if `settings.autobreak`; `progress` hears
/// how many of the lines with a postprocess, over every language, are
/// done.
///
/// # Errors
///
/// If the file cannot be read, lacks a language, has scripts that aren't
/// trusted or that fail (nothing is written for the language that
/// failed, or after it), or a file cannot be written.
pub fn export(
    path: &Path,
    languages: &[&str],
    output_dir: &Path,
    settings: &Settings,
    mut host: Option<&mut dyn ExportHost>,
    mut breaker: Option<&mut dyn AutoBreaker>,
    mut progress: Option<Progress<'_>>,
) -> Result<Vec<PathBuf>, ExportError> {
    let fail = |why: String| ExportError(format!("{}: {why}", path.display()));
    // one read: every language comes from the bytes the trust check saw,
    // even if the file is saved meanwhile
    let bytes = fs::read(path).map_err(|error| fail(error.to_string()))?;
    let parse = || parse_subtitles(&bytes, path).map_err(|error| fail(error.to_string()));
    let document = parse()?;
    let missing: Vec<&str> = languages
        .iter()
        .copied()
        .filter(|language| !document.languages.iter().any(|have| have == language))
        .collect();
    if !missing.is_empty() {
        return Err(fail(format!(
            "no {} (has {})",
            missing.join(", "),
            document.languages.join(", ")
        )));
    }
    if is_python_source(&scripts_source(&document)) {
        return Err(fail(
            "its [scripts] are Python, which moosub doesn't run: migrate the document to .moo \
             with Lua scripts"
                .to_owned(),
        ));
    }
    let mut includes = IncludeCache::new();
    if let Some(included) = python_header_include(&document, &mut includes) {
        return Err(fail(format!(
            "the [scripts] of {} (its Include) are Python, which moosub doesn't run: migrate \
             that file to .moo with Lua scripts",
            included.display()
        )));
    }
    if host.is_none()
        && (!scripts_source(&document).trim().is_empty() || document.subs.iter().any(scripted))
    {
        return Err(fail(
            "it has scripts or a postprocess line, and no host to run them".to_owned(),
        ));
    }
    if let Some(host) = host.as_deref()
        && !host.trusted(&document, settings.trust_all_scripts)
    {
        return Err(fail(
            "its scripts aren't trusted (:trust_scripts in bsub, or the trust_all_scripts \
             setting)"
                .to_owned(),
        ));
    }
    let total = if host.is_some() && progress.is_some() {
        languages
            .iter()
            .map(|language| count_scripted(&document, language, &mut includes))
            .sum()
    } else {
        0
    };
    if let Some(progress) = progress.as_mut() {
        progress(0, total);
    }

    fs::create_dir_all(output_dir).map_err(|error| fail(error.to_string()))?;
    let stem = path
        .file_stem()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    let mut written = Vec::with_capacity(languages.len());
    let mut remaining = Some(document);
    let mut done = 0;
    for language in languages {
        let mut document = match remaining.take() {
            Some(document) => document,
            None => parse()?,
        };
        single_language(&mut document, language);
        let text = dump_language(
            &document,
            &mut includes,
            host.as_deref_mut().map(|h| -> &mut dyn ExportHost { h }),
            breaker
                .as_deref_mut()
                .filter(|_| settings.autobreak)
                .map(|b| -> &mut dyn AutoBreaker { b }),
            progress.as_deref_mut().map(|p| -> Progress<'_> { p }),
            total,
            &mut done,
        )
        .map_err(fail)?;
        let target = output_dir.join(export_file_name(&stem, language));
        fs::write(&target, text).map_err(|error| fail(error.to_string()))?;
        written.push(target);
    }
    Ok(written)
}

/// The name an export of `language` of the document called `stem` is
/// written under, `NAME.LANG.ass`, in the editor's `:export` and the CLI.
#[must_use]
pub fn export_file_name(stem: &str, language: &str) -> String {
    format!("{stem}.{language}.ass")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bsub_format::export_ass;
    use crate::subtitle_files::load_subtitles;
    use crate::test_support::TempDir;

    // test_scripting.py's BSUB, with the scripts a fake runner stands in for.
    const BSUB: &str = "[Script Info]
PlayResX: 640
PlayResY: 480
Languages: ja, pl, en
Editing: pl
Side Column: ja

[scripts]
def twice(): pass

[Events]

0:00:01.000 0:00:02.000 Sign | [title]
  ja: 第一話
  pl: Odcinek 1
  en: Episode 1
  postprocess: twice(dy=7)

0:00:03.000 0:00:04.000 Sign
  all: Mako
  postprocess: twice

0:00:05.000 0:00:06.000 Sign
  pl: Zwykła linia
";

    /// `twice` makes two events of a line, tagged with its language;
    /// `boom` fails.
    struct Twice {
        trusted: bool,
        reports: Vec<String>,
    }

    impl Twice {
        const fn new(trusted: bool) -> Self {
            Self {
                trusted,
                reports: Vec::new(),
            }
        }
    }

    impl ScriptHost for Twice {
        fn expand(
            &mut self,
            _: &Document,
            line: &SubtitleLine,
            language: &str,
        ) -> Vec<SubtitleLine> {
            if line.extras().postprocess.starts_with("boom") {
                self.report("kaboom");
                return vec![line.clone()];
            }
            (0..2)
                .map(|_| {
                    let mut event = line.duplicate();
                    event.text = format!("{language}:{}", line.text);
                    event.extras_mut().postprocess.clear();
                    event
                })
                .collect()
        }

        fn report(&mut self, message: &str) {
            self.reports.push(message.to_owned());
        }
    }

    impl ExportHost for Twice {
        fn take_failures(&mut self) -> Vec<String> {
            mem::take(&mut self.reports)
        }

        fn trusted(&self, _: &Document, trust_all: bool) -> bool {
            self.trusted || trust_all
        }
    }

    fn bsub(dir: &TempDir, text: &str) -> PathBuf {
        let path = dir.path().join("01.bsub");
        fs::write(&path, text).unwrap();
        path
    }

    fn settings() -> Settings {
        Settings {
            autobreak: false,
            trust_all_scripts: true,
            ..Settings::default()
        }
    }

    fn dialogue(path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .filter(|row| row.starts_with("Dialogue:"))
            .map(str::to_owned)
            .collect()
    }

    fn run(
        path: &Path,
        languages: &[&str],
        out: &Path,
        settings: &Settings,
        host: &mut Twice,
        progress: Option<Progress<'_>>,
    ) -> Result<Vec<PathBuf>, ExportError> {
        export(path, languages, out, settings, Some(host), None, progress)
    }

    #[test]
    fn each_language_is_written_with_its_scripts_run() {
        let dir = TempDir::new();
        let out = dir.path().join("out");
        let path = bsub(&dir, BSUB);
        let written = run(
            &path,
            &["pl", "en"],
            &out,
            &settings(),
            &mut Twice::new(false),
            None,
        )
        .unwrap();
        assert_eq!(written, [out.join("01.pl.ass"), out.join("01.en.ass")]);
        let english = dialogue(&written[1]);
        assert!(english.iter().any(|row| row.contains("en:Episode 1")));
        assert!(!english.iter().any(|row| row.contains("Odcinek")));
        let text = fs::read_to_string(&written[1]).unwrap();
        assert!(text.contains("Language: en"));
        assert!(!text.contains("[scripts]"));
    }

    #[test]
    fn without_a_runner_it_is_what_export_ass_writes() {
        let dir = TempDir::new();
        let plain = BSUB
            .replace("[scripts]\ndef twice(): pass\n\n", "")
            .replace("  postprocess: twice(dy=7)\n", "")
            .replace("  postprocess: twice\n", "");
        let path = bsub(&dir, &plain);
        let out = dir.path().join("out");
        for language in ["ja", "pl", "en"] {
            let written = export(&path, &[language], &out, &settings(), None, None, None).unwrap();
            let document = load_subtitles(&path).unwrap();
            let expected = export_ass(
                &document,
                language,
                &mut IncludeCache::new(),
                DumpOptions::default(),
            )
            .unwrap();
            assert_eq!(
                fs::read_to_string(&written[0]).unwrap(),
                expected,
                "{language}"
            );
        }
    }

    #[test]
    fn scripts_without_a_runner_stop_the_export() {
        let dir = TempDir::new();
        let path = bsub(&dir, BSUB);
        let out = dir.path().join("out");
        let error = export(&path, &["en"], &out, &settings(), None, None, None).unwrap_err();
        assert!(error.to_string().contains("no host"), "{error}");
        assert!(!out.exists());
    }

    #[test]
    fn python_scripts_are_refused_with_the_way_out() {
        let dir = TempDir::new();
        let python = BSUB.replace("def twice(): pass", "def twice(line):\n    return [line]");
        for name in ["01.bsub", "01.moo"] {
            let path = dir.path().join(name);
            fs::write(&path, &python).unwrap();
            let error = run(
                &path,
                &["pl"],
                &dir.path().join("out"),
                &settings(),
                &mut Twice::new(true),
                None,
            )
            .unwrap_err();
            assert!(error.0.contains("are Python"), "{error}");
            assert!(error.0.contains("migrate"), "{error}");
        }
    }

    #[test]
    fn python_scripts_in_an_include_are_refused_naming_it() {
        let dir = TempDir::new();
        let common = "[Script Info]\n\n[scripts]\nimport dataclasses\n\n[Events]\n";
        fs::write(dir.path().join("common.bsub"), common).unwrap();
        let episode = BSUB
            .replace("Editing: pl\n", "Editing: pl\nInclude: common.bsub\n")
            .replace("[scripts]\ndef twice(): pass\n\n", "");
        let path = dir.path().join("01.bsub");
        fs::write(&path, episode).unwrap();
        let out = dir.path().join("out");
        let error = run(
            &path,
            &["pl"],
            &out,
            &settings(),
            &mut Twice::new(true),
            None,
        )
        .unwrap_err();
        assert!(error.0.contains("common.bsub"), "{error}");
        assert!(error.0.contains("are Python"), "{error}");
        assert!(!out.exists());
    }

    #[test]
    fn only_python_looks_like_python() {
        for (source, python) in [
            ("def twice(line):\n  pass", true),
            ("import os", true),
            ("from os import path", true),
            ("def twice(): pass", false),
            ("function twice(line)\n  return {}\nend", false),
            ("local from = 1 -- import this", false),
            ("", false),
        ] {
            assert_eq!(is_python_source(source), python, "{source}");
        }
    }

    #[test]
    fn untrusted_scripts_stop_the_export() {
        let dir = TempDir::new();
        let path = bsub(&dir, BSUB);
        let settings = Settings {
            trust_all_scripts: false,
            ..settings()
        };
        let out = dir.path().join("out");
        let error = run(
            &path,
            &["pl"],
            &out,
            &settings,
            &mut Twice::new(false),
            None,
        )
        .unwrap_err();
        assert!(error.0.contains("aren't trusted"), "{error}");
        assert!(!out.join("01.pl.ass").exists());
    }

    #[test]
    fn a_failing_script_stops_the_export() {
        let dir = TempDir::new();
        let path = bsub(&dir, &BSUB.replace("twice(dy=7)", "boom"));
        let out = dir.path().join("out");
        let error = run(
            &path,
            &["pl", "en"],
            &out,
            &settings(),
            &mut Twice::new(true),
            None,
        )
        .unwrap_err();
        assert!(error.0.contains("kaboom"), "{error}");
        assert!(!out.join("01.pl.ass").exists());
    }

    #[test]
    fn a_language_the_document_lacks_is_said() {
        let dir = TempDir::new();
        let path = bsub(&dir, BSUB);
        let error = run(
            &path,
            &["pl", "de"],
            &dir.path().join("out"),
            &settings(),
            &mut Twice::new(true),
            None,
        )
        .unwrap_err();
        assert!(error.0.contains("no de (has ja, pl, en)"), "{error}");
    }

    #[test]
    fn progress_counts_the_scripted_lines_of_every_language() {
        let dir = TempDir::new();
        let path = bsub(&dir, BSUB);
        let mut heard: Vec<(usize, usize)> = Vec::new();
        let mut hear = |done, total| heard.push((done, total));
        run(
            &path,
            &["pl", "en"],
            &dir.path().join("out"),
            &settings(),
            &mut Twice::new(true),
            Some(&mut hear),
        )
        .unwrap();
        let total = heard[0].1;
        assert_eq!(total, 4); // two scripted lines in each language
        assert_eq!(
            heard,
            (0..=total).map(|done| (done, total)).collect::<Vec<_>>()
        );
    }
}
