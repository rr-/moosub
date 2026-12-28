//! Runs the functions lines name in their `postprocess`, once per what goes
//! into them.
//!
//! A line's events are looked up by [`script_cache::key`] first in
//! memory, then on disk; only a line whose inputs changed runs its
//! script. Untrusted scripts don't run (the line shows as written) and
//! say so once per version of them; a failure says so once per message.
//! What happened waits in [`ScriptRunner::take_events`] for the frontend:
//! a flash, or [`moosub_core::scripting::ask_to_trust`].
//!
//! Differences from Python: a script returning no events shows none
//! (Python showed the line the first time and nothing once cached), and
//! a script runs where it is asked unless within a preview pass
//! ([`ScriptRunner::previewing`], see [`crate::previewing`]). A cached
//! result is copied out for each dump, because the dump keeps
//! the lines it writes.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use mlua::{Function, Table, UserData, UserDataMethods, Value};
use moosub_core::document::subtitle::SubtitleLine;
use moosub_core::document::{AssStyle, Document};
use moosub_core::includes::IncludeCache;
use moosub_core::jobs::Jobs;
use moosub_core::media::span_frames::SpanFrames;
use moosub_core::media::video_crop::{Crop, video_crop_of};
use moosub_core::media_entries::build_video_entries;
use moosub_core::script_cache::{self, KeyParts, ScriptCache};
use moosub_core::scripting::{
    SCRIPT_API_VERSION, ScriptHost, TrustStore, call_name, is_postprocessed, parse_call,
    runnable_source, source_digest,
};

use crate::api::{Alias, Class, Field, Group, Scope, lua_fields};
use crate::engine::{self, Engine};
use crate::line::{self, Lines, ScriptLine};
use crate::outline::Fonts;
use crate::previewing::{Background, Job};
use crate::reach::reach_digest;

/// The name of the scripts' function that lints their document.
pub const DOCUMENT_CHECKER: &str = "lint";
/// The code a script's result depends on besides the scripts: the
/// engine and the line views, as sources of this crate. The tag helpers
/// and the call parser are core's: [`SCRIPT_API_VERSION`] stands for them.
const HELPERS: &str = concat!(
    include_str!("engine.rs"),
    include_str!("line.rs"),
    include_str!("runner.rs"),
);
/// What names the engine in the cache's keys: its helpers, the core's
/// helpers' version and Lua.
static CODE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "moosub-lua {} api{SCRIPT_API_VERSION} lua54",
        source_digest(HELPERS)
    )
});
/// Results kept in memory.
pub(crate) const RESULTS_KEPT: usize = 4096;
/// Messages remembered as told, before they're forgotten all at once.
const REPORTS_KEPT: usize = 256;

/// What a run of the scripts has to tell the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptEvent {
    /// A script failed, or didn't load: the message to show.
    Failed(String),
    /// Lines name scripts that aren't trusted (once per version of them).
    Untrusted,
}

/// A problem a document's `lint` found in a line: `text[start..end]`
/// (bytes) is wrong because of `message`; `fix` is what that span should
/// be, when it's safe to apply unseen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LintProblem {
    pub start: usize,
    pub end: usize,
    pub message: String,
    pub fix: Option<String>,
}

/// The line's text with the soft breaks autobreak would put in, found
/// when a checker asks: `None` when the line isn't broken or there is
/// no measurer.
#[derive(Clone, Copy)]
pub struct SoftBroken<'a>(pub &'a dyn Fn() -> Option<String>);

impl std::fmt::Debug for SoftBroken<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SoftBroken")
    }
}

/// What a line checker gets besides the document.
#[derive(Debug, Clone, Copy)]
pub struct LintInput<'a> {
    pub index: usize,
    pub language: &'a str,
    pub scene_changes_ms: &'a [i64],
    pub frame_times_ms: &'a [i64],
    /// Where `context.soft_broken` gets its answer; `None` leaves the
    /// function out (a document's own `lint` never has it).
    pub soft_broken: Option<SoftBroken<'a>>,
}

#[derive(Debug, Default)]
pub struct ScriptRunner {
    engine: Engine,
    cache: Option<ScriptCache>,
    includes: IncludeCache,
    /// By the scripts' digest, then by the function's name.
    reaches: HashMap<String, HashMap<String, String>>,
    results: HashMap<String, Arc<[SubtitleLine]>>,
    order: VecDeque<String>,
    reported: HashSet<String>,
    untrusted_reported: HashSet<String>,
    events: Vec<ScriptEvent>,
    /// Runs in place of every document's own scripts, when set.
    source_override: Option<Arc<str>>,
}

