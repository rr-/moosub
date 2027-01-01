//! In a multilingual (.bsub) document, `:language` switches (or adds, or
//! removes) the language edited, `:ref` what the side column or the
//! language columns show, and `:export` writes one language as ASS.
//!
//! Differences from Python: there is no field editor to commit before
//! switching nor to reopen after, and the view is not remembered for the
//! next time the file opens (`view_memory::remember` needs the session's
//! paths, which a command has no way to). `:export` autobreaks as the
//! setting says, with the editor's measurer, but doesn't run the
//! document's scripts: they haven't reached the command layer yet.

use std::borrow::Cow;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use crate::ass::{DumpOptions, dump_ass};
use crate::bsub_format::{export_document, valid_language};
use crate::cmd::util::failed;
use crate::cmd::{ArgCompletion, ArgError};
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry, Top, TopLevel};
use crate::document::Document;
use crate::document::languages::{ALL_COLUMNS, NOTE, apply_view, arrange, column_keys, first_side};
use crate::document::subtitle::SharedView;
use crate::editor::Editor;
use crate::editor::Overlay;
use crate::export::export_file_name;
use crate::includes::IncludeCache;
use crate::media::preview::{PreviewContext, PreviewScripts};
use crate::overlay::languages_overlay;
use crate::translation_check::document_stats;

const NOT_MULTILINGUAL: &str = "Only one language here: save it as .bsub to add more";
const LANGUAGE_USAGE: &str =
    "Usage: language [-l | <code> | -d <code> | --next | --prev | --order ja,en,...]";
const REF_USAGE: &str = "Usage: ref <language|notes|all|en,pl,ja|--next|--prev>";

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<Language>()?;
    registry.add::<Languages>()?;
    registry.add::<Ref>()?;
    registry.add::<Export>()?;
    registry.add::<Stats>()?;
    Ok(())
}

fn candidates(words: &[&'static str]) -> Vec<Cow<'static, str>> {
    words.iter().copied().map(Cow::Borrowed).collect()
}

/// The document, if it is multilingual.
fn multilingual<'a>(cx: &'a mut Cx<'_>) -> Result<&'a mut Document, CommandError> {
    match cx.document() {
        Ok(document) if document.view.is_some() => Ok(document),
        _ => Err(failed(NOT_MULTILINGUAL)),
    }
}

/// The language edited and the side column.
fn view_of(document: &Document) -> SharedView {
    let view = document.view.as_ref();
    Arc::clone(view.expect("a multilingual document has a view"))
}

fn switch(document: &mut Document, editing: String, side: String) {
    apply_view(document, Arc::new((editing, side)));
}

/// `editing en, side column ja (languages: ja pl en)`.
fn describe(document: &Document) -> String {
    let (editing, side) = document
        .view
        .as_deref()
        .map_or(("", ""), |view| (view.0.as_str(), view.1.as_str()));
    let shown = match column_keys(document) {
        Some(keys) => format!("columns {}", keys.join(" ")),
        None => format!("side column {side}"),
    };
    let languages = document.languages.join(" ");
    format!("editing {editing}, {shown} (languages: {languages})")
}

/// Moves the languages `asked` names (`ja,en`) to the front of the list,
/// in that order; the others keep theirs after them. `]l` and `[l` step
/// through that order, and undo puts the old one back.
fn reorder(document: &mut Document, asked: &str) -> Result<String, CommandError> {
    let mut order: Vec<String> = Vec::new();
    for code in asked
        .split(',')
        .map(str::trim)
        .filter(|code| !code.is_empty())
    {
        if !document.languages.iter().any(|have| have == code) {
            return Err(failed(format!("No {code} here: {}", describe(document))));
        }
        if order.iter().any(|seen| seen == code) {
            return Err(failed(format!("{code} is named twice")));
        }
        order.push(code.to_owned());
    }
    if order.is_empty() {
        return Err(failed(LANGUAGE_USAGE));
    }
    let rest: Vec<String> = document
        .languages
        .iter()
        .filter(|code| !order.contains(code))
        .cloned()
        .collect();
    order.extend(rest);
    document.languages = order;
    Ok(describe(document))
}

/// Takes `language` out of the document; what was edited or in the side
/// column moves on to another one. Lines with text in it stop it unless
/// `force`, which empties them: an edit that undo brings back (the text,
/// unlisted, then waits for `:language` to show it again).
fn remove(document: &mut Document, language: &str, force: bool) -> Result<String, CommandError> {
    if !document.languages.iter().any(|code| code == language) {
        return Err(failed(format!(
            "No {language} here: {}",
            describe(document)
        )));
    }
    if document.languages.len() == 1 {
        return Err(failed(format!("{language} is the only language")));
    }
    let has_text =
        |document: &Document, index: usize| !document.subs.line(index).text_in(language).is_empty();
    let used = (0..document.subs.count())
        .filter(|&index| has_text(document, index))
        .count();
    if used > 0 && !force {
        let have = if used == 1 { "line has" } else { "lines have" };
        return Err(failed(format!(
            "{used} {have} {language} text: empty them first, or -f"
        )));
    }
    document.languages.retain(|code| code != language);
    let languages = &document.languages;
    let has = |code: &str| languages.iter().any(|other| other == code);
    let (mut editing, mut side) = view_of(document).as_ref().clone();
    if editing == language {
        editing = if has(&side) {
            side.clone()
        } else {
            languages
                .iter()
                .find(|code| *code != "ja")
                .unwrap_or(&languages[0])
                .clone()
        };
    }
    if side == language || side == editing {
        if has("ja") && editing != "ja" {
            "ja"
        } else {
            NOTE
        }
        .clone_into(&mut side);
    }
    let view = Arc::new((editing, side));
    for index in 0..document.subs.count() {
        if has_text(document, index) {
            let line = document.subs.line_mut(index);
            let mut contents = line.contents();
            contents.remove(language);
            arrange(line, &view, contents);
        }
    }
    apply_view(document, view);
    let dropped = if used > 0 {
        let lines = if used == 1 { "line" } else { "lines" };
        format!(", and its text from {used} {lines}")
    } else {
        String::new()
    };
    Ok(format!(
        "Removed {language}{dropped}: {}",
        describe(document)
    ))
}

/// The item `step` places after (or, negative, before) `current` in
/// `items`, wrapping around; the first one when `current` isn't there.
fn cycle<'a>(items: &[&'a str], current: &str, step: isize) -> Option<&'a str> {
    let count = isize::try_from(items.len())
        .ok()
        .filter(|&count| count > 0)?;
    let index = items.iter().position(|item| *item == current);
    let next = match index.and_then(|index| isize::try_from(index).ok()) {
        Some(index) => (index + step).rem_euclid(count),
        None => 0,
    };
    usize::try_from(next).ok().map(|next| items[next])
}

