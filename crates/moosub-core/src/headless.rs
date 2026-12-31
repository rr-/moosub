//! The editor with no frontend, its documents and the user's plugins,
//! driven by ex commands from a script.
//!
//! [`Headless::run`] executes a command as typed after `:` and, unless
//! told not to, waits until the background jobs it started (a plugin's,
//! say) are done and their results applied. What the commands flashed is
//! returned. Nothing is persisted: no settings, history or keymap is
//! written, and the open files only change through commands such as
//! `:w`. The bundled keymap is loaded, so `help` and `keys` show keys. A popup a command opens is closed and printed as its title,
//! then its rows.
//!
//! Seams for the rounds not landed yet, each `None` until wired:
//!
//! - plugins load through a [`PluginHost`] (the Lua round);
//! - [`Checks`] finds the problems (the problems round);
//! - [`VideoLoader`] opens the active document's media (the backend and
//!   render rounds); asked for a video without one, opening fails with
//!   "no video", as Python does when the video will not load.
//!
//! Differences from Python: opening a file that does not parse is a
//! [`HeadlessError`] (Python raises the parser's exception), and the
//! session is a value, closed by dropping it.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::app_setup::{PluginHost, load_bundled_keymap, load_persisted_settings};
use crate::cmd::{CommandError, Registry, builtin, ex};
use crate::config::Paths;
use crate::jobs::run_posted_within;
use crate::session::{Core, Session};
use crate::settings::{Settings, SettingsStore};
use crate::subtitle_files::parse_subtitles;
use crate::timing::timed;

/// How long [`Headless::wait`] sleeps at most between looks at the jobs.
pub const POLL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadlessError {
    /// The command was only whitespace and colons.
    EmptyCommand,
    /// The command's arguments did not parse: the command as given, and
    /// what was wrong with them.
    InvalidArguments { raw: String, message: String },
    /// The jobs were still running at the deadline: their footer texts.
    Timeout(String),
    /// A file would not open.
    Open { path: PathBuf, message: String },
    /// The video would not load.
    Video(String),
}

impl fmt::Display for HeadlessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyCommand => f.write_str("empty command"),
            Self::InvalidArguments { raw, message } => {
                write!(f, "invalid arguments: {raw} ({message})")
            }
            Self::Timeout(labels) => write!(f, "still running: {labels}"),
            Self::Open { path, message } => write!(f, "{}: {message}", path.display()),
            Self::Video(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for HeadlessError {}

/// A problem the editor's checks find in a line: `text[start..end]` (byte
/// offsets) is wrong because of `message`; `fix` is what it should be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineProblem {
    pub start: usize,
    pub end: usize,
    pub message: String,
    pub fix: Option<String>,
}

/// The editor's checks (punctuation, timing, reading speed, plugins'):
/// the problems round's.
pub trait Checks {
    /// What the checks find in the active document's lines, by line
    /// index; lines without problems may be left out.
    fn line_problems(&mut self, core: &Core) -> Vec<(usize, Vec<LineProblem>)>;
}

/// Opens the active document's media (its video's frames, its audio,
/// and the scene cuts when asked for): the backend's. It is called on
/// every open, as Python's session opens the media on every run.
pub trait VideoLoader {
    /// Why the video would not load, if it would not; fatal only when
    /// [`Options::video`] asks for the video.
    fn load(&mut self, core: &mut Core) -> Result<(), String>;
}

/// What [`Headless::open`] opens with, besides the files.
#[derive(Default)]
pub struct Options<'a> {
    /// Where the user's config is; also where the settings come from when
    /// `settings` is `None`. `None`: nothing of the user's is read.
    pub paths: Option<Paths>,
    /// The settings; the user's saved ones when `None`, never written back.
    pub settings: Option<Settings>,
    /// Loads the user's plugins, as the editor does at start-up.
    pub plugins: Option<&'a mut dyn PluginHost>,
    /// Whether the active document's video must load (opening fails if
    /// it does not), and its scene cuts be found, for the commands that
    /// snap to its frames and cuts.
    pub video: bool,
    pub video_loader: Option<&'a mut dyn VideoLoader>,
    pub checks: Option<Box<dyn Checks>>,
}

