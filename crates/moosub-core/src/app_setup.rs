//! What a frontend wires up at start-up, the user's settings, key bindings,
//! recovery and plugins, shared by the GUI and the headless runner.
//!
//! Differences from Python:
//!
//! - The theme listener is not here: [`Session`](crate::session::Session)
//!   installs it with its other announcers.
//! - [`SettingsAutosave`] does not subscribe to the settings: the loop
//!   hands it the topics each pump returned and polls it, as with any
//!   [`Debouncer`].
//! - Plugins load through a [`PluginHost`], which the Lua round provides;
//!   core knows no scripting runtime.
//! - The command and search history are saved by [`SettingsAutosave`]
//!   (the GUI's; the headless runner neither loads nor saves them) right
//!   after a line is added, not debounced; the editor keeps them as plain
//!   lists, not [`EntryHistory`].
//! - The usage log is not wired yet.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::changes::Topic;
use crate::cmd::Registry;
use crate::config::Paths;
use crate::debounce::{Clock, Debouncer, SystemClock};
use crate::editor::Editor;
use crate::history_persistence::{EntryHistory, History, load_history, save_history};
use crate::keymap::{BUNDLED_BINDINGS, CommandCatalog, Keymap, UserBindings, load_keymap_overlay};
use crate::recovery::Recovery;
use crate::session::Core;
use crate::settings::{Loaded, Settings, load_settings, save_settings};

/// How long the settings wait after the last change before they are
/// written (Python's `AUTOSAVE_DEBOUNCE_SECONDS`).
pub const AUTOSAVE_DELAY: Duration = Duration::from_millis(300);

/// The user's saved settings, and what was skipped loading them.
pub fn load_persisted_settings(paths: &Paths) -> Loaded<Settings> {
    load_settings(&paths.settings_path())
}

/// Puts the command and search history and the recent files a previous
/// run saved back into `editor`; what was skipped, for the log. Files
/// this run has already opened stay the newest.
pub fn load_persisted_history(editor: &mut Editor, paths: &Paths) -> Vec<String> {
    let loaded = load_history(&paths.history_path());
    editor.command_history = loaded.value.command.entries;
    editor.search_history = loaded.value.search.entries;
    let opened = std::mem::replace(&mut editor.recent_files, loaded.value.recent_files.entries);
    for path in opened {
        editor.remember_file(Path::new(&path));
    }
    loaded.warnings
}

/// The bundled bindings, for `catalog`'s commands, and the
/// lines skipped. Python loads them strictly; here a line naming a
/// command not ported yet (or a plugin's, not loaded yet) is skipped.
pub fn load_bundled_keymap(catalog: &dyn CommandCatalog) -> (Keymap, Vec<String>) {
    let mut keymap = Keymap::new();
    let skipped = load_keymap_overlay(&mut keymap, BUNDLED_BINDINGS, "bindings.txt", catalog);
    (keymap, skipped)
}

/// Applies the user's `bindings.txt` over `editor`'s keymap, if there is
/// one: its lines add bindings and `unbind` bundled ones. From then on
/// `:bind` and `:unbind` write to the file. What was skipped, for the log.
pub fn load_persisted_keymap(
    editor: &mut Editor,
    paths: &Paths,
    catalog: &dyn CommandCatalog,
) -> Vec<String> {
    let (user, warnings) = UserBindings::apply(
        Arc::make_mut(&mut editor.keymap),
        &paths.bindings_path(),
        catalog,
    );
    editor.user_bindings = Some(user);
    warnings
}

/// Keeps recovery copies of the documents with unsaved changes. Close it
/// ([`Recovery::close`]) on a clean quit only: after a crash the copies
/// are what is left.
pub fn wire_recovery(core: &mut Core, paths: &Paths) {
    core.recovery = Some(Recovery::new(paths));
}

/// Loads the commands written in Lua, and the user's plugins: the Lua
/// round's runtime.
pub trait PluginHost {
    /// Loads the built-in Lua commands and the plugins in `dir` (none
    /// without a config dir) into `core` and `registry`; a message for
    /// each one that failed.
    fn load(&mut self, dir: Option<&Path>, core: &mut Core, registry: &mut Registry)
    -> Vec<String>;
}