/// Reads `--next` or `--prev` as a step through a list.
fn step_flag(word: &str) -> Option<isize> {
    match word {
        "--next" => Some(1),
        "--prev" => Some(-1),
        _ => None,
    }
}

/// Edits `language`, adding it if new; the side column takes what was
/// edited when it showed `language`.
fn edit_language(document: &mut Document, language: &str) {
    let view = view_of(document);
    if !document.languages.iter().any(|code| code == language) {
        document.languages.push(language.to_owned());
    }
    let side = if view.1 == language { &view.0 } else { &view.1 };
    switch(document, language.to_owned(), side.clone());
}

/// `:language`'s words, as its argparse parser takes them: `-l` and `-d
/// CODE` (not both), `-f`, `--next`/`--prev`, and the rest.
#[derive(Debug, Default)]
struct LanguageArgs<'a> {
    delete: Option<&'a str>,
    force: bool,
    step: Option<isize>,
    order: Option<&'a str>,
    parts: Vec<&'a str>,
}

#[derive(Default)]
struct Language;

command!(
    Language,
    AsEdit,
    "language",
    "show the languages (-l), edit another one (a new code adds it; the video and \
     CPS follow; --next and --prev cycle through them), or remove one without text \
     (-d CODE), or put them in another order (--order ja,en: those first, the \
     rest after)",
    completes(ArgCompletion::Languages)
);

impl ParseArgs for Language {
    type Args<'a> = LanguageArgs<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<LanguageArgs<'a>, ArgError> {
        let mut args = LanguageArgs::default();
        let mut list = false;
        let mut words = argv.iter();
        while let Some(word) = words.next() {
            match word {
                "-l" | "--list" => list = true,
                "-f" | "--force" => args.force = true,
                "--next" | "--prev" => args.step = step_flag(word),
                "--order" => {
                    args.order = Some(words.next().ok_or_else(|| {
                        ArgError::Invalid("--order needs languages: ja,en".to_owned())
                    })?);
                }
                "-d" | "--delete" => {
                    args.delete = Some(
                        words
                            .next()
                            .ok_or_else(|| ArgError::Invalid("-d needs a language".to_owned()))?,
                    );
                }
                _ => args.parts.push(word),
            }
        }
        if list && args.delete.is_some() {
            return Err(ArgError::Invalid("-l and -d don't go together".to_owned()));
        }
        let modes = usize::from(list)
            + usize::from(args.delete.is_some())
            + usize::from(args.step.is_some())
            + usize::from(args.order.is_some());
        let alone = args.step.is_some() || args.order.is_some();
        if alone && (modes > 1 || !args.parts.is_empty()) {
            return Err(ArgError::Invalid(LANGUAGE_USAGE.to_owned()));
        }
        Ok(args)
    }