impl fmt::Debug for Options<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Options")
            .field("paths", &self.paths)
            .field("plugins", &self.plugins.is_some())
            .field("video", &self.video)
            .finish_non_exhaustive()
    }
}

/// An editor with no frontend.
pub struct Headless {
    pub session: Session,
    pub registry: Registry,
    /// One message per plugin that failed to load.
    pub plugin_errors: Vec<String>,
    checks: Option<Box<dyn Checks>>,
}

impl fmt::Debug for Headless {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Headless")
            .field("session", &self.session)
            .field("plugin_errors", &self.plugin_errors)
            .finish_non_exhaustive()
    }
}

impl Headless {
    /// Opens `paths`, the first one active.
    pub fn open<P: AsRef<Path>>(paths: &[P], options: Options<'_>) -> Result<Self, HeadlessError> {
        let Options {
            paths: config,
            settings,
            plugins,
            video,
            video_loader,
            checks,
        } = options;
        let settings = settings.unwrap_or_else(|| {
            timed("loading the settings", || {
                config.as_ref().map_or_else(Settings::default, |config| {
                    load_persisted_settings(config).value
                })
            })
        });
        let mut core = Core::new(SettingsStore::new(settings));
        core.paths = config;
        for path in paths {
            let path = path.as_ref();
            timed(&format!("opening {}", path.display()), || {
                open_file(&mut core, path)
            })?;
        }
        let mut registry = Registry::new();
        builtin::register(&mut registry).expect("the builtin commands have distinct names");
        let plugins_dir = core.paths.as_ref().map(Paths::plugins_dir);
        let plugin_errors = plugins.map_or_else(Vec::new, |host| {
            timed("loading the plugins", || {
                host.load(plugins_dir.as_deref(), &mut core, &mut registry)
            })
        });
        // the bundled keys, so `help` and `keys` know them (the user's
        // own file is not read: nothing here persists)
        let (keymap, _skipped) = load_bundled_keymap(&registry);
        core.editor.keymap = Arc::new(keymap);
        // Python's session opens the active document's media on every
        // run; `video` makes a video with no frames fatal.
        let loaded = video_loader.map_or_else(
            || Err("no video".to_owned()),
            |l| timed("opening the media", || l.load(&mut core)),
        );
        if video {
            loaded.map_err(HeadlessError::Video)?;
        }
        Ok(Self {
            session: Session::new(core),
            registry,
            plugin_errors,
            checks,
        })
    }

    pub fn core(&self) -> &Core {
        &self.session.core
    }

    pub fn core_mut(&mut self) -> &mut Core {
        &mut self.session.core
    }

    /// Runs `command` as typed after `:` (`%s/a/b/g`, `3d`, `w`), then, if
    /// `wait`, waits for the background jobs; what was flashed meanwhile,
    /// oldest first. A command that fails says so in a message, as it
    /// would in the footer; only arguments it cannot parse are an error.
    pub fn run(
        &mut self,
        command: &str,
        wait: bool,
        timeout: Option<Duration>,
    ) -> Result<Vec<String>, HeadlessError> {
        let raw = command.trim().trim_start_matches(':').trim();
        if raw.is_empty() {
            return Err(HeadlessError::EmptyCommand);
        }
        let core = &mut self.session.core;
        let outer = core.editor.flash_log.replace(Vec::new());
        let mut result = match ex::execute(core, &self.registry, raw) {
            Ok(()) => Ok(()),
            Err(CommandError::Args { command, message }) => {
                let usage = self
                    .registry
                    .resolve_ex(&command)
                    .map(|id| &self.registry.entry(id).spec.usage)
                    .ok()
                    .filter(|usage| !usage.is_empty() && !message.contains("usage:"));
                let message = match usage {
                    Some(usage) => format!("{message}; usage: {usage}"),
                    None => message,
                };
                Err(HeadlessError::InvalidArguments {
                    raw: raw.to_owned(),
                    message,
                })
            }
            Err(error) => {
                core.editor.flash(error.to_string());
                Ok(())
            }
        };
        if result.is_ok() {
            result = if wait {
                self.wait(timeout)
            } else {
                self.pump();
                Ok(())
            };
        }
        let core = &mut self.session.core;
        let mut messages = std::mem::replace(&mut core.editor.flash_log, outer).unwrap_or_default();
        // a popup (`:help`, `:set all`, `:bindings`) has no screen to
        // open on: its title and rows are what the command said
        if let Some(overlay) = core.editor.modal.overlay.take() {
            core.editor.exit_overlay_mode();
            messages.push(overlay.title);
            messages.extend(overlay.rows);
        }
        result.map(|()| messages)
    }