impl ScriptRunner {
    /// A runner keeping results in `cache` (`None`: in memory only).
    pub fn new(cache: Option<ScriptCache>) -> Self {
        Self {
            cache,
            ..Self::default()
        }
    }

    /// Runs `source` in place of every document's own scripts (`None`:
    /// their own again): for trying a port of a document's scripts
    /// without editing the document (`moosub run --scripts-override`).
    pub fn set_source_override(&mut self, source: Option<&str>) {
        self.source_override = source.map(Arc::from);
    }

    /// Lays text out (`moosub.text_outline`) with `fonts`, shared with
    /// whoever else holds them; the system's fonts alone until set.
    pub fn set_fonts(&mut self, fonts: &Fonts) {
        fonts.install(self.engine.lua());
    }

    /// Reads the video (`moosub.video_frames`) through `frames`, shared
    /// with whoever else holds them; scripts get an error until set.
    pub fn set_video_frames(&mut self, frames: &SpanFrames) {
        crate::frames::install(self.engine.lua(), frames);
    }

    /// The scripts `document` runs: its own and its includes', or the
    /// override.
    fn source(&mut self, document: &Document) -> Arc<str> {
        match &self.source_override {
            Some(source) => Arc::clone(source),
            None => Arc::from(runnable_source(document, &mut self.includes)),
        }
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    pub fn set_time_limit(&mut self, limit: Duration) {
        self.engine.set_time_limit(limit);
    }

    /// What happened since the last call, oldest first.
    pub fn take_events(&mut self) -> Vec<ScriptEvent> {
        std::mem::take(&mut self.events)
    }

    /// A host for one dump, trusting what `trust` does (or everything).
    pub fn host<'a>(&'a mut self, trust: &'a TrustStore, trust_all: bool) -> RunnerHost<'a> {
        RunnerHost {
            runner: self,
            trust,
            trust_all,
            sources: Vec::new(),
            previewing: None,
        }
    }

    /// A host for one pass of the video's preview (Python's
    /// `previewing()`): a line whose result isn't known yet shows what
    /// its script last made of it, or itself, while `background` works
    /// it out; nothing runs here. The pass's lines are what stays wanted
    /// when the host is dropped.
    pub fn previewing<'a>(
        &'a mut self,
        trust: &'a TrustStore,
        trust_all: bool,
        background: &'a mut Background,
        jobs: &'a Jobs,
    ) -> RunnerHost<'a> {
        background.start_pass();
        RunnerHost {
            runner: self,
            trust,
            trust_all,
            sources: Vec::new(),
            previewing: Some(Previewing { background, jobs }),
        }
    }

    /// Runs `job` (the preview's worker does): its events, kept in the
    /// cache, or `None` when it failed (reported).
    pub(crate) fn run_job(&mut self, job: &Job) -> Option<Vec<SubtitleLine>> {
        let target = ScriptLine {
            line: &job.line,
            info: &job.info,
            language: &job.language,
            style: job.style.as_ref(),
            video: job.video.as_deref(),
            video_crop: job.video_crop,
        };
        match self.run(&job.source, &job.digest, target) {
            Ok(events) => {
                if let Some(cache) = self.cache.as_mut() {
                    cache.put(&job.key, &events);
                }
                Some(events)
            }
            Err(message) => {
                self.report(&message);
                None
            }
        }
    }

    /// Reports `message` unless it was already.
    pub fn report(&mut self, message: &str) {
        if self.reported.contains(message) {
            return;
        }
        if self.reported.len() >= REPORTS_KEPT {
            self.reported.clear();
        }
        self.reported.insert(message.to_owned());
        self.events.push(ScriptEvent::Failed(message.to_owned()));
    }

    /// The problems `document`'s own `lint` finds in a line, when its
    /// scripts are trusted and have one; one that fails finds none.
    pub fn lint(
        &mut self,
        document: &Document,
        input: LintInput<'_>,
        trust: &TrustStore,
        trust_all: bool,
    ) -> Vec<LintProblem> {
        self.lint_lines(document, [input], trust, trust_all)
            .pop()
            .unwrap_or_default()
    }

    /// [`Self::lint`] for each of `inputs`, in their order: the scripts
    /// are found, and the context shared, once for all of them.
    pub fn lint_lines<'i>(
        &mut self,
        document: &Document,
        inputs: impl IntoIterator<Item = LintInput<'i>>,
        trust: &TrustStore,
        trust_all: bool,
    ) -> Vec<Vec<LintProblem>> {
        let inputs: Vec<LintInput<'i>> = inputs.into_iter().collect();
        let none = || vec![Vec::new(); inputs.len()];
        let source = self.source(document);
        if source.trim().is_empty() {
            return none();
        }
        let digest = source_digest(&source);
        if !(trust_all || trust.is_trusted(&digest)) {
            return none();
        }
        let Ok(checker) = self.function(&source, &digest, DOCUMENT_CHECKER) else {
            return none();
        };
        let styles = self.includes.styles_in_effect(document);
        let engine = &self.engine;
        let lua = engine.lua();
        let mut failures = Vec::new();
        let found = lua.scope(|scope| {
            let context = LintContext::new(lua, scope, document, &styles)?;
            let mut found = Vec::new();
            for &input in &inputs {
                let problems = match document.subs.get(input.index) {
                    Some(line) => context
                        .at(scope, document, input)
                        .and_then(|context| engine.call(&checker, context))
                        .map_err(|e| engine::message(&e))
                        .and_then(|v| problems(&line.text, v))
                        .unwrap_or_else(|message| {
                            failures.push(message);
                            Vec::new()
                        }),
                    None => Vec::new(),
                };
                found.push(problems);
            }
            Ok(found)
        });
        let found = found.unwrap_or_else(|error| {
            failures.push(engine::message(&error));
            none()
        });
        // Python logs every failing line checker; `report` says each
        // message once.
        for message in failures {
            self.report(&format!("Line checker failed: {message}"));
        }
        found
    }

    fn function(&mut self, source: &str, digest: &str, name: &str) -> Result<Function, String> {
        let namespace = self.engine.namespace(digest, source)?;
        match namespace.get::<Value>(name) {
            Ok(Value::Function(function)) => Ok(function),
            _ => Err(format!("no function {name} in the scripts")),
        }
    }

    /// What calling `name` reaches, worked out once per version of the
    /// scripts; the versions are forgotten as the engine's namespaces are.
    fn reach(&mut self, source: &str, digest: &str, name: &str) -> &str {
        if !self.reaches.contains_key(digest) {
            if self.reaches.len() >= engine::KEPT {
                self.reaches.clear();
            }
            self.reaches.insert(digest.to_owned(), HashMap::new());
        }
        let names = self.reaches.get_mut(digest).expect("inserted above");
        if !names.contains_key(name) {
            names.insert(name.to_owned(), reach_digest(source, name));
        }
        &names[name]
    }

    fn remember(&mut self, key: String, lines: Arc<[SubtitleLine]>) {
        if self.results.len() >= RESULTS_KEPT
            && let Some(oldest) = self.order.pop_front()
        {
            self.results.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.results.insert(key, lines);
    }

    /// Runs `target`'s postprocess: its events, or why it failed.
    fn run(
        &mut self,
        source: &str,
        digest: &str,
        target: ScriptLine<'_>,
    ) -> Result<Vec<SubtitleLine>, String> {
        let line = target.line;
        let postprocess = &line.extras().postprocess;
        let name = call_name(postprocess);
        let call = parse_call(postprocess).map_err(|e| format!("Script {name} failed: {e}"))?;
        let function = self
            .function(source, digest, &call.name)
            .map_err(|e| format!("Script {name}: {e}"))?;
        let engine = &self.engine;
        let lua = engine.lua();
        let returned = lua
            .scope(|scope| {
                let target = scope.create_userdata(target)?;
                engine.call(&function, (target, engine::arguments(lua, &call)?))
            })
            .map_err(|e| format!("Script {name} failed: {}", engine::message(&e)))?;
        line::events(line, returned).map_err(|e| format!("Script {name}: {e}"))
    }
}