    fn arg_candidates(&self, _: &Editor) -> Vec<Cow<'static, str>> {
        candidates(&["-l", "-d", "--next", "--prev", "--order"])
    }
}

impl Edit for Language {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, args: LanguageArgs<'_>) -> CommandResult {
        let document = multilingual(cx)?;
        let message = match (args.delete, args.parts.as_slice()) {
            _ if args.order.is_some() => reorder(document, args.order.unwrap_or_default())?,
            (Some(language), []) => remove(document, language, args.force)?,
            (None, []) if args.step.is_some() => {
                let languages: Vec<String> = document.languages.clone();
                let languages: Vec<&str> = languages.iter().map(String::as_str).collect();
                let editing = view_of(document).0.clone();
                let step = args.step.unwrap_or(1);
                if let Some(language) = cycle(&languages, &editing, step) {
                    edit_language(document, language);
                }
                describe(document)
            }
            (None, []) => describe(document),
            (_, [language]) if valid_language(language) => {
                edit_language(document, language);
                describe(document)
            }
            _ => return Err(failed(LANGUAGE_USAGE)),
        };
        cx.editor_mut().flash(message);
        Ok(())
    }
}

#[derive(Default)]
struct Languages;

command!(
    Languages,
    AsEdit,
    "languages",
    "open the languages popup: J and K move the language selected, d \
     removes it (when it has no text), <enter> edits it"
);

no_args!(Languages);

impl Edit for Languages {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let overlay = languages_overlay(multilingual(cx)?);
        cx.editor_mut().enter_overlay_mode(overlay);
        Ok(())
    }
}

/// Shows every language (`all`) or those listed (`en,pl,ja`), in that
/// order, each in a column of its own.
fn show_columns(document: &mut Document, asked: &str) -> CommandResult {
    let columns: Vec<String> = if asked == ALL_COLUMNS {
        vec![ALL_COLUMNS.to_owned()]
    } else {
        let columns: Vec<String> = asked
            .split(',')
            .map(str::trim)
            .filter(|code| !code.is_empty())
            .map(|code| if code == "notes" { NOTE } else { code }.to_owned())
            .collect();
        if columns.is_empty() || !columns.iter().all(|key| key == NOTE || valid_language(key)) {
            return Err(failed(REF_USAGE));
        }
        for key in &columns {
            if key != NOTE && !document.languages.contains(key) {
                document.languages.push(key.clone());
            }
        }
        columns
    };
    document.columns = Some(columns);
    let editing = view_of(document).0.clone();
    let side = first_side(document).to_owned();
    switch(document, editing, side);
    Ok(())
}

#[derive(Default)]
struct Ref;

command!(
    Ref,
    AsEdit,
    "ref",
    "show another language or the notes in the side column (--next and --prev cycle \
     through them); or all the languages (all), or those listed (en,pl,ja), side by side",
    completes(ArgCompletion::Languages)
);

impl ParseArgs for Ref {
    type Args<'a> = Argv<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Argv<'a>, ArgError> {
        Ok(argv)
    }

    fn arg_candidates(&self, _: &Editor) -> Vec<Cow<'static, str>> {
        candidates(&["notes", "all", "--next", "--prev"])
    }
}

impl Edit for Ref {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, argv: Argv<'_>) -> CommandResult {
        let document = multilingual(cx)?;
        let asked = argv.iter().collect::<Vec<_>>().join(",");
        if let Some(step) = step_flag(&asked) {
            let view = view_of(document);
            let sides: Vec<&str> = document
                .languages
                .iter()
                .map(String::as_str)
                .filter(|code| *code != view.0)
                .chain([NOTE])
                .collect();
            let side = cycle(&sides, &view.1, step).unwrap_or(NOTE).to_owned();
            document.columns = None;
            switch(document, view.0.clone(), side);
        } else if asked == ALL_COLUMNS || asked.contains(',') {
            show_columns(document, &asked)?;
        } else {
            let (Some(word), None) = (argv.get(0), argv.get(1)) else {
                return Err(failed(REF_USAGE));
            };
            document.columns = None;
            let side = if matches!(word, "note" | "notes") {
                NOTE
            } else {
                word
            };
            let view = view_of(document);
            if side == view.0 {
                return Err(failed(format!("Already editing {side}")));
            }
            if side != NOTE {
                if !valid_language(side) {
                    return Err(failed("Usage: ref <language|notes>"));
                }
                if !document.languages.iter().any(|code| code == side) {
                    document.languages.push(side.to_owned());
                }
            }
            switch(document, view.0.clone(), side.to_owned());
        }
        let message = describe(document);
        cx.editor_mut().flash(message);
        Ok(())
    }
}