    /// Applies what the background jobs post until none is left running;
    /// [`HeadlessError::Timeout`] after `timeout`.
    pub fn wait(&mut self, timeout: Option<Duration>) -> Result<(), HeadlessError> {
        let deadline = timeout.map(|timeout| Instant::now() + timeout);
        loop {
            self.pump();
            let progress = &self.session.core.editor.services.jobs.progress;
            if progress.is_empty() {
                return Ok(());
            }
            let mut delay = POLL;
            if let Some(deadline) = deadline {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    let labels: Vec<String> =
                        progress.items().iter().map(ToString::to_string).collect();
                    return Err(HeadlessError::Timeout(labels.join(", ")));
                }
                delay = delay.min(remaining);
            }
            run_posted_within(&mut self.session.core, delay);
        }
    }

    /// One loop turn: what was posted runs and the queued events are
    /// delivered. Subscribers that never settle are flashed about.
    fn pump(&mut self) {
        if let Err(runaway) = self.session.pump() {
            self.session.core.editor.flash(runaway.to_string());
        }
    }

    /// What the editor's checks find in the active document, by line
    /// number from 1, as in the grid; lines without problems are left out.
    pub fn problems(&mut self) -> BTreeMap<usize, Vec<LineProblem>> {
        let Some(checks) = self.checks.as_mut() else {
            return BTreeMap::new();
        };
        if self.session.core.documents.active().is_none() {
            return BTreeMap::new();
        }
        checks
            .line_problems(&self.session.core)
            .into_iter()
            .filter(|(_, problems)| !problems.is_empty())
            .map(|(index, problems)| (index + 1, problems))
            .collect()
    }
}