/// [`ScriptRunner`] as a dump's [`ScriptHost`].
#[derive(Debug)]
pub struct RunnerHost<'a> {
    runner: &'a mut ScriptRunner,
    trust: &'a TrustStore,
    trust_all: bool,
    /// What each owner's lines are run with, by the owner's address:
    /// owners don't move while a dump runs.
    sources: Vec<Owner>,
    /// Within a preview pass: where a line not worked out yet goes.
    previewing: Option<Previewing<'a>>,
}

/// An owner's scripts and their digest, and the video its lines see.
#[derive(Debug)]
struct Owner {
    address: usize,
    source: Arc<str>,
    digest: Arc<str>,
    video: Option<String>,
    video_crop: Option<Crop>,
}

/// A preview pass's worker, and the jobs' poster it reports through.
#[derive(Debug)]
struct Previewing<'a> {
    background: &'a mut Background,
    jobs: &'a Jobs,
}

impl Drop for RunnerHost<'_> {
    fn drop(&mut self) {
        if let Some(previewing) = self.previewing.take() {
            previewing.background.end_pass();
        }
    }
}

impl RunnerHost<'_> {
    /// What happened in the runner since the last call, oldest first (see
    /// [`ScriptRunner::take_events`]): for a caller that holds the host
    /// for a whole dump and wants what went wrong at the end.
    pub fn take_events(&mut self) -> Vec<ScriptEvent> {
        self.runner.take_events()
    }

    fn source_of(&mut self, owner: &Document) -> usize {
        let address = std::ptr::from_ref(owner) as usize;
        if let Some(at) = self.sources.iter().position(|o| o.address == address) {
            return at;
        }
        let runner = &mut *self.runner;
        let source = runner.source(owner);
        let digest = source_digest(&source);
        // from the header as it is now, as Python's (an exported copy
        // of a document doesn't carry its remembered entries)
        let video = build_video_entries(&owner.script_info, owner.source_path.as_deref())
            .into_iter()
            .next()
            .map(|entry| entry.resolved_path);
        // a malformed crop is no crop, as Python's (which logs it once)
        let video_crop = video_crop_of(owner, &mut runner.includes).ok().flatten();
        self.sources.push(Owner {
            address,
            source,
            digest: Arc::from(digest),
            video,
            video_crop,
        });
        self.sources.len() - 1
    }
}

