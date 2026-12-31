//! Problems in a subtitle's text, found by checkers that code registers,
//! with the editor's `line_problems` memo.
//!
//! A [`TextChecker`] looks at a line's text as bsub holds it (`\N` is a
//! hand break, override tags included) and the base code of the language
//! being edited (`"en"`, `"pl"`, `"ja"`). A [`LineChecker`] gets a
//! [`LineContext`] for what a line's text alone can't tell: its timing,
//! style and neighbours, the scene cuts. Their spans index the line's
//! text in bytes; a problem with the whole line, not a part of its text,
//! is `Problem::new(0, 0, message)`. Line problems are listed and jumped
//! to with the rest, but [`apply_fixes`] only sees text.
//!
//! A document's own scripts can check its lines too: the [`DocumentLinter`]
//! set with [`Problems::set_document_linter`] is asked for a line checker
//! for each document (the scripts' `lint` function, once trusted). That
//! is the hook the scripting round plugs into; nothing here knows Lua.
//!
//! Differences from Python:
//!
//! - Checkers are registered on a [`Problems`] (the editor owns one)
//!   under a name, not in module globals: registering a name twice
//!   replaces the first, which is Python's no-op for the same function.
//! - Spans are byte offsets, clamped to the text and to a character
//!   boundary.
//! - A checker that panics is not caught (Python logs and skips the
//!   one). Checkers here are plain code; a Lua or plugin checker catches
//!   its own errors and returns no problems.
//! - Memory. Python memoises the whole answer on a key covering the
//!   lines asked about and their neighbours, so one edit recomputes
//!   every wanted line. Here every line is cached on its own by a
//!   fingerprint of the lines `[i - 3, i + 4)` around it (what checkers
//!   may look at) and of the environment, so an edit re-checks the
//!   edited line and the six that see it, and nothing else: O(changed
//!   lines), seven at most per edit. The text cache is kept as Python's
//!   `lru_cache(8192)` was, but is cleared when full rather than aged.
//!   The fingerprint is a 64-bit hash, so two different windows could
//!   in theory share one and show a stale answer; at one in 2^64 per
//!   comparison that is accepted.
//! - A checker declares what it [`Reads`]: a window of lines around the
//!   one it checks (the default), or the whole document. Whole-document
//!   checkers (a document's own `lint`, by default) may see a far edit
//!   change their answer, so while one is active the document's
//!   [`content_version`](Environment::content_version) is part of every
//!   line's fingerprint and any edit re-checks every wanted line, as
//!   Python does. Python also drops the memo whenever a setting changes;
//!   so does the editor here, with [`Problems::invalidate`].
//! - Insertions and deletions shift line indices, so every line below
//!   the change is re-checked once: the cache is by index, as the grid
//!   asks by index.

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use crate::document::OrderedMap;
use crate::document::{AssStyle, Document, LineKind, SubtitleLine};
use crate::editor::Editor;
use crate::scripting::TrustStore;
use crate::spellcheck::document_language;
use crate::translation_check::Translation;

/// How many lines before and after a line a checker may look at (Python
/// compares `[min - 3, max + 4)`).
const BEFORE: usize = 3;
const AFTER: usize = 4;

/// What the text cache keeps before it starts over.
const TEXT_CACHE_LIMIT: usize = 8192;

/// `text[start..end]` is wrong because of `message`; `fix`, when given, is
/// what that span should be (only for fixes safe to apply unseen).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub start: usize,
    pub end: usize,
    pub message: Rc<str>,
    pub fix: Option<String>,
}

impl Problem {
    pub fn new(start: usize, end: usize, message: impl Into<Rc<str>>) -> Self {
        Self {
            start,
            end,
            message: message.into(),
            fix: None,
        }
    }

    #[must_use]
    pub fn with_fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }
}

/// A check of a line's text alone.
pub trait TextChecker {
    /// Pushes the problems of `text` (any order).
    fn check(&self, text: &str, language: &str, found: &mut Vec<Problem>);

    /// Changes whenever the checker would answer differently for the same
    /// text (a spell checker whose dictionary or word list changed).
    fn version(&self) -> u64 {
        0
    }
}