/// Loads the plugins in the config dir and flashes the broken ones once
/// the loop runs; the messages, for the log.
pub fn load_user_plugins(
    core: &mut Core,
    registry: &mut Registry,
    paths: &Paths,
    host: &mut dyn PluginHost,
) -> Vec<String> {
    let errors = host.load(Some(&paths.plugins_dir()), core, registry);
    if !errors.is_empty() {
        let message = format!("plugin failed: {}", errors.join("; "));
        core.editor.services.jobs.poster().post(move |core| {
            core.editor.flash(message);
            Ok(())
        });
    }
    errors
}

/// Writes the settings to the user's file a moment after they last
/// changed. [`flush`](Self::flush) on a clean quit, so a change right
/// before it is not lost. The command and search history go to their
/// own file as soon as a line is added ([`pump_history`](Self::pump_history)).
#[derive(Debug)]
pub struct SettingsAutosave<C: Clock = SystemClock> {
    path: PathBuf,
    debouncer: Debouncer,
    clock: C,
    history_path: PathBuf,
    /// The editor's `history_generation` last written.
    history_saved: u64,
}

impl SettingsAutosave {
    pub fn new(paths: &Paths) -> Self {
        Self::with_clock(paths, SystemClock::new())
    }
}

impl<C: Clock> SettingsAutosave<C> {
    pub fn with_clock(paths: &Paths, clock: C) -> Self {
        Self {
            path: paths.settings_path(),
            debouncer: Debouncer::new(AUTOSAVE_DELAY),
            clock,
            history_path: paths.history_path(),
            history_saved: 0,
        }
    }

    /// Writes `editor`'s command and search history if a line was added
    /// to either since the last write.
    pub fn pump_history(&mut self, editor: &Editor) -> io::Result<()> {
        if editor.history_generation == self.history_saved {
            return Ok(());
        }
        self.history_saved = editor.history_generation;
        let owned = |entries: &[String]| EntryHistory {
            entries: entries.to_vec(),
        };
        let history = History {
            command: owned(&editor.command_history),
            search: owned(&editor.search_history),
            recent_files: owned(&editor.recent_files),
        };
        save_history(&history, &self.history_path)
    }

    /// Notes what a pump returned: a settings change schedules a write.
    pub fn on_topics(&mut self, topics: Topic) {
        if topics.contains(Topic::SETTINGS) {
            self.debouncer.schedule(self.clock.now());
        }
    }

    /// Writes `settings` if the delay has passed since the last change.
    pub fn pump(&mut self, settings: &Settings) -> io::Result<()> {
        if self.debouncer.poll(self.clock.now()) {
            save_settings(settings, &self.path)?;
        }
        Ok(())
    }

    /// Writes `settings` now if a write is pending.
    pub fn flush(&mut self, settings: &Settings) -> io::Result<()> {
        if self.debouncer.flush() {
            save_settings(settings, &self.path)?;
        }
        Ok(())
    }