impl ScriptHost for RunnerHost<'_> {
    fn expand(
        &mut self,
        owner: &Document,
        line: &SubtitleLine,
        language: &str,
    ) -> Vec<SubtitleLine> {
        if !is_postprocessed(line) {
            return vec![line.clone()];
        }
        let at = self.source_of(owner);
        let Owner {
            source,
            digest,
            video,
            video_crop,
            ..
        } = &self.sources[at];
        let runner = &mut *self.runner;
        if !(self.trust_all || self.trust.is_trusted(digest)) {
            if !runner.untrusted_reported.contains(&**digest) {
                if runner.untrusted_reported.len() >= REPORTS_KEPT {
                    runner.untrusted_reported.clear();
                }
                runner.untrusted_reported.insert(digest.to_string());
                runner.events.push(ScriptEvent::Untrusted);
            }
            return vec![line.clone()];
        }
        let postprocess = &line.extras().postprocess;
        let style = style_of(owner, &line.style, &mut runner.includes);
        let reach = runner.reach(source, digest, call_name(postprocess));
        let key = script_cache::key(
            KeyParts {
                code: &CODE,
                reach,
                postprocess,
                language,
                script_info: &owner.script_info,
                style: style.as_deref(),
            },
            line,
        );
        let mut known = runner.results.get(&key).cloned();
        if known.is_none()
            && let Some(lines) = runner.cache.as_mut().and_then(|cache| cache.get(&key))
        {
            let lines: Arc<[SubtitleLine]> = Arc::from(lines);
            runner.remember(key.clone(), Arc::clone(&lines));
            known = Some(lines);
        }
        if let Some(previewing) = self.previewing.as_mut() {
            let background = &mut *previewing.background;
            if known.is_none()
                && let Some(lines) = background.take_done(&key)
            {
                runner.remember(key.clone(), Arc::clone(&lines));
                known = Some(lines);
            }
            let name = call_name(postprocess);
            let who = (std::ptr::from_ref(owner) as usize, line.id);
            if let Some(known) = known {
                background.show(who, name, Arc::clone(&known));
                return known.to_vec();
            }
            let job = || Job {
                key: key.clone(),
                source: Arc::clone(source),
                digest: Arc::clone(digest),
                line: line.clone(),
                language: language.to_owned(),
                style: style.as_deref().cloned(),
                info: owner.script_info.clone(),
                video: video.clone(),
                video_crop: *video_crop,
            };
            if background.want(&key, job, previewing.jobs) {
                return vec![line.clone()];
            }
            return background
                .shown(who, name)
                .map_or_else(|| vec![line.clone()], |lines| lines.to_vec());
        }
        if let Some(known) = known {
            return known.to_vec();
        }
        let target = ScriptLine {
            line,
            info: &owner.script_info,
            language,
            style: style.as_deref(),
            video: video.as_deref(),
            video_crop: *video_crop,
        };
        match runner.run(source, digest, target) {
            Ok(events) => {
                if let Some(cache) = runner.cache.as_mut() {
                    cache.put(&key, &events);
                }
                runner.remember(key, Arc::from(events.as_slice()));
                events
            }
            Err(message) => {
                runner.report(&message);
                vec![line.clone()]
            }
        }
    }

    fn report(&mut self, message: &str) {
        self.runner.report(message);
    }
}