/// What a line checker gets: `lines[index]` is the line to check.
#[derive(Debug, Clone, Copy)]
pub struct LineContext<'a> {
    pub lines: &'a [Arc<SubtitleLine>],
    pub index: usize,
    pub language: &'a str,
    pub styles: &'a [AssStyle],
    pub script_info: &'a OrderedMap<String>,
    /// When each shot starts and each frame shows, sorted; empty while the
    /// video (or its scene detection) isn't there yet.
    pub scene_changes_ms: &'a [i64],
    pub frame_times_ms: &'a [i64],
    /// The document the lines are of, for checks that need all of it (how
    /// autobreak breaks a line depends on the rest); `None` outside one.
    pub document: Option<&'a Document>,
    /// Identifies the document's content, as
    /// [`Environment::content_version`] does; 0 when not known.
    pub content_version: u64,
}

impl LineContext<'_> {
    pub fn line(&self) -> &SubtitleLine {
        &self.lines[self.index]
    }

    pub fn style(&self, name: &str) -> Option<&AssStyle> {
        self.styles.iter().find(|style| style.name == name)
    }
}

/// How much of the document a line checker looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reads {
    /// The lines `[i - 3, i + 4)` around the one checked, and what
    /// [`Environment`] holds.
    #[default]
    Window,
    /// Any line: its answer can change with an edit anywhere.
    Document,
}

/// A check that needs more than a line's text.
pub trait LineChecker {
    fn check(&self, context: &LineContext<'_>, found: &mut Vec<Problem>);

    /// What the check reads, which says when a cached answer is stale.
    fn reads(&self) -> Reads {
        Reads::Window
    }

    /// As [`TextChecker::version`].
    fn version(&self) -> u64 {
        0
    }
}

/// Where a document's own scripts come in: the line checker of
/// `document`'s `lint` function, or `None` when it has none (or its
/// scripts aren't trusted yet).
pub trait DocumentLinter {
    fn checker_for(
        &self,
        document: &Document,
        environment: &Environment<'_>,
    ) -> Option<Rc<dyn LineChecker>>;

    /// What the checkers it hands out read. A script may look anywhere,
    /// so the whole document, unless the linter knows better.
    fn reads(&self) -> Reads {
        Reads::Document
    }
}

/// The base code (`en`, `pl`) of the language `document` is edited in,
/// as problem checkers get it.
pub fn checking_language(document: &Document) -> String {
    let mut tag = document_language(document);
    if let Some(end) = tag.find('_') {
        tag.truncate(end);
    }
    tag
}

/// What the answer for a line depends on besides the lines themselves.
#[derive(Debug, Clone, Copy)]
pub struct Environment<'a> {
    pub language: &'a str,
    pub document: Option<&'a Document>,
    pub styles: &'a [AssStyle],
    pub script_info: &'a OrderedMap<String>,
    pub scene_changes_ms: &'a [i64],
    pub frame_times_ms: &'a [i64],
    /// Identifies the document's content (`UndoHistory::content_version`),
    /// for the checkers that read all of it. 0 when not known.
    pub content_version: u64,
    /// The `trust_all_scripts` setting: the document's own scripts run
    /// without having been trusted one by one.
    pub trust_all_scripts: bool,
    /// The scripts the user trusts: the editor's one list. `None` when
    /// not known: nothing is trusted but by `trust_all_scripts`.
    pub trust: Option<&'a TrustStore>,
}

impl<'a> Environment<'a> {
    /// `document`'s own styles and Script Info, and no video yet.
    pub fn of(document: &'a Document, language: &'a str) -> Self {
        Self {
            language,
            document: Some(document),
            styles: &document.styles,
            script_info: &document.script_info,
            scene_changes_ms: &[],
            frame_times_ms: &[],
            content_version: 0,
            trust_all_scripts: false,
            trust: None,
        }
    }

    /// What `editor` knows about `document`'s surroundings: its content
    /// version, the video's scene cuts and frame times, and whether the
    /// scripts are trusted wholesale. The one constructor the frontends
    /// and the commands use, so they agree on what a line's problems are.
    /// `language` is [`checking_language`]'s answer for `document`.
    pub fn for_editor(document: &'a Document, language: &'a str, editor: &'a Editor) -> Self {
        Self {
            scene_changes_ms: editor.services.media.scene_cuts(),
            frame_times_ms: editor.services.media.frame_times(),
            content_version: editor.content_version,
            trust_all_scripts: editor.settings.trust_all_scripts,
            trust: Some(&editor.services.trust),
            ..Self::of(document, language)
        }
    }