/// Opens the subtitle file at `path` in a new tab, remembering what is on
/// disk for `:w` to compare with.
fn open_file(core: &mut Core, path: &Path) -> Result<usize, HeadlessError> {
    let error = |message: String| HeadlessError::Open {
        path: path.to_owned(),
        message,
    };
    let data = fs::read(path).map_err(|e| error(e.to_string()))?;
    let document = parse_subtitles(&data, path).map_err(|e| error(e.to_string()))?;
    let index = core.open(document);
    let open = core.documents.get_mut(index).expect("just opened");
    open.sync
        .remember(&open.document, &mut open.history, Some(&data));
    Ok(index)
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;
    use crate::cmd::{
        ArgError, Argv, CommandResult, Handler, ParseArgs, Spec, Top, TopLevel, no_args,
    };
    use crate::document::{Document, SubsNamespace, SubtitleLine};
    use crate::subtitle_files::load_subtitles;
    use crate::test_support::TempDir;

    /// `subs.ass` with `line 0` to `line 2`.
    fn subtitles(dir: &TempDir) -> PathBuf {
        let path = dir.path().join("subs.ass");
        let mut core = Core::default();
        let mut document = Document::new();
        document.subs = SubsNamespace::new(
            (0..3)
                .map(|i| SubtitleLine::with_text(&format!("line {i}")))
                .collect(),
        );
        core.open(document);
        let mut registry = Registry::new();
        builtin::register(&mut registry).unwrap();
        ex::execute(&mut core, &registry, &format!("w {}", path.display())).unwrap();
        path
    }

    fn texts(path: &Path) -> Vec<String> {
        let document = load_subtitles(path).unwrap();
        document
            .subs
            .lines()
            .iter()
            .map(|line| line.text.clone())
            .collect()
    }

    fn open(path: &Path) -> Headless {
        Headless::open(&[path], options()).unwrap()
    }

    /// Registers the stand-ins of the Lua commands (`d` and the like).
    struct StandIns;

    impl PluginHost for StandIns {
        fn load(&mut self, _: Option<&Path>, _: &mut Core, registry: &mut Registry) -> Vec<String> {
            crate::cmd::testing::register_stand_ins(registry);
            Vec::new()
        }
    }

    fn options<'a>() -> Options<'a> {
        Options {
            settings: Some(Settings::default()),
            // a zero-sized host: nothing is leaked
            plugins: Some(Box::leak(Box::new(StandIns))),
            ..Options::default()
        }
    }

    /// A command that works on a thread, as a plugin's does: progress
    /// until the result is applied on the loop's thread.
    struct SlowJob(Duration);

    impl ParseArgs for SlowJob {
        type Args<'a> = ();

        fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
            no_args(argv)
        }
    }

    impl TopLevel for SlowJob {
        fn run(&self, top: Top<'_>, _: Option<u32>, (): ()) -> CommandResult {
            let editor = &mut top.core.editor;
            let poster = editor.services.jobs.poster();
            let progress = poster.progress.start("slow_job");
            let seconds = self.0;
            thread::spawn(move || {
                thread::sleep(seconds);
                poster.post(move |core| {
                    progress.finish();
                    core.editor.flash("slow_job: done");
                    Ok(())
                });
            });
            editor.flash("slow_job: starting");
            Ok(())
        }
    }

    /// The user's plugins: `slow_job`, and the broken ones' errors.
    struct Plugins {
        seconds: Duration,
        errors: Vec<String>,
    }

    impl PluginHost for Plugins {
        fn load(&mut self, _: Option<&Path>, _: &mut Core, registry: &mut Registry) -> Vec<String> {
            crate::cmd::testing::register_stand_ins(registry);
            registry
                .register(
                    Spec::new("slow_job"),
                    Handler::top_level(SlowJob(self.seconds)),
                )
                .unwrap();
            std::mem::take(&mut self.errors)
        }
    }

    fn with_job(path: &Path, seconds: Duration, config: &TempDir) -> Headless {
        let mut plugins = Plugins {
            seconds,
            errors: Vec::new(),
        };
        Headless::open(
            &[path],
            Options {
                paths: Some(Paths::under(config.path())),
                plugins: Some(&mut plugins),
                ..options()
            },
        )
        .unwrap()
    }

    #[test]
    fn run_returns_what_the_command_flashed() {
        let dir = TempDir::new();
        let mut bsub = open(&subtitles(&dir));
        assert_eq!(
            bsub.run(":nosuchcmd", true, None).unwrap(),
            ["Unknown command: nosuchcmd"]
        );
    }

    #[test]
    fn run_prints_a_popup_and_closes_it() {
        let dir = TempDir::new();
        let mut bsub = open(&subtitles(&dir));
        let lines = bsub.run("help undo", true, None).unwrap();
        assert_eq!(lines[..2], ["Help: undo", "usage: undo"]);
        assert!(bsub.session.core.editor.modal.overlay.is_none());
        let lines = bsub.run("set all", true, None).unwrap();
        assert!(
            lines.iter().any(|line| line.contains("scrolloff")),
            "{lines:?}"
        );
    }

    #[test]
    fn run_edits_and_writes_the_open_file() {
        let dir = TempDir::new();
        let path = subtitles(&dir);
        let mut bsub = open(&path);
        bsub.run("1d", true, None).unwrap();
        bsub.run("w", true, None).unwrap();
        assert_eq!(texts(&path), ["line 1", "line 2"]);
    }

    #[test]
    fn nothing_is_written_without_a_command() {
        let dir = TempDir::new();
        let path = subtitles(&dir);
        let before = fs::read(&path).unwrap();
        let mut bsub = open(&path);
        bsub.run("1d", true, None).unwrap();
        drop(bsub);
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn run_rejects_an_empty_command() {
        let dir = TempDir::new();
        let mut bsub = open(&subtitles(&dir));
        assert_eq!(
            bsub.run(" : ", true, None),
            Err(HeadlessError::EmptyCommand)
        );
    }

    #[test]
    fn run_waits_for_a_plugin_job() {
        let (dir, config) = (TempDir::new(), TempDir::new());
        let mut bsub = with_job(&subtitles(&dir), Duration::from_millis(200), &config);
        assert_eq!(bsub.plugin_errors, Vec::<String>::new());
        assert_eq!(
            bsub.run("slow_job", true, None).unwrap(),
            ["slow_job: starting", "slow_job: done"]
        );
        assert!(bsub.core().editor.services.jobs.progress.is_empty());
    }

    #[test]
    fn run_without_waiting_leaves_the_job_running() {
        let (dir, config) = (TempDir::new(), TempDir::new());
        let mut bsub = with_job(&subtitles(&dir), Duration::from_millis(200), &config);
        assert_eq!(
            bsub.run("slow_job", false, None).unwrap(),
            ["slow_job: starting"]
        );
        assert!(!bsub.core().editor.services.jobs.progress.is_empty());
        bsub.wait(None).unwrap();
        assert!(bsub.core().editor.services.jobs.progress.is_empty());
    }

    #[test]
    fn wait_gives_up_after_its_timeout() {
        let (dir, config) = (TempDir::new(), TempDir::new());
        let mut bsub = with_job(&subtitles(&dir), Duration::from_secs(1), &config);
        let error = bsub
            .run("slow_job", true, Some(Duration::from_millis(50)))
            .unwrap_err();
        assert_eq!(error.to_string(), "still running: slow_job…");
        bsub.wait(None).unwrap();
    }

    #[test]
    fn a_broken_plugin_is_reported() {
        let (dir, config) = (TempDir::new(), TempDir::new());
        let mut plugins = Plugins {
            seconds: Duration::ZERO,
            errors: vec!["broken.lua: nope".to_owned()],
        };
        let bsub = Headless::open(
            &[subtitles(&dir)],
            Options {
                paths: Some(Paths::under(config.path())),
                plugins: Some(&mut plugins),
                ..options()
            },
        )
        .unwrap();
        assert_eq!(bsub.plugin_errors, ["broken.lua: nope"]);
    }

    #[test]
    fn plugins_can_be_left_out() {
        let dir = TempDir::new();
        let mut bsub = open(&subtitles(&dir));
        assert_eq!(
            bsub.run("slow_job", true, None).unwrap(),
            ["Unknown command: slow_job"]
        );
    }

    #[test]
    fn video_needs_a_video() {
        let dir = TempDir::new();
        let error = Headless::open(
            &[subtitles(&dir)],
            Options {
                video: true,
                ..options()
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("video"), "{error}");
    }

    struct Oops;

    impl Checks for Oops {
        fn line_problems(&mut self, core: &Core) -> Vec<(usize, Vec<LineProblem>)> {
            let subs = &core.documents.active().unwrap().document.subs;
            subs.lines()
                .iter()
                .enumerate()
                .map(|(index, line)| {
                    let found = line.text.find("oops").map(|start| LineProblem {
                        start,
                        end: start + 4,
                        message: "oops".to_owned(),
                        fix: None,
                    });
                    (index, found.into_iter().collect())
                })
                .collect()
        }
    }

    #[test]
    fn problems_are_numbered_like_the_grid() {
        let dir = TempDir::new();
        let mut bsub = Headless::open(
            &[subtitles(&dir)],
            Options {
                checks: Some(Box::new(Oops)),
                ..options()
            },
        )
        .unwrap();
        bsub.run("%s/line 1/line 1 oops/", true, None).unwrap();
        let problems: Vec<(usize, Vec<String>)> = bsub
            .problems()
            .into_iter()
            .map(|(number, found)| (number, found.into_iter().map(|p| p.message).collect()))
            .collect();
        assert_eq!(problems, [(2, vec!["oops".to_owned()])]);
    }

    #[test]
    fn the_bundled_keymap_is_loaded() {
        let dir = TempDir::new();
        let bsub = open(&subtitles(&dir));
        assert!(bsub.core().editor.keymap.iter().next().is_some());
    }

    #[test]
    fn run_rejects_arguments_it_cannot_parse() {
        let dir = TempDir::new();
        let mut bsub = open(&subtitles(&dir));
        assert_eq!(
            bsub.run("d foo", true, None),
            Err(HeadlessError::InvalidArguments {
                raw: "d foo".to_owned(),
                message: "unexpected argument: foo".to_owned()
            })
        );
    }

    #[test]
    fn a_file_that_will_not_open_says_which() {
        let dir = TempDir::new();
        let missing = dir.path().join("missing.ass");
        let error = Headless::open(&[&missing], options()).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with(&missing.display().to_string())
        );
    }
}