    /// How long the loop may sleep before [`pump`](Self::pump) has work.
    pub fn next_wake(&self) -> Option<Duration> {
        self.debouncer.time_left(self.clock.now())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::cmd::builtin;
    use crate::debounce::ManualClock;
    use crate::jobs::run_posted;
    use crate::keymap::{Binding, Mode};
    use crate::test_support::TempDir;

    fn registry() -> Registry {
        let mut registry = Registry::new();
        builtin::register(&mut registry).unwrap();
        registry
    }

    #[test]
    fn the_history_is_saved_once_a_line_is_added_and_loads_back() {
        let dir = TempDir::new();
        let paths = Paths::under(dir.path());
        let mut autosave = SettingsAutosave::with_clock(&paths, ManualClock::new());
        let mut editor = Editor::default();
        autosave.pump_history(&editor).unwrap();
        assert!(!paths.history_path().exists());
        editor.remember_command("set furigana");
        editor.remember_command("w");
        editor.remember_search("ruby");
        editor.remember_file(Path::new("/subs/ep.moo"));
        autosave.pump_history(&editor).unwrap();
        // the same line again changes nothing, so nothing is written
        fs::remove_file(paths.history_path()).unwrap();
        editor.remember_command("w");
        autosave.pump_history(&editor).unwrap();
        assert!(!paths.history_path().exists());
        editor.remember_command("set furigana");
        autosave.pump_history(&editor).unwrap();

        let mut fresh = Editor::default();
        fresh.remember_file(Path::new("/subs/now.moo"));
        let warnings = load_persisted_history(&mut fresh, &paths);

        assert_eq!(warnings, Vec::<String>::new());
        assert_eq!(fresh.command_history, ["w", "set furigana"]);
        assert_eq!(fresh.search_history, ["ruby"]);
        assert_eq!(fresh.recent_files, ["/subs/ep.moo", "/subs/now.moo"]);
    }

    #[test]
    fn the_user_bindings_file_applies_over_the_bundled_keymap() {
        let dir = TempDir::new();
        let paths = Paths::under(dir.path());
        fs::create_dir_all(paths.config_dir()).unwrap();
        fs::write(
            paths.bindings_path(),
            "unbind text_normal u\ntext_normal X redo\n",
        )
        .unwrap();
        let registry = registry();
        let mut editor = Editor {
            keymap: Arc::new(load_bundled_keymap(&registry).0),
            ..Editor::default()
        };
        assert!(editor.keymap.get(Mode::TextNormal, &["u"]).is_some());

        let warnings = load_persisted_keymap(&mut editor, &paths, &registry);

        assert_eq!(warnings, Vec::<String>::new());
        assert!(editor.keymap.get(Mode::TextNormal, &["u"]).is_none());
        assert!(matches!(
            editor.keymap.get(Mode::TextNormal, &["X"]),
            Some(Binding::Command { target, .. }) if target == "redo"
        ));
        assert!(editor.user_bindings.is_some());
    }

    #[test]
    fn settings_are_saved_once_the_delay_has_passed() {
        let dir = TempDir::new();
        let paths = Paths::under(dir.path());
        let clock = ManualClock::new();
        let mut autosave = SettingsAutosave::with_clock(&paths, &clock);
        let settings = Settings {
            scrolloff: 11,
            ..Settings::default()
        };
        autosave.on_topics(Topic::SETTINGS);
        autosave.pump(&settings).unwrap();
        assert!(!paths.settings_path().exists());

        clock.advance(AUTOSAVE_DELAY);
        autosave.pump(&settings).unwrap();

        assert_eq!(load_persisted_settings(&paths).value.scrolloff, 11);
    }

    #[test]
    fn a_burst_of_changes_is_saved_once_on_flush() {
        let dir = TempDir::new();
        let paths = Paths::under(dir.path());
        let clock = ManualClock::new();
        let mut autosave = SettingsAutosave::with_clock(&paths, &clock);
        let mut settings = Settings::default();
        for value in 0..30 {
            settings.scrolloff = value;
            autosave.on_topics(Topic::SETTINGS | Topic::CURSOR);
        }
        autosave.on_topics(Topic::CURSOR);
        assert!(autosave.next_wake().is_some());

        autosave.flush(&settings).unwrap();

        assert_eq!(load_persisted_settings(&paths).value.scrolloff, 29);
        assert_eq!(autosave.next_wake(), None);
    }

    struct Broken;

    impl PluginHost for Broken {
        fn load(&mut self, dir: Option<&Path>, _: &mut Core, _: &mut Registry) -> Vec<String> {
            assert!(dir.unwrap().ends_with("plugins"));
            vec!["broken.lua: boom".to_owned(), "worse.lua: bang".to_owned()]
        }
    }

    #[test]
    fn broken_plugins_are_flashed_once_the_loop_runs() {
        let dir = TempDir::new();
        let paths = Paths::under(dir.path());
        let mut core = Core::default();
        let mut registry = registry();

        let errors = load_user_plugins(&mut core, &mut registry, &paths, &mut Broken);

        assert_eq!(errors.len(), 2);
        assert_eq!(core.editor.flash, None);
        run_posted(&mut core);
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("plugin failed: broken.lua: boom; worse.lua: bang")
        );
    }
}