/// The style a line is in: the owner's own, or one its includes bring.
fn style_of<'d>(
    owner: &'d Document,
    name: &str,
    includes: &mut IncludeCache,
) -> Option<std::borrow::Cow<'d, AssStyle>> {
    if let Some(style) = owner.styles.iter().find(|s| s.name == name) {
        return Some(std::borrow::Cow::Borrowed(style));
    }
    includes
        .styles_in_effect(owner)
        .into_iter()
        .find(|s| s.name == name)
        .map(std::borrow::Cow::Owned)
}

/// The functions a document's `[scripts]` define for the editor to
/// call, and what they get and return.
pub(crate) const HOOKS: Group = Group {
    title: "Document script hooks",
    module: "moosub",
    doc: "A document's `[scripts]` section is Lua that runs once when the \
          scripts are trusted and again after each change to them, defining global functions. The editor calls \
          two kinds of them: postprocess functions, which lines name, and \
          `lint`. See the introduction for a worked example of each.",
    aliases: &[
        Alias {
            name: "moosub.Postprocess",
            scope: Scope::Script,
            since: 1,
            doc: "A global function a line names in its `postprocess` field, \
                  called when the document is exported or previewed. It \
                  gets the line and the call's arguments and returns the \
                  events that replace the line: none, one or many. An \
                  empty list shows nothing.\n\n\
                  A line's `postprocess: shadowed(dx=4)` calls \
                  `shadowed(line, {dx = 4})`; a bare `postprocess: shadowed` \
                  calls it with an empty table. It runs once per exported \
                  language, and results are cached by what went into the \
                  call (the line, the arguments and the code the function \
                  can reach), so it must return the same events for the \
                  same input: no `math.random` without a fixed seed, no \
                  `os.time`.\n\n\
                  When it raises an error, runs past the time limit or \
                  returns something that isn't a list of events, the line \
                  shows as written and the editor says `Script <name> \
                  failed: <message>`, once per message.",
            ty: "fun(line: moosub.ScriptLine, args: moosub.Args): moosub.Event[]",
        },
        Alias {
            name: "moosub.Checker",
            scope: Scope::Both,
            since: 1,
            doc: "A line checker: a document script's global `lint`, or a \
                  function given to `moosub.lint` by a plugin. The editor \
                  calls it for each line it checks, with a context that \
                  describes the line and its document, and lists the \
                  problems it returns next to its own.\n\n\
                  It runs often, after every edit, so keep it fast. One \
                  that raises an error finds nothing for that line, and the \
                  editor says `Line checker failed: <message>` once per \
                  message.",
            ty: "fun(context: moosub.LintContext): moosub.Problem[]",
        },
        Alias {
            name: "moosub.TextChecker",
            scope: Scope::Plugin,
            since: 2,
            doc: "A text checker: a function given to `moosub.lint_text` by \
                  a plugin. It gets a line's text and the language it is \
                  checked as, and returns the problems in it.\n\n\
                  It runs often, after every edit and keystroke, so keep it \
                  fast. One that raises an error finds nothing, and the \
                  editor says `Text checker failed: <message>` once per \
                  message.",
            ty: "fun(text: string, language: string): moosub.Problem[]",
        },
        Alias {
            name: "moosub.KeyHandler",
            scope: Scope::Plugin,
            since: 8,
            doc: "A key handler: a function given to `moosub.on(\"key\", ...)` \
                  by a plugin. The editor calls it after every finished key \
                  chord, so keep it fast. One that raises an error is told \
                  about as `Key handler failed: <message>`, once per message.",
            ty: "fun(press: moosub.KeyPress)",
        },
    ],
    functions: &[],
    fields: &[],
    classes: &[
        Class {
            name: "moosub.Args",
            scope: Scope::Script,
            since: 1,
            doc: "A postprocess call's arguments, as one table: positional \
                  ones from 1, named ones by name. `f(1.5, \"a\", dy=7)` \
                  gives `{1.5, \"a\", dy = 7}`. The call uses Python's \
                  literal syntax, so older script files keep \
                  working: numbers, strings in either quote, `True`, \
                  `False`, `None` (or `true`, `false`, `nil`), and lists \
                  or tuples of these, which become tables. `None` becomes \
                  nil, so a named argument given as `None` reads as absent.",
            fields: &[Field::index(
                "[string|integer]",
                "any",
                "An argument: positional ones from 1, named ones by name.",
                Scope::Script,
            )],
            methods: &[],
        },
        Class {
            name: "moosub.LintContext",
            scope: Scope::Both,
            since: 1,
            doc: "What a line checker gets: the line, where it is, and its \
                  document. Within one pass over a document the same table \
                  serves every line, with the line's fields changed: don't \
                  keep it, or its views, past the call.",
            fields: lua_fields![scope Both since 1;
                /// The line being checked.
                line: "moosub.Line",
                /// Its number, from 1.
                index: "integer",
                /// The language being checked.
                language: "string",
                /// Every line of the document, read-only, from 1 (`#lines`,
                /// `lines[i]`, `ipairs`).
                lines: "moosub.Line[]",
                /// The document's `[Script Info]`, key to value.
                script_info: "table<string, string>",
                /// The styles lines can use, by name: the document's own,
                /// and its includes' it lacks (only its own while an
                /// include can't be read).
                styles: "table<string, moosub.Style>",
                /// The video's scene changes, in ms, sorted; empty without a
                /// video.
                scene_changes_ms: "integer[]",
                /// When each video frame starts, in ms, sorted; empty without
                /// a video.
                frame_times_ms: "integer[]";
                scope Plugin since 2;
                /// The line's text as autobreak would break it to fit the
                /// room between the margins, with a literal backslash and
                /// `n` for each soft break; nil when the line needs none,
                /// or when no measurer is loaded (no fonts). Only a
                /// plugin's checker has it.
                soft_broken: "fun(): string?"
            ],
            methods: &[],
        },
        Class {
            name: "moosub.Problem",
            scope: Scope::Both,
            since: 1,
            doc: "A problem a checker found, as a table: the span of the \
                  line's text it is about, why, and optionally the text \
                  that should replace the span. Spans are byte positions \
                  as `string.find` returns them, so `first, last = \
                  text:find(...)` fits as is. Positions past the text are \
                  clamped to it.",
            fields: lua_fields![scope Both since 1;
                /// Where the span starts: a byte position, from 1.
                first: "integer",
                /// Where it ends: the position of its last byte, inclusive.
                /// `last = first - 1` is an empty span at `first`.
                last: "integer",
                /// What is wrong, shown to the user.
                message: "string",
                /// What the span should be instead, when that is safe to
                /// apply without looking (`:fix` applies it).
                fix: "string?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.DocumentProblem",
            scope: Scope::Plugin,
            since: 7,
            doc: "A problem `cx:problems()` found: a `moosub.Problem` and \
                  the line it is on.",
            fields: lua_fields![scope Plugin since 7;
                /// The line, from 1.
                line: "integer",
                /// Where the span starts in the line's text: a byte
                /// position, from 1.
                first: "integer",
                /// Where it ends: the position of its last byte,
                /// inclusive.
                last: "integer",
                /// What is wrong.
                message: "string",
                /// What the span should be instead, if that is safe to
                /// apply without looking.
                fix: "string?",
            ],
            methods: &[],
        },
    ],
};

/// What a `lint` gets: `context.line`, `context.lines` (a view),
/// `context.index` (from 1), `context.language`, `context.script_info`,
/// `context.styles` (by name), `context.scene_changes_ms` and
/// `context.frame_times_ms` (views too). One table serves every line of
/// a pass over a document: the document's parts are set once, the line's
/// for each line.
pub(crate) struct LintContext(Table);

impl LintContext {
    pub(crate) fn new<'s, 'a: 's>(
        lua: &mlua::Lua,
        scope: &'s mlua::Scope<'s, 'a>,
        document: &'a Document,
        styles: &[AssStyle],
    ) -> mlua::Result<Self> {
        let context = lua.create_table()?;
        context.set(
            "lines",
            scope.create_userdata(Lines(document.subs.lines()))?,
        )?;
        context.set(
            "script_info",
            lua.create_table_from(document.script_info.iter().map(|(k, v)| (k, v.as_str())))?,
        )?;
        let by_name = lua.create_table()?;
        for style in styles {
            by_name.set(style.name.as_str(), line::style_table(lua, style)?)?;
        }
        context.set("styles", by_name)?;
        Ok(Self(context))
    }

    /// The context for `input`'s line.
    pub(crate) fn at<'s, 'a: 's>(
        &self,
        scope: &'s mlua::Scope<'s, 'a>,
        document: &'a Document,
        input: LintInput<'a>,
    ) -> mlua::Result<&Table> {
        let context = &self.0;
        let line = document.subs.lines().get(input.index);
        context.set("line", line.map(|line| line::LineView(Arc::clone(line))))?;
        context.set("index", input.index + 1)?;
        context.set("language", input.language)?;
        context.set(
            "scene_changes_ms",
            scope.create_userdata(Times(input.scene_changes_ms))?,
        )?;
        context.set(
            "frame_times_ms",
            scope.create_userdata(Times(input.frame_times_ms))?,
        )?;
        let soft_broken = match input.soft_broken {
            Some(SoftBroken(find)) => Some(scope.create_function(move |_, ()| Ok(find()))?),
            None => None,
        };
        context.set("soft_broken", soft_broken)?;
        Ok(context)
    }
}

