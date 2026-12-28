//! `moosub-gui`: the editor's desktop window, egui window. This module is
//! the entry point: the arguments, the logger and the editor's start-up
//! wiring, shared with `moosub` through [`moosub_app::App`].
//!
//! Not ported: the history file and the usage log, which the core has
//! not got yet.

// pins the workspace's dependency features: see its Cargo.toml
use moosub_hack as _;

mod app;
mod audio;
mod clipboard_sync;
mod colors;
mod dpi;
mod editors;
mod fonts;
mod footer;
mod grid;
mod keys;
mod layout;
#[cfg(test)]
mod memory_gui_shell;
mod palette;
mod pane;
mod splash_child;
mod styles;
mod video;
mod window;
#[cfg(target_os = "linux")]
mod x11;

use std::cell::Cell;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use eframe::egui::{self, ViewportBuilder};
use moosub_app::{App, Options, SceneCuts};
use moosub_core::app_setup::{
    SettingsAutosave, load_bundled_keymap, load_persisted_keymap, wire_recovery,
};
use moosub_core::config::Paths;
use moosub_core::timing::{mark, timed};
use moosub_core::view_memory;

use crate::app::MoosubApp;

const USAGE: &str = "usage: moosub-gui [-v] [FILE...]

  -v, --verbose  log debug output to stderr
  -h, --help     show this help";

/// Logs to stderr: warnings and worse, everything with `-v`.
#[derive(Debug)]
struct StderrLogger;

/// Targets whose errors are routine, logged as debug: pulseaudio's
/// reactor reports the client dropped on every clean shutdown as
/// "Client disconnected"; a server that goes away mid-run still
/// reaches the player through cpal's stream error callback.
const ROUTINE: &[&str] = &["pulseaudio::client::reactor"];

/// The level `metadata`'s record is logged at.
fn level(metadata: &log::Metadata<'_>) -> log::Level {
    if ROUTINE.contains(&metadata.target()) {
        log::Level::Debug
    } else {
        metadata.level()
    }
}

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        level(metadata) <= log::max_level()
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            let level = level(record.metadata());
            eprintln!("{level} {} {}", record.target(), record.args());
        }
    }

    fn flush(&self) {}
}

/// The parsed command line: the files to open and `-v`.
#[derive(Debug, Default, PartialEq, Eq)]
struct Args {
    files: Vec<PathBuf>,
    verbose: bool,
}

/// `None` for `-h` or an unknown option (the usage is printed).
fn parse_args(args: impl IntoIterator<Item = std::ffi::OsString>) -> Option<Args> {
    let mut parsed = Args::default();
    let mut options = true;
    for arg in args {
        match arg.to_str() {
            Some("--") if options => options = false,
            Some("-v" | "--verbose") if options => parsed.verbose = true,
            Some(flag) if options && flag.starts_with('-') && flag != "-" => return None,
            _ => parsed.files.push(arg.into()),
        }
    }
    Some(parsed)
}

/// Wires the opened session: the keymaps (the bundled one after the
/// plugins, whose commands its bindings may name, then the user's), the
/// load's failures flashed, the views remembered and the recovery
/// copies; the settings' autosave where there is a config directory.
fn wire(app: &mut App, paths: Option<&Paths>) -> Option<SettingsAutosave> {
    let failures = app.take_failures();
    let plugin_errors = app.plugin_errors().to_vec();
    let (session, registry) = app.session_and_registry();
    let core = &mut session.core;
    // after the plugins: the user's bindings may name their commands
    let (keymap, skipped) = timed("loading the bundled keymap", || {
        load_bundled_keymap(registry)
    });
    core.editor.keymap = Arc::new(keymap);
    for line in skipped {
        log::debug!("bundled binding skipped: {line}");
    }
    // Python's run printed them; the window flashes them
    let errors = [
        ("plugin failed to load", &plugin_errors),
        ("check failed", &failures),
    ];
    let flash: Vec<String> = errors
        .iter()
        .filter(|(_, list)| !list.is_empty())
        .map(|(label, list)| format!("{label}: {}", list.join("; ")))
        .collect();
    if !flash.is_empty() {
        core.editor.flash(flash.join("; "));
    }
    paths.map(|paths| {
        for warning in load_persisted_keymap(&mut core.editor, paths, registry) {
            log::warn!("bindings: {warning}");
        }
        for index in 0..core.documents.len() {
            if let Some(open) = core.documents.get_mut(index) {
                view_memory::restore(&mut open.document, paths);
            }
        }
        wire_recovery(core, paths);
        SettingsAutosave::new(paths)
    })
}

