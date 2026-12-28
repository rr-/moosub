//! The Lua side of `moosub run`: the user's plugins (moosub-lua's
//! [`Plugins`], from the config dir's `plugins`, as Python's
//! `plugins_dir()`) and the document's own `lint`, both line checkers of
//! the problems engine.
//!
//! The document's scripts are trusted as the editor's trust list says
//! (`trusted_scripts.txt` in the config dir), as it is when the listing
//! starts, so a `:trust_scripts` run by `-c` counts; so is
//! `trust_all_scripts`.
//!
//! Python logs a failing checker; here [`LuaPlugins::take_failures`]
//! has what failed, each once, for the caller to print.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use moosub_core::app_setup::PluginHost;
use moosub_core::ass::{AutoBreaker, DumpError, DumpOptions, dump_ass};
use moosub_core::autobreak::MeasurerSlot;
use moosub_core::cmd::Registry;
use moosub_core::document::{Document, SubtitleLine};
use moosub_core::includes::IncludeCache;
use moosub_core::key_observer::{KeyObserver, KeyPress};
use moosub_core::media::preview::{PreviewContext, PreviewScripts};
use moosub_core::media::span_frames::SpanFrames;
use moosub_core::problems::{
    DocumentLinter, Environment, LineChecker, LineContext, Problem, Reads, TextChecker,
};
use moosub_core::scripting::{TRUST_FILE, TrustStore, runnable_source, source_digest};
use moosub_core::session::Core;
use moosub_lua::{
    Background, Fonts, LintInput, LintProblem, Plugins, ScriptEvent, ScriptRunner, SoftBroken,
};

/// Loads the plugins and hands their checkers to the problems engine.
#[derive(Debug)]
pub(crate) struct LuaPlugins {
    /// The user's config dir, where the plugins keep their settings.
    config_dir: Option<PathBuf>,
    /// Whether the user's plugins load, besides the built-in commands.
    user: bool,
    plugins: Option<Rc<RefCell<Plugins>>>,
}

impl LuaPlugins {
    pub(crate) fn new(config_dir: Option<&Path>, user: bool) -> Self {
        Self {
            config_dir: config_dir.map(Path::to_path_buf),
            user,
            plugins: None,
        }
    }

    /// Why the plugins' line checkers failed since the last call.
    pub(crate) fn take_failures(&self) -> Vec<String> {
        self.plugins
            .as_ref()
            .map_or_else(Vec::new, |plugins| plugins.borrow_mut().take_failures())
    }
}

impl PluginHost for LuaPlugins {
    fn load(
        &mut self,
        dir: Option<&Path>,
        core: &mut Core,
        registry: &mut Registry,
    ) -> Vec<String> {
        let dir = dir.filter(|_| self.user);
        let plugins = Plugins::load(dir, self.config_dir.as_deref(), registry);
        let errors = plugins.errors().to_vec();
        let plugins = Rc::new(RefCell::new(plugins));
        let checker = Rc::new(PluginChecker {
            plugins: Rc::clone(&plugins),
            measurer: Rc::clone(&core.editor.services.measurer),
            broken: RefCell::new(None),
        });
        let problems = core.editor.services.problems.get_mut();
        problems.register_line_checker("plugins", checker);
        problems.register_text_checker(
            "plugins",
            Rc::new(PluginTextChecker {
                plugins: Rc::clone(&plugins),
            }),
        );
        core.editor.services.key_observer = plugins.borrow().hears_keys().then(|| {
            Rc::new(PluginKeys {
                plugins: Rc::clone(&plugins),
            }) as Rc<dyn KeyObserver>
        });
        self.plugins = Some(plugins);
        errors
    }
}

/// The plugins' `moosub.on("key", ...)` handlers as the key observer.
#[derive(Debug)]
struct PluginKeys {
    plugins: Rc<RefCell<Plugins>>,
}

impl KeyObserver for PluginKeys {
    fn pressed(&self, press: &KeyPress) {
        // a key a plugin's own command runs comes while it holds them
        if let Ok(mut plugins) = self.plugins.try_borrow_mut() {
            plugins.key_pressed(press);
        }
    }
}