    /// As it is, at `content_version` of the document's history.
    #[cfg(test)]
    #[must_use]
    pub const fn at_version(mut self, content_version: u64) -> Self {
        self.content_version = content_version;
        self
    }
}

/// How the cache has fared, for tests and the memory report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Lines whose answer was reused.
    pub line_hits: u64,
    /// Lines the checkers ran on.
    pub line_misses: u64,
    pub text_hits: u64,
    pub text_misses: u64,
}

struct LineEntry {
    stamp: u64,
    problems: Option<Rc<[Problem]>>,
}

/// The registered checkers and everything cached from them. It starts
/// with the editor's own cross-language check,
/// [`Translation`].
pub struct Problems {
    text_checkers: Vec<(String, Rc<dyn TextChecker>)>,
    line_checkers: Vec<(String, Rc<dyn LineChecker>)>,
    linter: Option<Rc<dyn DocumentLinter>>,
    /// Bumped by every change of the registered checkers.
    generation: u64,
    text_cache: HashMap<Box<str>, Rc<[Problem]>>,
    text_cache_language: String,
    line_cache: Vec<Option<LineEntry>>,
    stats: CacheStats,
}

impl Default for Problems {
    fn default() -> Self {
        Self {
            text_checkers: Vec::new(),
            line_checkers: vec![(
                "translation".to_owned(),
                Rc::new(Translation) as Rc<dyn LineChecker>,
            )],
            linter: None,
            generation: 0,
            text_cache: HashMap::new(),
            text_cache_language: String::new(),
            line_cache: Vec::new(),
            stats: CacheStats::default(),
        }
    }
}

impl fmt::Debug for Problems {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Problems")
            .field("text_checkers", &self.text_checkers.len())
            .field("line_checkers", &self.line_checkers.len())
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

fn register<T: ?Sized>(list: &mut Vec<(String, Rc<T>)>, name: &str, checker: Rc<T>) {
    match list.iter_mut().find(|(have, _)| have == name) {
        Some(slot) => slot.1 = checker,
        None => list.push((name.to_owned(), checker)),
    }
}

impl Problems {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `checker` as `name`, replacing any registered under it.
    pub fn register_text_checker(&mut self, name: &str, checker: Rc<dyn TextChecker>) {
        register(&mut self.text_checkers, name, checker);
        self.checkers_changed();
    }

    pub fn register_line_checker(&mut self, name: &str, checker: Rc<dyn LineChecker>) {
        register(&mut self.line_checkers, name, checker);
        self.checkers_changed();
    }

    /// Sets where documents' own checkers come from (the scripts).
    pub fn set_document_linter(&mut self, linter: Option<Rc<dyn DocumentLinter>>) {
        self.linter = linter;
        self.checkers_changed();
    }

    /// Forgets every answer: for a change the fingerprints can't see (a
    /// document's scripts edited or newly trusted).
    pub fn invalidate(&mut self) {
        self.checkers_changed();
    }

    fn checkers_changed(&mut self) {
        self.generation += 1;
        self.text_cache.clear();
        self.line_cache.clear();
    }

    pub const fn stats(&self) -> CacheStats {
        self.stats
    }

    /// What the text checkers find in `text` alone, by position.
    pub fn text_problems(&mut self, text: &str, language: &str) -> Rc<[Problem]> {
        if self.text_cache_language != language {
            language.clone_into(&mut self.text_cache_language);
            self.text_cache.clear();
        }
        if let Some(found) = self.text_cache.get(text) {
            self.stats.text_hits += 1;
            return Rc::clone(found);
        }
        self.stats.text_misses += 1;
        let mut found = Vec::new();
        for (_, checker) in &self.text_checkers {
            checker.check(text, language, &mut found);
        }
        let found: Rc<[Problem]> = finish(found, text).into();
        if self.text_cache.len() >= TEXT_CACHE_LIMIT {
            self.text_cache.clear();
        }
        self.text_cache.insert(text.into(), Rc::clone(&found));
        found
    }