/// Logs to stderr: warnings, or with `verbose` everything to debug.
fn init_log(verbose: bool) {
    log::set_max_level(if verbose {
        log::LevelFilter::Debug
    } else {
        log::LevelFilter::Warn
    });
    if log::set_logger(&StderrLogger).is_err() {
        eprintln!("a logger is already set");
    }
}

fn main() -> ExitCode {
    let Some(args) = parse_args(std::env::args_os().skip(1)) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    // first, so it is up soonest; the window stays hidden until it ends
    let splash = splash_child::SplashChild::spawn(args.verbose);
    init_log(args.verbose);
    mark("main");
    let cjk = std::thread::spawn(fonts::find_cjk);
    let paths = Paths::discover();
    // the waker is made before the window: a wake before it exists is
    // dropped, and the first frame drives the players anyway
    let window: Arc<OnceLock<egui::Context>> = Arc::default();
    let wake_window = Arc::clone(&window);
    let options = Options {
        paths: paths.clone(),
        plugins: true,
        require_video: false,
        // the band finds them in the background, as Qt's did
        scene_cuts: SceneCuts::Band,
        player: Some(Arc::new(move || {
            if let Some(ctx) = wake_window.get() {
                ctx.request_repaint();
            }
        })),
    };
    let mut app = match timed("opening the documents, plugins and media", || {
        App::open(&args.files, options)
    }) {
        Ok(app) => app,
        Err(error) => {
            eprintln!("moosub-gui: {error}");
            return ExitCode::FAILURE;
        }
    };
    let autosave = wire(&mut app, paths.as_ref());
    let core = &app.session().core;
    let exit_code = Rc::new(Cell::new(0));
    let ui = &core.editor.settings.ui;
    let size = layout::parse_sizes(&ui.window_size).unwrap_or([1400.0, 900.0]);
    let maximized = ui.window_maximized;
    let native = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("moosub")
            .with_inner_size(size)
            .with_maximized(ui.window_maximized),
        // Ctrl+C, X and V are the editor's keys, not egui's
        clipboard_shortcuts: false,
        ..eframe::NativeOptions::default()
    };
    let exit = Rc::clone(&exit_code);
    let result = eframe::run_native(
        "moosub",
        native,
        Box::new(move |cc| {
            mark("the window is made");
            let cjk = timed("waiting for the CJK font", || cjk.join().ok().flatten());
            fonts::install(&cc.egui_ctx, cjk);
            let _ = window.set(cc.egui_ctx.clone());
            let mut app = timed("making the panes", || {
                MoosubApp::new(
                    &cc.egui_ctx,
                    cc.wgpu_render_state.clone(),
                    app,
                    autosave,
                    exit,
                )
            });
            #[cfg(target_os = "linux")]
            if maximized
                && let Some(window) = x11::window(cc)
                && let Err(error) = x11::maximize_before_map(window)
            {
                log::debug!("cannot maximize the window before it maps: {error}");
            }
            if let Some(mut splash) = splash {
                // eframe shows the window with the first frame
                timed("waiting for the splash", || splash.wait_over());
                app.hand_over(splash);
            }
            Ok(Box::new(app))
        }),
    );
    if let Err(error) = result {
        eprintln!("moosub-gui: {error}");
        return ExitCode::FAILURE;
    }
    u8::try_from(exit_code.get()).map_or(ExitCode::FAILURE, ExitCode::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Option<Args> {
        parse_args(args.iter().map(Into::into))
    }

    #[test]
    fn routine_errors_wait_for_verbose() {
        let error = |target| {
            log::Log::enabled(
                &StderrLogger,
                &log::Metadata::builder()
                    .level(log::Level::Error)
                    .target(target)
                    .build(),
            )
        };
        // the only test that touches the global level
        log::set_max_level(log::LevelFilter::Warn);
        assert!(!error("pulseaudio::client::reactor"));
        assert!(error("moosub_gui::app"));
        log::set_max_level(log::LevelFilter::Debug);
        assert!(error("pulseaudio::client::reactor"));
    }

    #[test]
    fn files_and_verbose_parse() {
        let args = parse(&["-v", "a.bsub", "--", "-b.bsub"]).unwrap();
        assert!(args.verbose);
        assert_eq!(
            args.files,
            [PathBuf::from("a.bsub"), PathBuf::from("-b.bsub")]
        );
    }

    #[test]
    fn help_and_unknown_options_show_the_usage() {
        assert_eq!(parse(&["-h"]), None);
        assert_eq!(parse(&["--frobnicate"]), None);
    }
}
