//! The application: the editor every frontend opens, owning the session,
//! the command registry and the setup around them: the files, the user's
//! settings and Lua plugins, the problems engine with the document's own
//! `lint`, the ffmpeg-backed media and autobreak measuring as libass
//! draws. `moosub run` and the GUI (moosub-gui) both start from
//! [`App::open`], so they check, play and break lines alike. Tests and
//! `moosub run` drive it through [`App::run`], [`Headless`]'s face.
//!
//! What fills [`Headless`]'s seams:
//!
//! - the problems engine lists the plugins' and the document's checks
//!   (see `checks`);
//! - the user's Lua plugins load, and they and the document's own `lint`
//!   check its lines (see `plugins`); [`App::take_failures`] has what
//!   failed in them;
//! - the active document's media open with ffmpeg on every open, as in
//!   Python (see `media`); [`Options::require_video`] makes a video with
//!   no frames fatal, [`Options::scene_cuts`] says how its scene cuts
//!   are found, and [`Options::player`] makes the videos play;
//! - documents are written with autobreak measuring as libass draws (see
//!   `measure`);
//! - the video shows the document's scripted lines as their scripts make
//!   them (`ScriptPreview`, the linter's runner; with a player the scripts
//!   not worked out yet run on a thread of their own).

use std::fmt;
use std::path::PathBuf;
use std::rc::Rc;

use moosub_core::app_setup::PluginHost;
use moosub_core::autobreak::TextMeasurer;
use moosub_core::cmd::Registry;
use moosub_core::config::Paths;
use moosub_core::furigana_dict;
use moosub_core::headless::{self, Headless, HeadlessError};
use moosub_core::media::host::Media;
use moosub_core::media::span_frames::{self, SpanFrames};
use moosub_core::problems::DocumentLinter;
use moosub_core::script_cache::{self, ScriptCache};
use moosub_core::scripting::TrustStore;
use moosub_core::session::{Core, Session};
use moosub_core::timing::timed;
use moosub_export::measure::VideoMeasurer;
use moosub_ffmpeg::{FfmpegSpans, Waker};
use moosub_lua::{Background, Fonts, ScriptRunner};
use moosub_render::fonts;

use crate::checks::EngineChecks;
use crate::media::FfmpegVideoLoader;
use crate::plugins::{LuaPlugins, ScriptLinter, ScriptPreview};

/// What [`App::open`] opens with, besides the files.
#[derive(Clone, Default)]
pub struct Options {
    /// Where the user's config is; `None`: nothing of the user's is read.
    pub paths: Option<Paths>,
    /// Whether the user's plugins load (the built-in Lua commands always
    /// do).
    pub plugins: bool,
    /// Whether the active document's video must load: opening fails if
    /// it does not.
    pub require_video: bool,
    /// How the video's scene cuts are found, for the checkers.
    pub scene_cuts: SceneCuts,
    /// Makes the videos play, with sound: the waker is called from the
    /// player's thread after each event, for a frontend that sleeps until
    /// woken. `None`: the playhead only moves where the commands seek.
    pub player: Option<Waker>,
}

impl fmt::Debug for Options {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Options")
            .field("paths", &self.paths)
            .field("plugins", &self.plugins)
            .field("require_video", &self.require_video)
            .field("scene_cuts", &self.scene_cuts)
            .field("player", &self.player.is_some())
            .finish()
    }
}

/// How [`App::open`] finds the active video's scene cuts, which the checkers
/// read from `Media::scene_cuts`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SceneCuts {
    /// Not at all.
    #[default]
    Unfound,
    /// Before opening returns: the video band (as [`Band`](Self::Band)),
    /// waited for until it is complete; from its cache, or computed then
    /// (`moosub run --video`).
    Wait,
    /// By each document's video band, filled in the background and
    /// cached in the user's cache directory, as Qt's: `Media::video_band`
    /// has it, and `Media::drive` takes in the cuts as they are found.
    Band,
}

/// The opened editor: its session, its command registry (in
/// [`Headless`]) and the Lua runtimes that keep checking its lines.
#[derive(Debug)]
pub struct App {
    headless: Headless,
    plugins: Option<LuaPlugins>,
    linter: Rc<ScriptLinter>,
}