#[derive(Default)]
struct Export;

command!(
    Export,
    AsEdit,
    "export",
    "write one language as ASS (the one edited, unless given), next to the file as \
     NAME.LANG.ass unless a path is given (export [LANG] [PATH])",
    usage("export [LANG] [PATH]"),
    completes(ArgCompletion::Languages)
);

impl ParseArgs for Export {
    type Args<'a> = Argv<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Argv<'a>, ArgError> {
        Ok(argv)
    }

    fn arg_candidates(&self, _: &Editor) -> Vec<Cow<'static, str>> {
        Vec::new()
    }
}

impl Edit for Export {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, argv: Argv<'_>) -> CommandResult {
        multilingual(cx)?;
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        let view = view_of(document);
        // a first word that is no language but looks like a path is the path
        let first_is_path = argv.get(0).is_some_and(|word| {
            !document.languages.iter().any(|code| code == word)
                && (word.contains('/') || word.contains('.'))
        });
        let language = match argv.get(0) {
            Some(word) if !first_is_path => word,
            _ => &view.0,
        };
        let path_words = usize::from(!first_is_path);
        if !document.languages.iter().any(|code| code == language) {
            return Err(failed(format!(
                "No {language} here: {}",
                describe(document)
            )));
        }
        let path = if argv.len() > path_words {
            PathBuf::from(argv.iter().skip(path_words).collect::<Vec<_>>().join(" "))
        } else if let Some(source) = &document.source_path {
            let stem = source.file_stem().unwrap_or_default().to_string_lossy();
            source.with_file_name(export_file_name(&stem, language))
        } else {
            return Err(failed("No file name"));
        };
        let enabled = editor.settings.autobreak;
        let plain = export_document(document, language);
        let context = PreviewContext {
            trust: &editor.services.trust,
            trust_all: editor.settings.trust_all_scripts,
            jobs: &editor.services.jobs,
        };
        let scripts = editor.services.preview.scripts();
        let dumped = editor.services.measurer.with_breaker(enabled, |autobreak| {
            let options = DumpOptions {
                autobreak,
                export: true,
                ..DumpOptions::default()
            };
            let includes = &mut IncludeCache::new();
            match scripts {
                Some(scripts) => scripts.export(&plain, includes, options, context),
                None => dump_ass(&plain, includes, options),
            }
        });
        let reports = scripts.map(PreviewScripts::take_reports);
        let overwrote = path.exists();
        let written = dumped
            .map_err(|error| error.to_string())
            .and_then(|text| fs::write(&path, text).map_err(|error| error.to_string()));
        if let Err(error) = written {
            return Err(failed(format!("Cannot export {}: {error}", path.display())));
        }
        let mut message = if overwrote {
            format!("Overwrote {} with {language}", path.display())
        } else {
            format!("Exported {language} to {}", path.display())
        };
        let reports = reports.unwrap_or_default();
        if !reports.is_empty() {
            message = format!("{message} ({})", reports.join("; "));
        }
        editor.flash(message);
        Ok(())
    }
}

#[derive(Default)]
struct Stats;

command!(
    Stats,
    AsTopLevel,
    "stats",
    "show how far each language is: lines with text, words, characters, the longest \
     line, and the lines' average duration"
);

no_args!(Stats);

/// `:stats`'s rows: the totals, then one row per language.
fn stats_rows(document: &Document) -> Vec<String> {
    let stats = document_stats(document);
    let tenths = stats.average_ms / 100;
    let mut rows = vec![format!(
        "{} lines, {}.{} s each on average",
        stats.dialogue,
        tenths / 10,
        tenths % 10
    )];
    let width = stats
        .languages
        .iter()
        .map(|l| l.language.len())
        .max()
        .unwrap_or(0);
    for language in &stats.languages {
        let percent = (language.lines * 100)
            .checked_div(stats.dialogue)
            .unwrap_or(0);
        let longest = language.longest.map_or_else(String::new, |(chars, index)| {
            format!(", longest {chars} on line {}", index + 1)
        });
        rows.push(format!(
            "{:<width$}  {}/{} lines ({percent}%), {} words, {} chars{longest}",
            language.language, language.lines, stats.dialogue, language.words, language.chars,
        ));
    }
    rows
}