    /// Everything the text and line checkers find in the `wanted` lines
    /// (as many as are in `lines`), by index; lines without problems are
    /// left out. Only the lines whose surroundings changed since the last
    /// call are checked again.
    pub fn line_problems(
        &mut self,
        lines: &[Arc<SubtitleLine>],
        wanted: impl Iterator<Item = usize> + Clone,
        environment: &Environment<'_>,
    ) -> Vec<(usize, Rc<[Problem]>)> {
        self.line_cache.resize_with(lines.len(), || None);
        let (Some(first), Some(last)) = (wanted.clone().min(), wanted.clone().max()) else {
            return Vec::new();
        };
        let low = first.saturating_sub(BEFORE).min(lines.len());
        let high = last.saturating_add(AFTER).min(lines.len());
        let fingerprints: Vec<u64> = lines[low..high]
            .iter()
            .map(|line| fingerprint(line))
            .collect();
        let extra = environment
            .document
            .zip(self.linter.as_ref())
            .and_then(|(document, linter)| linter.checker_for(document, environment));
        let whole = self
            .line_checkers
            .iter()
            .any(|(_, checker)| checker.reads() == Reads::Document)
            || extra.is_some() && self.linter.as_ref().map(|l| l.reads()) == Some(Reads::Document);
        let base = self.environment_stamp(environment, extra.as_deref(), whole);

        let mut found = Vec::new();
        for index in wanted.filter(|&index| index < lines.len()) {
            let from = index.saturating_sub(BEFORE).max(low) - low;
            let to = (index + AFTER).min(high) - low;
            let mut hasher = DefaultHasher::new();
            base.hash(&mut hasher);
            index.hash(&mut hasher);
            (from, to).hash(&mut hasher);
            fingerprints[from..to].hash(&mut hasher);
            let stamp = hasher.finish();

            let cached = self.line_cache[index]
                .as_ref()
                .filter(|entry| entry.stamp == stamp);
            let problems = if let Some(entry) = cached {
                self.stats.line_hits += 1;
                entry.problems.clone()
            } else {
                self.stats.line_misses += 1;
                let problems = self.check_line(lines, index, environment, extra.as_deref());
                self.line_cache[index] = Some(LineEntry {
                    stamp,
                    problems: problems.clone(),
                });
                problems
            };
            if let Some(problems) = problems {
                found.push((index, problems));
            }
        }
        found
    }

    fn check_line(
        &mut self,
        lines: &[Arc<SubtitleLine>],
        index: usize,
        environment: &Environment<'_>,
        extra: Option<&dyn LineChecker>,
    ) -> Option<Rc<[Problem]>> {
        let text = &lines[index].text;
        let mut found = self.text_problems(text, environment.language).to_vec();
        let context = LineContext {
            lines,
            index,
            language: environment.language,
            styles: environment.styles,
            script_info: environment.script_info,
            scene_changes_ms: environment.scene_changes_ms,
            frame_times_ms: environment.frame_times_ms,
            document: environment.document,
            content_version: environment.content_version,
        };
        let before = found.len();
        for (_, checker) in &self.line_checkers {
            checker.check(&context, &mut found);
        }
        if let Some(checker) = extra {
            checker.check(&context, &mut found);
        }
        // the text checkers' were clamped; the line checkers' are not yet
        for problem in &mut found[before..] {
            clamp(problem, text);
        }
        found.sort_by_key(|problem| (problem.start, problem.end));
        (!found.is_empty()).then(|| found.into())
    }