impl App {
    /// Opens `files`, the first one active, wired as described above.
    pub fn open(files: &[PathBuf], options: Options) -> Result<Self, HeadlessError> {
        let Options {
            paths,
            plugins,
            require_video,
            scene_cuts,
            player,
        } = options;
        if let Some(paths) = &paths {
            furigana_dict::configure(paths.cache_dir());
        }
        // with no player nothing shows the preview until a screenshot asks
        let lazy = player.is_none();
        // always: the built-in commands are Lua; `plugins` adds the user's
        let mut plugins = Some(timed("starting Lua", || {
            LuaPlugins::new(paths.as_ref().map(Paths::config_dir), plugins)
        }));
        let linter = Rc::new(timed("starting the script linter", || {
            script_linter(paths.as_ref())
        }));
        let mut video_loader = FfmpegVideoLoader {
            scene_cuts,
            cache_dir: paths.as_ref().map(|paths| paths.cache_dir().to_path_buf()),
            player,
        };
        let mut bsub = Headless::open(
            files,
            headless::Options {
                paths: paths.clone(),
                plugins: plugins.as_mut().map(|host| host as &mut dyn PluginHost),
                video: require_video,
                video_loader: Some(&mut video_loader),
                checks: Some(Box::new(EngineChecks)),
                ..headless::Options::default()
            },
        )?;
        let core = bsub.core_mut();
        if let Some(paths) = &paths {
            core.editor.services.trust =
                TrustStore::at(ScriptLinter::trust_path(paths.config_dir()));
        }
        let problems = core.editor.services.problems.get_mut();
        problems.set_document_linter(Some(Rc::clone(&linter) as Rc<dyn DocumentLinter>));
        // the video shows the scripts' events, as Python's preview does; a
        // live one doesn't wait on them (Python's `previewing()`)
        // the fonts directory as the session starts; changing the setting
        // later reaches scripts with the next session
        let fonts = timed("finding the fonts", || {
            Fonts::new(fonts::resolve(&core.editor.settings.fonts_dir))
        });
        linter.set_fonts(&fonts);
        // one decode of a span for the export's runner and the preview's
        let frames = SpanFrames::new(
            Box::new(FfmpegSpans),
            paths.as_ref().map(|p| p.cache_dir().join(span_frames::DIR)),
            span_frames::BUDGET,
        );
        linter.set_video_frames(&frames);
        let background = (!lazy).then(|| {
            let cache_dir = paths
                .as_ref()
                .map(|p| p.cache_dir().join(script_cache::DIR));
            Background::new(cache_dir)
                .with_fonts(fonts)
                .with_video_frames(frames)
        });
        let scripts = ScriptPreview::new(Rc::clone(&linter), background);
        core.editor
            .services
            .preview
            .set_scripts(Some(Box::new(scripts)));
        core.editor.services.preview.set_lazy(lazy);
        let measurer = timed("loading the measurer's fonts", || {
            VideoMeasurer::new(&bsub.core().editor.settings.fonts_dir)
        });
        bsub.core()
            .editor
            .services
            .measurer
            .set(measurer.map(|m| Box::new(m) as Box<dyn TextMeasurer>));
        Ok(Self {
            headless: bsub,
            plugins,
            linter,
        })
    }

    /// The core: the documents and the editor.
    pub fn core(&self) -> &Core {
        self.headless.core()
    }

    pub fn core_mut(&mut self) -> &mut Core {
        self.headless.core_mut()
    }

    /// The session: the core, its buses and the job queue.
    pub const fn session(&self) -> &Session {
        &self.headless.session
    }

    pub const fn session_mut(&mut self) -> &mut Session {
        &mut self.headless.session
    }

    /// The commands the editor and its plugins registered.
    pub const fn registry(&self) -> &Registry {
        &self.headless.registry
    }

    /// The session and the registry together, for a caller that runs
    /// commands: they are two fields, so it can borrow both.
    pub const fn session_and_registry(&mut self) -> (&mut Session, &Registry) {
        (&mut self.headless.session, &self.headless.registry)
    }

    /// One message per plugin that failed to load.
    pub fn plugin_errors(&self) -> &[String] {
        &self.headless.plugin_errors
    }

    /// The editor without its Lua runtimes, for `run`'s printing.
    pub(crate) fn headless_mut(&mut self) -> &mut Headless {
        &mut self.headless
    }

    /// The media the active document opened.
    pub fn media_mut(&mut self) -> &mut Media {
        &mut self.headless.core_mut().editor.services.media
    }

    /// Runs `command` as typed after `:`, without waiting for jobs;
    /// what it flashed (see [`Headless::run`]).
    pub fn run(&mut self, command: &str) -> Result<Vec<String>, HeadlessError> {
        self.headless.run(command, false, None)
    }

    /// What failed in the plugins' and the document's checks since the
    /// last call, each once.
    pub fn take_failures(&self) -> Vec<String> {
        let mut failures = self
            .plugins
            .as_ref()
            .map_or_else(Vec::new, LuaPlugins::take_failures);
        failures.extend(self.linter.take_failures());
        failures
    }
}

/// The document's own `lint`, trusted as the user's trust file says.
fn script_linter(paths: Option<&Paths>) -> ScriptLinter {
    let Some(paths) = paths else {
        return ScriptLinter::new(ScriptRunner::new(None));
    };
    let cache = ScriptCache::new(paths.cache_dir().join(script_cache::DIR));
    ScriptLinter::new(ScriptRunner::new(Some(cache)))
}