impl TopLevel for Stats {
    fn run(&self, top: Top<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let core = top.core;
        let open = core.documents.active().ok_or(CommandError::NoDocument)?;
        let rows = stats_rows(&open.document);
        core.editor
            .enter_overlay_mode(Overlay::new("Stats".to_owned(), rows));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autobreak::TextMeasurer;
    use crate::bsub_format::{dump_bsub, parse_bsub};
    use crate::cmd::testing::{ex, setup};
    use crate::document::AssStyle;
    use crate::session::Core;
    use crate::test_support::TempDir;

    fn document(core: &mut Core) -> &mut Document {
        &mut core.documents.active_mut().unwrap().document
    }

    fn view(core: &mut Core) -> (String, String) {
        view_of(document(core)).as_ref().clone()
    }

    fn pair(editing: &str, side: &str) -> (String, String) {
        (editing.to_owned(), side.to_owned())
    }

    fn languages(core: &mut Core) -> Vec<String> {
        document(core).languages.clone()
    }

    fn flash(core: &Core) -> &str {
        core.editor.flash.as_deref().unwrap_or_default()
    }

    /// Two lines in `languages`, showing `view`, with no text but
    /// `日本語` in the first line's side column.
    fn multilingual(languages: &[&str], (editing, side): (&str, &str)) -> (Core, Registry) {
        let (mut core, registry) = setup(2);
        let document = document(&mut core);
        let view = Arc::new(pair(editing, side));
        document.languages = languages.iter().map(|&code| code.to_owned()).collect();
        document.view = Some(Arc::clone(&view));
        for index in 0..2 {
            let line = document.subs.line_mut(index);
            line.view = Some(Arc::clone(&view));
            line.text.clear();
        }
        "日本語".clone_into(&mut document.subs.line_mut(0).note);
        (core, registry)
    }

    fn text_in(core: &mut Core, index: usize, language: &str) -> String {
        document(core).subs.line(index).text_in(language).to_owned()
    }

    #[test]
    fn stats_lists_each_language_of_the_document() {
        let (mut core, registry) = multilingual(&["ja", "en"], ("en", "ja"));
        "a b c".clone_into(&mut document(&mut core).subs.line_mut(1).text);
        ex(&mut core, &registry, "stats");
        let overlay = core.editor.modal.overlay.as_ref().unwrap();
        assert_eq!(
            overlay.rows[1],
            "ja  1/2 lines (50%), 1 words, 3 chars, longest 3 on line 1"
        );
        assert_eq!(
            overlay.rows[2],
            "en  1/2 lines (50%), 3 words, 3 chars, longest 3 on line 2"
        );
    }

    #[test]
    fn a_single_language_document_has_none_of_it() {
        let (mut core, registry) = setup(1);
        for line in ["language", "ref ja", "export"] {
            ex(&mut core, &registry, line);
            assert_eq!(flash(&core), NOT_MULTILINGUAL, "{line}");
        }
    }

    #[test]
    fn next_and_prev_cycle_the_language_edited() {
        let (mut core, registry) = multilingual(&["ja", "pl", "en"], ("en", "pl"));
        ex(&mut core, &registry, "language --next");
        assert_eq!(view(&mut core), pair("ja", "pl"));
        ex(&mut core, &registry, "language --next");
        // the side column showed pl: it takes what was edited
        assert_eq!(view(&mut core), pair("pl", "ja"));
        ex(&mut core, &registry, "language --prev");
        assert_eq!(view(&mut core), pair("ja", "pl"));
        ex(&mut core, &registry, "language --prev");
        assert_eq!(view(&mut core), pair("en", "pl"));
        assert_eq!(languages(&mut core), ["ja", "pl", "en"]);
        ex(&mut core, &registry, "language --next pl");
        assert!(
            flash(&core).starts_with("language: Usage"),
            "{}",
            flash(&core)
        );
    }

    #[test]
    fn ref_next_and_prev_cycle_the_side_column_past_the_notes() {
        let (mut core, registry) = multilingual(&["ja", "pl", "en"], ("en", "ja"));
        let mut sides = Vec::new();
        for _ in 0..3 {
            ex(&mut core, &registry, "ref --next");
            sides.push(view(&mut core).1);
        }
        assert_eq!(sides, ["pl", NOTE, "ja"]);
        ex(&mut core, &registry, "ref --prev");
        assert_eq!(view(&mut core), pair("en", NOTE));
        ex(&mut core, &registry, "ref all");
        ex(&mut core, &registry, "ref --next");
        assert_eq!(document(&mut core).columns, None);
    }

    #[test]
    fn cycle_wraps_and_starts_over_when_lost() {
        let items = ["a", "b", "c"];
        assert_eq!(cycle(&items, "c", 1), Some("a"));
        assert_eq!(cycle(&items, "a", -1), Some("c"));
        assert_eq!(cycle(&items, "x", 1), Some("a"));
        assert_eq!(cycle(&[], "x", 1), None);
    }

    #[test]
    fn dash_l_lists_the_languages() {
        let (mut core, registry) = multilingual(&["ja", "pl", "en"], ("en", "ja"));
        ex(&mut core, &registry, "language -l");
        assert_eq!(
            flash(&core),
            "editing en, side column ja (languages: ja pl en)"
        );
        assert_eq!(languages(&mut core), ["ja", "pl", "en"]);
    }

    #[test]
    fn dash_d_removes_a_language_moving_the_view_on() {
        // (languages, view, removed, languages after, view after)
        type Case<'a> = (
            &'a [&'a str],
            (&'a str, &'a str),
            &'a str,
            &'a [&'a str],
            (&'a str, &'a str),
        );
        let cases: [Case<'_>; 3] = [
            (
                &["ja", "pl", "en", "p"],
                ("en", "ja"),
                "p",
                &["ja", "pl", "en"],
                ("en", "ja"),
            ),
            // the edited one: editing moves on to the side column's
            (
                &["ja", "pl", "p"],
                ("p", "ja"),
                "p",
                &["ja", "pl"],
                ("ja", NOTE),
            ),
            (
                &["pl", "en", "p"],
                ("en", "p"),
                "p",
                &["pl", "en"],
                ("en", NOTE),
            ),
        ];
        for (before, view_before, removed, after, view_after) in cases {
            let (mut core, registry) = multilingual(before, view_before);
            if view_before.1 == "p" {
                // the side column is p: no p text
                document(&mut core).subs.line_mut(0).note.clear();
            }
            ex(&mut core, &registry, &format!("language -d {removed}"));
            assert_eq!(languages(&mut core), after, "{before:?}");
            assert_eq!(view(&mut core), pair(view_after.0, view_after.1));
            assert!(
                flash(&core).starts_with("Removed p: editing"),
                "{}",
                flash(&core)
            );
        }
        let (mut core, registry) = multilingual(&["ja", "pl", "p"], ("p", "ja"));
        ex(&mut core, &registry, "language -d p");
        assert_eq!(text_in(&mut core, 0, "ja"), "日本語");
    }

    #[test]
    fn dash_d_refuses_a_language_with_text_or_unknown_or_last() {
        let (mut core, registry) = multilingual(&["ja", "pl", "en"], ("en", "ja"));
        ex(&mut core, &registry, "language -d ja");
        assert_eq!(flash(&core), "1 line has ja text: empty them first, or -f");
        assert_eq!(languages(&mut core), ["ja", "pl", "en"]);

        let (mut core, registry) = multilingual(&["en"], ("en", NOTE));
        ex(&mut core, &registry, "language -d xx");
        assert!(flash(&core).starts_with("No xx here"));
        ex(&mut core, &registry, "language -d en");
        assert_eq!(flash(&core), "en is the only language");
        assert_eq!(languages(&mut core), ["en"]);
    }

    #[test]
    fn dash_d_f_drops_the_text_and_undo_brings_it_back() {
        let (mut core, registry) = multilingual(&["ja", "pl", "en"], ("en", "ja"));
        "Japanese".clone_into(&mut document(&mut core).subs.line_mut(0).text);
        ex(&mut core, &registry, "language -d ja -f");
        assert_eq!(languages(&mut core), ["pl", "en"]);
        assert_eq!(view(&mut core), pair("en", NOTE));
        assert!(flash(&core).starts_with("Removed ja, and its text from 1 line:"));
        assert_eq!(text_in(&mut core, 0, "ja"), "");
        assert_eq!(document(&mut core).subs.line(0).text, "Japanese");

        ex(&mut core, &registry, "undo");
        assert_eq!(text_in(&mut core, 0, "ja"), "日本語");
        assert_eq!(document(&mut core).subs.line(0).text, "Japanese");
        // the language is listed again, where it was, and saved so
        assert_eq!(languages(&mut core), ["ja", "pl", "en"]);
        let reloaded = parse_bsub(&dump_bsub(document(&mut core)).unwrap(), None).unwrap();
        assert_eq!(reloaded.languages, ["ja", "pl", "en"]);
        assert_eq!(reloaded.subs.line(0).text_in("ja"), "日本語");
    }

    #[test]
    fn order_puts_the_languages_named_first_and_undo_puts_them_back() {
        let (mut core, registry) = multilingual(&["en", "pl", "ja", "fr"], ("en", "ja"));
        ex(&mut core, &registry, "language --order ja,en");
        assert_eq!(languages(&mut core), ["ja", "en", "pl", "fr"]);
        assert_eq!(view(&mut core), pair("en", "ja"));
        ex(&mut core, &registry, "language --next");
        assert_eq!(view(&mut core), pair("pl", "ja"));

        ex(&mut core, &registry, "undo");
        assert_eq!(languages(&mut core), ["en", "pl", "ja", "fr"]);
        ex(&mut core, &registry, "redo");
        assert_eq!(languages(&mut core), ["ja", "en", "pl", "fr"]);

        for (command, expected) in [
            ("language --order de", "No de here"),
            ("language --order ja,ja", "ja is named twice"),
            ("language --order ,", "Usage"),
            ("language --order ja --next", "language: Usage"),
            ("language --order", "language: --order needs"),
        ] {
            ex(&mut core, &registry, command);
            assert!(
                flash(&core).starts_with(expected),
                "{command}: {}",
                flash(&core)
            );
            assert_eq!(languages(&mut core), ["ja", "en", "pl", "fr"]);
        }
    }

    #[test]
    fn adding_a_language_is_undone_and_redone() {
        let (mut core, registry) = multilingual(&["ja", "en"], ("en", "ja"));
        ex(&mut core, &registry, "language fr");
        assert_eq!(languages(&mut core), ["ja", "en", "fr"]);
        assert_eq!(view(&mut core), pair("fr", "ja"));

        ex(&mut core, &registry, "undo");
        assert_eq!(languages(&mut core), ["ja", "en"]);
        assert_eq!(view(&mut core), pair("ja", NOTE));

        ex(&mut core, &registry, "redo");
        assert_eq!(languages(&mut core), ["ja", "en", "fr"]);
    }

    #[test]
    fn switching_language_is_no_edit_and_lays_the_lines_out_for_it() {
        let (mut core, registry) = multilingual(&["ja", "pl"], ("pl", "ja"));
        "polski".clone_into(&mut document(&mut core).subs.line_mut(0).text);
        ex(&mut core, &registry, "language ja");
        assert_eq!(view(&mut core), pair("ja", "pl"));
        let line = document(&mut core).subs.line(0);
        assert_eq!(
            (line.text.as_str(), line.note.as_str()),
            ("日本語", "polski")
        );
        assert_eq!(core.documents.active().unwrap().history.undo_len(), 0);
        // a new code adds it
        ex(&mut core, &registry, "language en");
        assert_eq!(languages(&mut core), ["ja", "pl", "en"]);
        assert_eq!(view(&mut core), pair("en", "pl"));
    }

    #[test]
    fn an_edit_after_switching_lands_in_the_language_switched_to() {
        let (mut core, registry) = multilingual(&["ja", "pl"], ("pl", "ja"));
        "polski".clone_into(&mut document(&mut core).subs.line_mut(0).text);
        ex(&mut core, &registry, "language ja");
        core.documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .set_current(Some(0));
        ex(&mut core, &registry, "s/^/edited /");
        let edited = text_in(&mut core, 0, "ja");
        assert_eq!(edited, "edited 日本語");
        assert_eq!(text_in(&mut core, 0, "pl"), "polski");
        for (command, ja) in [("undo", "日本語"), ("redo", edited.as_str())] {
            ex(&mut core, &registry, command);
            assert_eq!(view(&mut core), pair("ja", "pl"), "{command}");
            let line = document(&mut core).subs.line(0);
            assert_eq!(
                (line.text.as_str(), line.note.as_str()),
                (ja, "polski"),
                "{command}"
            );
        }
    }

    #[test]
    fn language_refuses_what_is_no_language() {
        let (mut core, registry) = multilingual(&["ja", "pl"], ("pl", "ja"));
        for line in ["language all", "language ja pl", "language note"] {
            ex(&mut core, &registry, line);
            assert_eq!(flash(&core), LANGUAGE_USAGE, "{line}");
            assert_eq!(view(&mut core), pair("pl", "ja"), "{line}");
        }
    }

    #[test]
    fn ref_shows_another_language_or_the_notes() {
        let (mut core, registry) = multilingual(&["ja", "pl", "en"], ("en", "ja"));
        ex(&mut core, &registry, "ref notes");
        assert_eq!(view(&mut core), pair("en", NOTE));
        ex(&mut core, &registry, "ref de");
        assert_eq!(view(&mut core), pair("en", "de"));
        assert_eq!(languages(&mut core), ["ja", "pl", "en", "de"]);
        ex(&mut core, &registry, "ref en");
        assert_eq!(flash(&core), "Already editing en");
        ex(&mut core, &registry, "ref all!");
        assert_eq!(flash(&core), "Usage: ref <language|notes>");
        ex(&mut core, &registry, "ref");
        assert_eq!(flash(&core), REF_USAGE);
    }

    #[test]
    fn ref_all_shows_every_language_and_the_note() {
        let (mut core, registry) = multilingual(&["ja", "pl", "en"], ("en", "ja"));
        ex(&mut core, &registry, "ref all");
        let keys = column_keys(document(&mut core)).map(|keys| keys.join(" "));
        assert_eq!(keys.as_deref(), Some("ja pl en note"));
        // the column after en
        assert_eq!(view(&mut core), pair("en", NOTE));
        assert!(flash(&core).starts_with("editing en, columns ja pl en note"));
    }

    #[test]
    fn ref_a_list_sets_the_order_and_keeps_the_edited_language() {
        let (mut core, registry) = multilingual(&["ja", "pl", "en"], ("en", "ja"));
        let keys = |core: &mut Core| column_keys(document(core)).map(|keys| keys.join(" "));
        ex(&mut core, &registry, "ref pl,ja");
        assert_eq!(keys(&mut core).as_deref(), Some("en pl ja"));
        assert_eq!(view(&mut core), pair("en", "pl"));
        ex(&mut core, &registry, "ref en, notes, ja");
        assert_eq!(keys(&mut core).as_deref(), Some("en note ja"));
        ex(&mut core, &registry, "ref ja");
        assert_eq!(keys(&mut core), None);
        assert_eq!(view(&mut core), pair("en", "ja"));
        ex(&mut core, &registry, "ref pl,all");
        assert_eq!(flash(&core), REF_USAGE);
    }

    #[test]
    fn export_writes_one_language_next_to_the_file() {
        let dir = TempDir::new();
        let (mut core, registry) = multilingual(&["ja", "en"], ("en", "ja"));
        "line 0".clone_into(&mut document(&mut core).subs.line_mut(0).text);
        ex(&mut core, &registry, "export");
        assert_eq!(flash(&core), "No file name");
        document(&mut core).source_path = Some(dir.path().join("01.bsub"));
        ex(&mut core, &registry, "export ja");
        ex(&mut core, &registry, "export");
        let english = dir.path().join("01.en.ass");
        assert_eq!(
            flash(&core),
            format!("Exported en to {}", english.display())
        );
        let exported = crate::ass::parse_ass(&fs::read_to_string(english).unwrap(), None).unwrap();
        let texts: Vec<&str> = exported
            .subs
            .iter()
            .map(|line| line.text.as_str())
            .collect();
        assert_eq!(texts, ["line 0", ""]);
        assert_eq!(
            exported.script_info.get("Language").map(String::as_str),
            Some("en")
        );
        let japanese = fs::read_to_string(dir.path().join("01.ja.ass")).unwrap();
        assert!(japanese.contains("日本語"));
        ex(&mut core, &registry, "export de");
        assert!(flash(&core).starts_with("No de here: editing en"));
        // a path of more than one word is one path
        let elsewhere = dir.path().join("my file.ass");
        let words = format!("export en {}/my file.ass", dir.path().display());
        ex(&mut core, &registry, &words);
        assert!(elsewhere.exists(), "{}", flash(&core));
        // a path first takes the language edited; a second export says so
        let words = format!("export {}/out.ass", dir.path().display());
        ex(&mut core, &registry, &words);
        ex(&mut core, &registry, &words);
        let out = dir.path().join("out.ass");
        assert_eq!(flash(&core), format!("Overwrote {} with en", out.display()));
    }

    /// Ten pixels a character.
    struct Tenfold;

    impl TextMeasurer for Tenfold {
        fn width(&mut self, _: &Document, _: &[AssStyle], _: &str, text: &str) -> i64 {
            10 * i64::try_from(text.chars().count()).unwrap()
        }
    }

    #[test]
    fn export_breaks_long_lines_as_the_autobreak_setting_says() {
        let dir = TempDir::new();
        let (mut core, registry) = multilingual(&["ja", "en"], ("en", "ja"));
        let doc = document(&mut core);
        doc.source_path = Some(dir.path().join("01.bsub"));
        doc.styles.push(AssStyle::default());
        let long = "a line far longer than the screen is wide, broken in two";
        long.clone_into(&mut doc.subs.line_mut(0).text);
        core.editor.services.measurer.set(Some(Box::new(Tenfold)));
        let english = dir.path().join("01.en.ass");
        ex(&mut core, &registry, "export");
        // an export's breaks are hard ones, for players
        assert!(fs::read_to_string(&english).unwrap().contains("\\N"));
        ex(&mut core, &registry, "set autobreak=off");
        ex(&mut core, &registry, "export");
        assert!(!fs::read_to_string(&english).unwrap().contains("\\N"));
    }
}