/// A sorted list of times, read in place.
struct Times<'a>(&'a [i64]);

impl UserData for Times<'_> {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(mlua::MetaMethod::Index, |_, this, at: i64| {
            Ok(usize::try_from(at - 1)
                .ok()
                .and_then(|at| this.0.get(at))
                .copied())
        });
        methods.add_meta_method(mlua::MetaMethod::Len, |_, this, ()| Ok(this.0.len()));
    }
}

/// A `lint`'s problems, clamped to `text`. The reads are raw: the time
/// limit is off by now, and an `__index` could loop.
pub(crate) fn problems(text: &str, value: Value) -> Result<Vec<LintProblem>, String> {
    let Value::Table(list) = value else {
        return Err(format!("returned {}, not problems", value.type_name()));
    };
    let mut found = Vec::new();
    for item in list.sequence_values::<Table>() {
        let item = item.map_err(|e| e.to_string())?;
        let clamp = |at: i64| {
            let mut at = usize::try_from(at.max(0)).unwrap_or(0).min(text.len());
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        let from: i64 = item.raw_get("first").map_err(|e| e.to_string())?;
        let to: i64 = item.raw_get("last").map_err(|e| e.to_string())?;
        let start = clamp(from - 1);
        found.push(LintProblem {
            start,
            end: clamp(to).max(start),
            message: item.raw_get("message").map_err(|e| e.to_string())?,
            fix: item.raw_get("fix").map_err(|e| e.to_string())?,
        });
    }
    found.sort_by_key(|p| (p.start, p.end));
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_names_the_helpers_code() {
        for part in ["const GUARDS", "fn keyed_copy"] {
            assert!(HELPERS.contains(part), "{part}");
        }
        assert_eq!(
            *CODE,
            format!(
                "moosub-lua {} api{SCRIPT_API_VERSION} lua54",
                source_digest(HELPERS)
            )
        );
    }

    #[test]
    fn what_was_reported_and_reached_is_forgotten_in_time() {
        let mut runner = ScriptRunner::default();
        for at in 0..REPORTS_KEPT * 2 {
            runner.report(&format!("failed {at}"));
        }
        assert!(runner.reported.len() <= REPORTS_KEPT);
        assert_eq!(runner.take_events().len(), REPORTS_KEPT * 2);
        // forgotten, so told again
        runner.report("failed 0");
        assert_eq!(runner.take_events().len(), 1);
        for at in 0..engine::KEPT * 2 {
            runner.reach("function f() end", &format!("digest {at}"), "f");
        }
        assert!(runner.reaches.len() <= engine::KEPT);
    }
}