/// The plugins' `moosub.lint` checkers as one line checker.
struct PluginChecker {
    plugins: Rc<RefCell<Plugins>>,
    measurer: Rc<MeasurerSlot>,
    /// The soft breaks of the last document asked about, found when a
    /// checker first wants them (they depend on all the lines).
    broken: RefCell<Option<Broken>>,
}

/// A document's soft-broken texts, by line, and which content they are
/// of.
struct Broken {
    key: (u64, usize, usize, usize),
    texts: HashMap<usize, String>,
}

impl PluginChecker {
    /// Line `context.index` as autobreak breaks it; `None` when it
    /// needs no breaks or there is no measurer.
    fn soft_broken(&self, context: &LineContext<'_>) -> Option<String> {
        let document = context.document?;
        let end = |at: Option<&Arc<SubtitleLine>>| at.map_or(0, |line| Arc::as_ptr(line).addr());
        let key = (
            context.content_version,
            context.lines.len(),
            end(context.lines.first()),
            end(context.lines.last()),
        );
        let mut broken = self.broken.borrow_mut();
        if broken.as_ref().is_none_or(|known| known.key != key) {
            let texts = self
                .measurer
                .soft_broken_texts(document, &mut IncludeCache::new())
                .unwrap_or_default();
            *broken = Some(Broken { key, texts });
        }
        broken.as_ref()?.texts.get(&context.index).cloned()
    }
}

impl LineChecker for PluginChecker {
    fn check(&self, context: &LineContext<'_>, found: &mut Vec<Problem>) {
        let Some(document) = context.document else {
            return;
        };
        let find = || self.soft_broken(context);
        let problems = self.plugins.borrow_mut().lint(
            document,
            LintInput {
                soft_broken: Some(SoftBroken(&find)),
                ..input(context, context.index)
            },
        );
        found.extend(problems.into_iter().map(problem));
    }

    fn reads(&self) -> Reads {
        // a plugin may look at any line
        Reads::Document
    }
}

/// The plugins' `moosub.lint_text` checkers as one text checker.
struct PluginTextChecker {
    plugins: Rc<RefCell<Plugins>>,
}

impl TextChecker for PluginTextChecker {
    fn check(&self, text: &str, language: &str, found: &mut Vec<Problem>) {
        let problems = self.plugins.borrow_mut().lint_text(text, language);
        found.extend(problems.into_iter().map(problem));
    }
}

/// The document's own `lint`, once its scripts are trusted.
#[derive(Debug)]
pub(crate) struct ScriptLinter {
    runner: Rc<RefCell<ScriptRunner>>,
    includes: RefCell<IncludeCache>,
}

impl ScriptLinter {
    /// Its scripts lay text out (`moosub.text_outline`) with `fonts`.
    pub(crate) fn set_fonts(&self, fonts: &Fonts) {
        self.runner.borrow_mut().set_fonts(fonts);
    }

    /// Its scripts read the video (`moosub.video_frames`) through
    /// `frames`.
    pub(crate) fn set_video_frames(&self, frames: &SpanFrames) {
        self.runner.borrow_mut().set_video_frames(frames);
    }

    pub(crate) fn new(runner: ScriptRunner) -> Self {
        Self {
            runner: Rc::new(RefCell::new(runner)),
            includes: RefCell::new(IncludeCache::new()),
        }
    }

    /// The trust file's path under `config_dir`.
    pub(crate) fn trust_path(config_dir: &Path) -> PathBuf {
        config_dir.join(TRUST_FILE)
    }

    /// Why the document's scripts failed since the last call.
    pub(crate) fn take_failures(&self) -> Vec<String> {
        let events = self.runner.borrow_mut().take_events();
        events
            .into_iter()
            .filter_map(|event| match event {
                ScriptEvent::Failed(message) => Some(message),
                ScriptEvent::Untrusted => None,
            })
            .collect()
    }
}

/// The document's scripts for the video's preview: the linter's runner,
/// trusting what it trusts. With a [`Background`] (a live preview) the
/// scripts not worked out yet run there and the dump doesn't wait; without
/// (a screenshot's) it does.
#[derive(Debug)]
pub(crate) struct ScriptPreview {
    linter: Rc<ScriptLinter>,
    background: Option<RefCell<Background>>,
}