    /// What the answers depend on besides the lines around them.
    fn environment_stamp(
        &self,
        environment: &Environment<'_>,
        extra: Option<&dyn LineChecker>,
        whole: bool,
    ) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.generation.hash(&mut hasher);
        whole
            .then_some(environment.content_version)
            .hash(&mut hasher);
        environment.language.hash(&mut hasher);
        for (_, checker) in &self.text_checkers {
            checker.version().hash(&mut hasher);
        }
        for (_, checker) in &self.line_checkers {
            checker.version().hash(&mut hasher);
        }
        extra.map(LineChecker::version).hash(&mut hasher);
        environment.scene_changes_ms.len().hash(&mut hasher);
        environment.scene_changes_ms.last().hash(&mut hasher);
        environment.frame_times_ms.len().hash(&mut hasher);
        environment.frame_times_ms.last().hash(&mut hasher);
        // styles and Script Info through their Debug text, which hashes
        // field by field without building a string
        let mut sink = HashWriter(&mut hasher);
        let _ = write!(
            sink,
            "{:?}{:?}",
            environment.styles, environment.script_info
        );
        if let Some(document) = environment.document {
            document.source_path.hash(&mut hasher);
        }
        hasher.finish()
    }
}

struct HashWriter<'a>(&'a mut DefaultHasher);

impl fmt::Write for HashWriter<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.0.write(text.as_bytes());
        Ok(())
    }
}

/// What a line's problems depend on in the line itself (Python's
/// `nearby` tuple).
fn fingerprint(line: &SubtitleLine) -> u64 {
    let mut hasher = DefaultHasher::new();
    match &line.kind {
        LineKind::Dialogue => 0_u8.hash(&mut hasher),
        LineKind::Comment => 1_u8.hash(&mut hasher),
        LineKind::Other(name) => name.hash(&mut hasher),
    }
    line.style.hash(&mut hasher);
    line.actor.hash(&mut hasher);
    line.text.hash(&mut hasher);
    line.start_time_ms.hash(&mut hasher);
    line.end_time_ms.hash(&mut hasher);
    line.extras().effect.hash(&mut hasher);
    line.layer.hash(&mut hasher);
    line.margin_l.hash(&mut hasher);
    line.margin_r.hash(&mut hasher);
    line.margin_v.hash(&mut hasher);
    hasher.finish()
}