impl ScriptPreview {
    pub(crate) fn new(linter: Rc<ScriptLinter>, background: Option<Background>) -> Self {
        Self {
            linter,
            background: background.map(RefCell::new),
        }
    }
}

impl PreviewScripts for ScriptPreview {
    fn dump(
        &self,
        document: &Document,
        includes: &mut IncludeCache,
        options: DumpOptions<'_>,
        context: PreviewContext<'_>,
    ) -> Result<String, DumpError> {
        let DumpOptions {
            autobreak, export, ..
        } = options;
        let PreviewContext {
            trust,
            trust_all,
            jobs,
        } = context;
        let mut runner = self.linter.runner.borrow_mut();
        let mut background = self.background.as_ref().map(RefCell::borrow_mut);
        let mut host = match background.as_deref_mut() {
            Some(background) => runner.previewing(trust, trust_all, background, jobs),
            None => runner.host(trust, trust_all),
        };
        let options = DumpOptions {
            autobreak: autobreak.map(|breaker| -> &mut dyn AutoBreaker { breaker }),
            scripts: Some(&mut host),
            export,
        };
        dump_ass(document, includes, options)
    }

    fn take_reports(&self) -> Vec<String> {
        let events = self.linter.runner.borrow_mut().take_events();
        let untrusted = events.contains(&ScriptEvent::Untrusted);
        let mut reports: Vec<String> = events
            .into_iter()
            .filter_map(|event| match event {
                ScriptEvent::Failed(message) => Some(format!("Script failed: {message}")),
                ScriptEvent::Untrusted => None,
            })
            .collect();
        if untrusted {
            reports.push(
                "The document's scripts are not trusted: :trust_scripts runs them".to_owned(),
            );
        }
        reports
    }
}

impl DocumentLinter for ScriptLinter {
    fn checker_for(
        &self,
        document: &Document,
        environment: &Environment<'_>,
    ) -> Option<Rc<dyn LineChecker>> {
        let source = runnable_source(document, &mut self.includes.borrow_mut());
        if source.trim().is_empty() {
            return None;
        }
        let digest = source_digest(&source);
        let trust = environment.trust.cloned().unwrap_or_default();
        let trust_all = environment.trust_all_scripts;
        if !(trust_all || trust.is_trusted(&digest)) {
            return None;
        }
        let mut hasher = DefaultHasher::new();
        digest.hash(&mut hasher);
        Some(Rc::new(ScriptChecker {
            runner: Rc::clone(&self.runner),
            trust,
            trust_all,
            version: hasher.finish(),
            found: OnceCell::new(),
        }))
    }
}

/// A document's `lint` over all its lines at once (its context is built
/// once for them), answered line by line.
struct ScriptChecker {
    runner: Rc<RefCell<ScriptRunner>>,
    trust: TrustStore,
    trust_all: bool,
    version: u64,
    found: OnceCell<Vec<Vec<LintProblem>>>,
}

impl LineChecker for ScriptChecker {
    fn check(&self, context: &LineContext<'_>, found: &mut Vec<Problem>) {
        let Some(document) = context.document else {
            return;
        };
        let all = self.found.get_or_init(|| {
            let inputs = (0..context.lines.len()).map(|index| input(context, index));
            let mut runner = self.runner.borrow_mut();
            runner.lint_lines(document, inputs, &self.trust, self.trust_all)
        });
        if let Some(problems) = all.get(context.index) {
            found.extend(problems.iter().cloned().map(problem));
        }
    }

    fn reads(&self) -> Reads {
        Reads::Document
    }

    fn version(&self) -> u64 {
        self.version
    }
}

/// What a Lua checker gets for line `index` of `context`'s lines.
fn input<'a>(context: &LineContext<'a>, index: usize) -> LintInput<'a> {
    LintInput {
        index,
        language: context.language,
        scene_changes_ms: context.scene_changes_ms,
        frame_times_ms: context.frame_times_ms,
        soft_broken: None,
    }
}

fn problem(found: LintProblem) -> Problem {
    let problem = Problem::new(found.start, found.end, found.message);
    match found.fix {
        Some(fix) => problem.with_fix(fix),
        None => problem,
    }
}