/// Clamps `problem`'s span into `text`, on character boundaries.
fn clamp(problem: &mut Problem, text: &str) {
    let floor = |at: usize| {
        let mut at = at.min(text.len());
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    problem.start = floor(problem.start);
    problem.end = floor(problem.end).max(problem.start);
}

fn finish(mut found: Vec<Problem>, text: &str) -> Vec<Problem> {
    for problem in &mut found {
        clamp(problem, text);
    }
    found.sort_by_key(|problem| (problem.start, problem.end));
    found
}

/// `text` with every fixable problem's fix applied, and how many; fixes
/// that overlap one already applied are left for the next run.
pub fn apply_fixes<'a>(
    text: &str,
    problems: impl IntoIterator<Item = &'a Problem>,
) -> (String, usize) {
    let mut fixes: Vec<&Problem> = problems
        .into_iter()
        .filter(|problem| problem.fix.is_some())
        .collect();
    fixes.sort_by_key(|problem| std::cmp::Reverse((problem.start, problem.end)));
    let mut text = text.to_owned();
    let mut applied = 0;
    let mut limit = text.len();
    for problem in fixes {
        let Some(fix) = &problem.fix else { continue };
        if problem.end > limit {
            continue;
        }
        text.replace_range(problem.start..problem.end, fix);
        limit = problem.start;
        applied += 1;
    }
    (text, applied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Flags every `x`, and counts the texts it was asked about.
    struct Xs {
        asked: Cell<usize>,
    }

    impl TextChecker for Xs {
        fn check(&self, text: &str, _: &str, found: &mut Vec<Problem>) {
            self.asked.set(self.asked.get() + 1);
            for (at, _) in text.match_indices('x') {
                found.push(Problem::new(at, at + 1, "no x").with_fix(""));
            }
        }
    }

    /// Flags nothing.
    struct Quiet;

    impl TextChecker for Quiet {
        fn check(&self, _: &str, _: &str, _: &mut Vec<Problem>) {}
    }

    fn lines(texts: &[&str]) -> Vec<Arc<SubtitleLine>> {
        texts
            .iter()
            .map(|text| {
                Arc::new(SubtitleLine {
                    text: (*text).to_owned(),
                    ..SubtitleLine::default()
                })
            })
            .collect()
    }

    fn environment() -> Environment<'static> {
        static INFO: std::sync::LazyLock<OrderedMap<String>> =
            std::sync::LazyLock::new(OrderedMap::default);
        Environment {
            language: "en",
            document: None,
            styles: &[],
            script_info: &INFO,
            scene_changes_ms: &[],
            frame_times_ms: &[],
            content_version: 0,
            trust_all_scripts: false,
            trust: None,
        }
    }

    fn with_xs() -> (Problems, Rc<Xs>) {
        let mut problems = Problems::new();
        let xs = Rc::new(Xs {
            asked: Cell::new(0),
        });
        problems.register_text_checker("xs", Rc::clone(&xs) as Rc<dyn TextChecker>);
        (problems, xs)
    }

    #[test]
    fn text_problems_come_sorted_and_clamped() {
        struct Wild;
        impl TextChecker for Wild {
            fn check(&self, _: &str, _: &str, found: &mut Vec<Problem>) {
                found.push(Problem::new(5, 99, "late"));
                found.push(Problem::new(1, 2, "mid"));
                found.push(Problem::new(0, 1, "first"));
            }
        }
        let mut problems = Problems::new();
        problems.register_text_checker("wild", Rc::new(Wild));
        let found = problems.text_problems("héllo", "en");
        let spans: Vec<_> = found.iter().map(|p| (p.start, p.end)).collect();
        // 'é' is two bytes: a span cut inside it moves back to its start
        assert_eq!(spans, [(0, 1), (1, 1), (5, 6)]);
    }

    #[test]
    fn registering_a_name_twice_replaces_it() {
        let (mut problems, _) = with_xs();
        problems.register_text_checker(
            "xs",
            Rc::new(Xs {
                asked: Cell::new(0),
            }),
        );
        assert_eq!(problems.text_problems("xx", "en").len(), 2);
    }

    #[test]
    fn the_text_cache_answers_a_text_asked_twice_once() {
        let (mut problems, xs) = with_xs();
        problems.text_problems("axb", "en");
        problems.text_problems("axb", "en");
        assert_eq!(xs.asked.get(), 1);
        problems.text_problems("axb", "pl");
        assert_eq!(xs.asked.get(), 2);
    }

    #[test]
    fn lines_without_problems_are_left_out() {
        let (mut problems, _) = with_xs();
        let lines = lines(&["fine", "x", "also fine", "xx"]);
        let found = problems.line_problems(&lines, 0..4, &environment());
        let at: Vec<_> = found.iter().map(|(index, p)| (*index, p.len())).collect();
        assert_eq!(at, [(1, 1), (3, 2)]);
    }

    #[test]
    fn a_line_checker_sees_neighbours_and_its_spans_are_clamped() {
        struct SameAsPrevious;
        impl LineChecker for SameAsPrevious {
            fn check(&self, context: &LineContext<'_>, found: &mut Vec<Problem>) {
                let previous = context.index.checked_sub(1).map(|at| &context.lines[at]);
                if previous.is_some_and(|line| line.text == context.line().text) {
                    found.push(Problem::new(0, 999, "repeated"));
                }
            }
        }
        let mut problems = Problems::new();
        problems.register_line_checker("same", Rc::new(SameAsPrevious));
        let lines = lines(&["a", "b", "b"]);
        let found = problems.line_problems(&lines, 0..3, &environment());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, 2);
        assert_eq!((found[0].1[0].start, found[0].1[0].end), (0, 1));
    }

    #[test]
    fn an_edit_checks_again_only_the_lines_that_see_it() {
        let (mut problems, _) = with_xs();
        let mut lines = lines(&vec!["fine"; 40]);
        let wanted = || 0..40;
        problems.line_problems(&lines, wanted(), &environment());
        assert_eq!(problems.stats().line_misses, 40);

        problems.line_problems(&lines, wanted(), &environment());
        assert_eq!(problems.stats().line_misses, 40, "nothing changed");

        Arc::make_mut(&mut lines[20]).text = "x".to_owned();
        let found = problems.line_problems(&lines, wanted(), &environment());
        assert_eq!(found.len(), 1);
        // line 20 and the six others that have it in their window: 17..=23
        let misses = problems.stats().line_misses - 40;
        assert_eq!(misses, 7);
    }

    #[test]
    fn a_change_of_language_or_checkers_checks_everything_again() {
        let (mut problems, _) = with_xs();
        let lines = lines(&["x", "y"]);
        problems.line_problems(&lines, 0..2, &environment());
        let polish = Environment {
            language: "pl",
            ..environment()
        };
        problems.line_problems(&lines, 0..2, &polish);
        assert_eq!(problems.stats().line_misses, 4);
        problems.register_text_checker("xs", Rc::new(Quiet));
        assert!(problems.line_problems(&lines, 0..2, &polish).is_empty());
        assert_eq!(problems.stats().line_misses, 6);
    }

    #[test]
    fn a_checkers_version_change_checks_again() {
        struct Versioned(Cell<u64>);
        impl TextChecker for Versioned {
            fn check(&self, _: &str, _: &str, found: &mut Vec<Problem>) {
                if self.0.get() > 0 {
                    found.push(Problem::new(0, 0, "now"));
                }
            }
            fn version(&self) -> u64 {
                self.0.get()
            }
        }
        let checker = Rc::new(Versioned(Cell::new(0)));
        let mut problems = Problems::new();
        problems.register_text_checker("v", Rc::clone(&checker) as Rc<dyn TextChecker>);
        let lines = lines(&["a"]);
        assert!(
            problems
                .line_problems(&lines, 0..1, &environment())
                .is_empty()
        );
        checker.0.set(1);
        // the text cache still holds the old answer, as Python's did until
        // `cache_clear`: a changing checker clears it with `invalidate`
        problems.invalidate();
        assert_eq!(
            problems.line_problems(&lines, 0..1, &environment()).len(),
            1
        );
    }

    #[test]
    fn the_trust_all_setting_reaches_the_linter_as_it_changes() {
        struct Everything;
        impl LineChecker for Everything {
            fn check(&self, _: &LineContext<'_>, found: &mut Vec<Problem>) {
                found.push(Problem::new(0, 0, "house rule"));
            }
        }
        /// Runs only for scripts trusted wholesale.
        struct Scripts;
        impl DocumentLinter for Scripts {
            fn checker_for(
                &self,
                _: &Document,
                environment: &Environment<'_>,
            ) -> Option<Rc<dyn LineChecker>> {
                environment
                    .trust_all_scripts
                    .then(|| Rc::new(Everything) as Rc<dyn LineChecker>)
            }
        }
        let (mut core, _) = crate::cmd::testing::setup(1);
        let document = Document::default();
        let lines = lines(&["a"]);
        let mut problems = Problems::new();
        problems.set_document_linter(Some(Rc::new(Scripts)));
        core.editor.settings.edit(|s| s.trust_all_scripts = false);
        let environment = Environment::for_editor(&document, "en", &core.editor);
        assert!(
            problems
                .line_problems(&lines, 0..1, &environment)
                .is_empty()
        );
        core.editor.settings.edit(|s| s.trust_all_scripts = true);
        let environment = Environment::for_editor(&document, "en", &core.editor);
        assert_eq!(problems.line_problems(&lines, 0..1, &environment).len(), 1);
    }

    #[test]
    fn the_environment_carries_the_editors_trust_list() {
        let (mut core, _) = crate::cmd::testing::setup(1);
        let document = Document::default();
        core.editor.services.trust.trust("abc").unwrap();
        let environment = Environment::for_editor(&document, "en", &core.editor);
        assert!(
            environment
                .trust
                .is_some_and(|trust| trust.is_trusted("abc"))
        );
    }

    #[test]
    fn a_documents_own_checker_comes_from_the_linter() {
        struct Everything;
        impl LineChecker for Everything {
            fn check(&self, _: &LineContext<'_>, found: &mut Vec<Problem>) {
                found.push(Problem::new(0, 0, "house rule"));
            }
        }
        struct Scripts;
        impl DocumentLinter for Scripts {
            fn checker_for(
                &self,
                _: &Document,
                _: &Environment<'_>,
            ) -> Option<Rc<dyn LineChecker>> {
                Some(Rc::new(Everything))
            }
        }
        let document = Document::default();
        let lines = lines(&["a"]);
        let mut problems = Problems::new();
        let with_document = Environment::of(&document, "en");
        assert!(
            problems
                .line_problems(&lines, 0..1, &with_document)
                .is_empty()
        );
        problems.set_document_linter(Some(Rc::new(Scripts)));
        let found = problems.line_problems(&lines, 0..1, &with_document);
        assert_eq!(found[0].1[0].message.as_ref(), "house rule");
        // outside a document there are no scripts to ask
        assert!(
            problems
                .line_problems(&lines, 0..1, &environment())
                .is_empty()
        );
    }

    /// Flags every line, naming the text of the document's last line.
    struct SeesLast;
    impl LineChecker for SeesLast {
        fn check(&self, context: &LineContext<'_>, found: &mut Vec<Problem>) {
            let last = context.lines.last().map_or("", |line| line.text.as_str());
            found.push(Problem::new(0, 0, format!("last is {last}")));
        }

        fn reads(&self) -> Reads {
            Reads::Document
        }
    }

    fn first_message(problems: &mut Problems, lines: &[Arc<SubtitleLine>], version: u64) -> String {
        let environment = environment().at_version(version);
        let found = problems.line_problems(lines, 0..1, &environment);
        found[0].1[0].message.to_string()
    }

    #[test]
    fn a_whole_document_checker_sees_an_edit_far_away() {
        let mut problems = Problems::new();
        problems.register_line_checker("last", Rc::new(SeesLast));
        let mut lines = lines(&["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"]);
        assert_eq!(first_message(&mut problems, &lines, 1), "last is j");
        // line 9 is far outside line 0's window
        Arc::make_mut(&mut lines[9]).text = "J".to_owned();
        assert_eq!(first_message(&mut problems, &lines, 2), "last is J");
        // the same version: nothing to re-check
        let before = problems.stats().line_misses;
        assert_eq!(first_message(&mut problems, &lines, 2), "last is J");
        assert_eq!(problems.stats().line_misses, before);
    }

    #[test]
    fn a_window_checker_ignores_the_version() {
        let (mut problems, _) = with_xs();
        let lines = lines(&["x", "b"]);
        first_message(&mut problems, &lines, 1);
        let before = problems.stats().line_misses;
        first_message(&mut problems, &lines, 2);
        assert_eq!(problems.stats().line_misses, before);
    }

    #[test]
    fn the_documents_linter_reads_the_whole_document_by_default() {
        struct Scripts;
        impl DocumentLinter for Scripts {
            fn checker_for(
                &self,
                _: &Document,
                _: &Environment<'_>,
            ) -> Option<Rc<dyn LineChecker>> {
                // a script's checker doesn't say what it reads
                struct Quiet;
                impl LineChecker for Quiet {
                    fn check(&self, context: &LineContext<'_>, found: &mut Vec<Problem>) {
                        let last = context.lines.last().map_or("", |line| line.text.as_str());
                        found.push(Problem::new(0, 0, format!("last is {last}")));
                    }
                }
                Some(Rc::new(Quiet))
            }
        }
        let document = Document::default();
        let mut lines = lines(&["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"]);
        let mut problems = Problems::new();
        problems.set_document_linter(Some(Rc::new(Scripts)));
        let message = |problems: &mut Problems, lines: &[Arc<SubtitleLine>], version| {
            let environment = Environment::of(&document, "en").at_version(version);
            problems.line_problems(lines, 0..1, &environment)[0].1[0]
                .message
                .to_string()
        };
        assert_eq!(message(&mut problems, &lines, 1), "last is j");
        Arc::make_mut(&mut lines[9]).text = "J".to_owned();
        assert_eq!(message(&mut problems, &lines, 2), "last is J");
    }

    #[test]
    fn fixes_apply_right_to_left_and_skip_overlaps() {
        let problems = [
            Problem::new(0, 1, "a").with_fix("A"),
            Problem::new(4, 6, "b").with_fix("B"),
            Problem::new(5, 7, "overlaps b").with_fix("!"),
            Problem::new(2, 3, "no fix"),
        ];
        let (text, applied) = apply_fixes("a bc  de", &problems);
        // the one starting last goes first (5..7 -> "!"), the one that
        // overlaps it (4..6) is left, and 0..1 is applied
        assert_eq!((text.as_str(), applied), ("A bc !e", 2));
    }
}
