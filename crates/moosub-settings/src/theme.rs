//! Port of bubblesub2/theme.py (and the listener of
//! `app_setup.wire_theme_listener`): themes are `key = value` files of
//! palette settings.
//!
//! The bundled themes (`themes/dark.txt`, `themes/light.txt`, the files of
//! bubblesub2) are compiled in; a user's `themes/<name>.txt` in the config
//! dir is an overlay of a few palette fields on top of the bundled theme
//! of that name.
//!
//! Applying a theme sets the palette fields without an event each and
//! queues the one `theme` [`SettingChanged`] (see [`SettingsStore`]);
//! `theme` is just a setting, so [`react_to_theme_change`], called for each
//! event the store's owner dispatches, is what makes `:set theme x` and
//! `:theme x` do the same.

use std::fmt;
use std::fs;
use std::path::Path;

use crate::settings::{
    Entry, Loaded, SettingChanged, Settings, SettingsStore, Value, dump_where, entry,
};
use moosub_base::config::Paths;
use moosub_base::pytext::splitlines;

const BUNDLED: [(&str, &str); 2] = [
    ("dark", crate::palette::DARK),
    ("light", crate::palette::LIGHT),
];

const THEME_PREFIX: &str = "palette.";

/// A theme file that can't be applied: `path:line: message`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeError(pub String);

impl fmt::Display for ThemeError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.0)
    }
}

impl std::error::Error for ThemeError {}

/// The names of the bundled themes, sorted.
pub fn theme_names() -> impl Iterator<Item = &'static str> {
    BUNDLED.iter().map(|(name, _)| *name)
}

/// The text of the bundled theme `name`.
pub fn bundled_theme(name: &str) -> Option<&'static str> {
    BUNDLED
        .iter()
        .find_map(|(bundled, text)| (*bundled == name).then_some(*text))
}

/// Applies theme `text` (a file's contents; `origin` names it in errors)
/// to `store` and makes `name` its theme.
///
/// Every line is parsed and validated first, so a malformed file never
/// applies partly. On success the fields are set and exactly one event
/// is queued for the switch, none if `name` already was the theme.
pub fn apply_theme(
    store: &mut SettingsStore,
    text: &str,
    origin: &str,
    name: &str,
) -> Result<(), ThemeError> {
    // room for its settings, not its comments
    let settings = text
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'));
    let mut pairs: Vec<(&'static Entry, Value)> = Vec::with_capacity(settings.count());
    for (at, raw_line) in splitlines(text).enumerate() {
        let lineno = at + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(ThemeError(format!(
                "{origin}:{lineno}: missing '=': {raw_line:?}"
            )));
        };
        let entry = entry(key.trim()).map_err(|_| {
            ThemeError(format!(
                "{origin}:{lineno}: unknown setting: {}",
                key.trim()
            ))
        })?;
        let value = entry
            .parse(value.trim())
            .map_err(|error| ThemeError(format!("{origin}:{lineno}: {error}")))?;
        pairs.push((entry, value));
    }
    let settings = store.settings_mut();
    for (entry, value) in pairs {
        entry
            .apply(settings, value)
            .map_err(|error| ThemeError(format!("{origin}: {error}")))?;
    }
    store.finish_theme_switch(name);
    Ok(())
}

/// Applies a user theme overlay's lines on top of `settings`: just the
/// few palette fields to override or extend, nothing else (a theme file
/// must not change unrelated settings). The file is user-editable and can
/// go stale, so a bad line is skipped and reported, not an error.
pub fn apply_theme_overlay(settings: &mut Settings, text: &str, origin: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    for (at, raw_line) in splitlines(text).enumerate() {
        let lineno = at + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            warnings.push(format!(
                "{origin}:{lineno}: missing '=', skipping: {raw_line:?}"
            ));
            continue;
        };
        let key = key.trim();
        if !key.starts_with(THEME_PREFIX) {
            warnings.push(format!(
                "{origin}:{lineno}: not a color setting: {key}, skipping"
            ));
            continue;
        }
        let applied = entry(key)
            .and_then(|entry| entry.parse(value.trim()).map(|value| (entry, value)))
            .and_then(|(entry, value)| entry.apply(settings, value));
        if let Err(error) = applied {
            warnings.push(format!("{origin}:{lineno}: {error}, skipping"));
        }
    }
    warnings
}

/// [`apply_theme_overlay`] of a file; nothing when it doesn't exist.
pub fn apply_theme_overlay_file(settings: &mut Settings, path: &Path) -> Vec<String> {
    match fs::read_to_string(path) {
        Ok(text) => apply_theme_overlay(settings, &text, &path.display().to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => vec![format!("{}: {error}, skipping", path.display())],
    }
}

/// The palette fields of `settings` in theme-file format.
pub fn dump_theme(settings: &Settings) -> String {
    dump_where(settings, |name| name.starts_with(THEME_PREFIX))
}

/// Switches to bundled theme `name`, then applies the user's overlay of
/// that name. `Loaded::value` is false for a name with no bundled theme,
/// which leaves everything as it was.
pub fn switch_theme(
    store: &mut SettingsStore,
    paths: &Paths,
    name: &str,
) -> Result<Loaded<bool>, ThemeError> {
    let Some(text) = bundled_theme(name) else {
        return Ok(Loaded::default());
    };
    apply_theme(store, text, &format!("themes/{name}.txt"), name)?;
    let warnings = paths
        .user_theme_path(name)
        .map_or_default(|path| apply_theme_overlay_file(store.settings_mut(), &path));
    Ok(Loaded {
        value: true,
        warnings,
    })
}

/// What `wire_theme_listener` does for each dispatched event: a `theme`
/// change applies the theme file of that name (the palette follows the
/// setting, whichever way it was set).
pub fn react_to_theme_change(
    store: &mut SettingsStore,
    paths: &Paths,
    event: &SettingChanged,
) -> Result<Loaded<bool>, ThemeError> {
    match &event.new_value {
        // `switch_theme` queued this event itself, after applying
        Value::Text(_) if event.is_theme() && event.applied => Ok(Loaded::default()),
        Value::Text(name) if event.is_theme() => switch_theme(store, paths, name),
        _ => Ok(Loaded::default()),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::settings::Color;
    use moosub_base::event_hook::EventBus;
    use moosub_base::temp_dir::TempDir;

    fn colour(text: &str) -> Color {
        Color::parse(text).expect("a colour")
    }

    fn dark() -> &'static str {
        bundled_theme("dark").expect("bundled")
    }

    fn light() -> &'static str {
        bundled_theme("light").expect("bundled")
    }

    #[test]
    fn each_bundled_theme_sets_exactly_the_ui_palette_fields() {
        let fields: BTreeSet<&str> = crate::settings::entries()
            .iter()
            .map(|entry| entry.name)
            .filter(|name| name.starts_with("palette.ui."))
            .collect();
        assert!(!fields.is_empty());
        for name in theme_names() {
            let text = bundled_theme(name).expect("bundled");
            let mut set = BTreeSet::new();
            for line in text.lines() {
                let key = line.split('=').next().unwrap_or_default().trim();
                if key.starts_with("palette.ui.") {
                    assert!(set.insert(key), "{name} sets {key} twice");
                }
            }
            assert_eq!(set, fields, "{name}'s palette.ui.* lines");
        }
    }

    #[test]
    fn every_mode_has_a_palette_bg_field() {
        // Python's VimMode: a mode without its `mode_<name>_bg` field would
        // crash the footer at paint time
        let modes = [
            "normal",
            "timing",
            "visual",
            "op_pending",
            "command_line",
            "text_normal",
            "text_insert",
            "text_visual",
            "overlay",
        ];
        let names: Vec<_> = crate::settings::iter_setting_names().collect();
        for mode in modes {
            for side in ["term", "ui"] {
                let field = format!("palette.{side}.mode_{mode}_bg");
                assert!(names.contains(&field.as_str()), "{field}");
            }
        }
    }

    /// The `key = value` lines of a theme, its comments left out.
    fn settings_lines(text: &str) -> Vec<&str> {
        text.lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .collect()
    }

    #[test]
    fn the_dark_theme_matches_the_defaults() {
        let dumped = dump_theme(&Settings::default());
        assert_eq!(settings_lines(dark()), settings_lines(&dumped));
        assert_eq!(Settings::default().theme, "dark");
    }

    #[test]
    fn light_and_dark_differ_in_terminal_and_window_colors() {
        let (light, dark) = (settings_lines(light()), settings_lines(dark()));
        assert_eq!(light.len(), dark.len());
        let differing: Vec<&str> = light
            .iter()
            .zip(&dark)
            .filter(|(light, dark)| light != dark)
            .filter_map(|(light, _)| light.split(" = ").next())
            .collect();
        assert!(differing.contains(&"palette.ui.window_bg"));
        assert!(differing.contains(&"palette.ui.window_fg"));
        assert!(
            differing
                .iter()
                .any(|name| name.starts_with("palette.term."))
        );
    }

    #[test]
    fn the_bundled_themes_are_dark_and_light() {
        assert_eq!(theme_names().collect::<Vec<_>>(), ["dark", "light"]);
        assert!(bundled_theme("bogus").is_none());
    }

    #[test]
    fn apply_theme_sets_ui_and_terminal_fields() {
        let mut store = SettingsStore::default();
        apply_theme(&mut store, light(), "light", "light").expect("applies");
        assert_eq!(store.palette.ui.get("window_bg"), Some(colour("#fafafa")));
        assert_eq!(store.palette.term.get("bg"), Some(255));
        apply_theme(&mut store, dark(), "dark", "dark").expect("applies");
        assert_eq!(store.palette.ui.get("window_bg"), Some(colour("#1e1e1e")));
        assert_eq!(store.palette.term.get("bg"), Some(232));
        assert_eq!(store.theme, "dark");
    }

    #[test]
    fn apply_theme_queues_one_event() {
        let mut store = SettingsStore::default();
        apply_theme(&mut store, light(), "light", "light").expect("applies");
        store.outbox_mut().clear();

        apply_theme(&mut store, dark(), "dark", "dark").expect("applies");

        let events = store.outbox_mut().as_slice();
        assert_eq!(events.len(), 1);
        assert!(events[0].is_theme());
        assert_eq!(events[0].new_value, Value::Text("dark".to_owned()));
        // already dark: the palette is set again, nothing more to tell
        apply_theme(&mut store, dark(), "dark", "dark").expect("applies");
        assert_eq!(store.outbox_mut().len(), 1);
    }

    #[test]
    fn apply_theme_rejects_what_it_cannot_apply() {
        for (text, message) in [
            (
                "palette.ui.window_bg notanassignment\n",
                "bad.txt:1: missing '='",
            ),
            (
                "palette.ui.does_not_exist = #ffffff\n",
                "bad.txt:1: unknown setting: palette.ui.does_not_exist",
            ),
            (
                "# c\n\npalette.ui.window_bg = notacolor\n",
                "bad.txt:3: Invalid color for palette.ui.window_bg: notacolor",
            ),
        ] {
            let mut store = SettingsStore::default();
            let error = apply_theme(&mut store, text, "bad.txt", "bad").expect_err("refused");
            assert!(error.0.starts_with(message), "{error}");
            assert_eq!(*store, Settings::default());
        }
    }

    #[test]
    fn a_malformed_file_applies_nothing() {
        let mut store = SettingsStore::default();
        let text = "palette.ui.window_bg = #123456\npalette.ui.window_fg = nope\n";
        assert!(apply_theme(&mut store, text, "bad.txt", "bad").is_err());
        assert_eq!(store.palette, Settings::default().palette);
        assert!(store.outbox_mut().is_empty());
    }

    fn overlaid(text: &str) -> (Settings, Vec<String>) {
        let mut settings = Settings::default();
        let warnings = apply_theme_overlay(&mut settings, text, "dark.txt");
        (settings, warnings)
    }

    #[test]
    fn an_overlay_overrides_a_single_field() {
        let (settings, warnings) = overlaid("palette.ui.window_bg = #123456\n");
        assert_eq!(
            settings.palette.ui.get("window_bg"),
            Some(colour("#123456"))
        );
        assert_eq!(settings.palette.term, Settings::default().palette.term);
        assert!(warnings.is_empty());
    }

    #[test]
    fn an_overlay_skips_what_it_cannot_apply() {
        let default = Settings::default();
        for text in [
            "palette.ui.window_bg notanassignment\n",
            "scrolloff = 99\n",
            "palette.ui.does_not_exist = #ffffff\n",
            "palette.ui.window_bg = notacolor\n",
        ] {
            let (settings, warnings) = overlaid(text);
            assert_eq!(settings, default, "{text}");
            assert_eq!(warnings.len(), 1, "{text}");
            assert!(warnings[0].contains("skipping"), "{warnings:?}");
        }
        let (settings, warnings) =
            overlaid("palette.ui.window_bg notanassignment\npalette.ui.window_fg = #654321\n");
        assert_eq!(
            settings.palette.ui.get("window_fg"),
            Some(colour("#654321"))
        );
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn a_missing_overlay_is_a_no_op() {
        let dir = TempDir::new();
        let mut settings = Settings::default();
        let warnings = apply_theme_overlay_file(&mut settings, &dir.path().join("dark.txt"));
        assert!(warnings.is_empty());
        assert_eq!(settings, Settings::default());
    }

    /// The store, its paths and what `wire_theme_listener` wires up.
    struct Editor {
        store: SettingsStore,
        paths: Paths,
    }

    fn wired(paths: Paths) -> (Editor, EventBus<Editor, SettingChanged>) {
        let mut bus = EventBus::new();
        bus.subscribe(|editor: &mut Editor, event: &SettingChanged| {
            react_to_theme_change(&mut editor.store, &editor.paths, event).expect("applies");
        });
        let editor = Editor {
            store: SettingsStore::default(),
            paths,
        };
        (editor, bus)
    }

    fn dispatch(editor: &mut Editor, bus: &mut EventBus<Editor, SettingChanged>) {
        bus.dispatch(editor, |editor| editor.store.outbox_mut())
            .unwrap();
    }

    #[test]
    fn setting_the_theme_name_again_resyncs_a_drifted_palette() {
        // a settings file saved before a palette refactor can have
        // `theme = dark` with a stale palette field
        let dir = TempDir::new();
        let (mut editor, mut bus) = wired(Paths::under(dir.path()));
        editor
            .store
            .edit(|s| s.palette.ui.set("window_bg", colour("#dedede")));
        editor.store.outbox_mut().clear();

        editor.store.set_by_name("theme", "dark").expect("sets");
        dispatch(&mut editor, &mut bus);

        assert_eq!(
            editor.store.palette.ui.get("window_bg"),
            Some(colour("#1e1e1e"))
        );
    }

    #[test]
    fn set_theme_switches_the_palette_whichever_way_it_is_set() {
        let dir = TempDir::new();
        let (mut editor, mut bus) = wired(Paths::under(dir.path()));

        editor.store.set_by_name("theme", "light").expect("sets");
        dispatch(&mut editor, &mut bus);
        assert_eq!(editor.store.theme, "light");
        assert_eq!(
            editor.store.palette.ui.get("window_bg"),
            Some(colour("#fafafa"))
        );

        editor.store.edit(|s| s.theme = "dark".to_owned());
        dispatch(&mut editor, &mut bus);
        assert_eq!(
            editor.store.palette.ui.get("window_bg"),
            Some(colour("#1e1e1e"))
        );
        assert!(editor.store.outbox_mut().is_empty());
    }

    #[test]
    fn switching_directly_applies_the_theme_once() {
        let dir = TempDir::new();
        let paths = Paths::under(dir.path());
        let (mut editor, mut bus) = wired(paths);
        let paths = Paths::under(dir.path());
        switch_theme(&mut editor.store, &paths, "light").expect("applies");
        // a second application would put the palette back
        editor
            .store
            .settings_mut()
            .palette
            .ui
            .set("window_bg", colour("#dedede"));

        dispatch(&mut editor, &mut bus);

        assert_eq!(
            editor.store.palette.ui.get("window_bg"),
            Some(colour("#dedede"))
        );
        assert_eq!(editor.store.theme, "light");
        // and the mark is spent: the next `:set theme` applies again
        editor.store.set_by_name("theme", "light").expect("sets");
        dispatch(&mut editor, &mut bus);
        assert_eq!(
            editor.store.palette.ui.get("window_bg"),
            Some(colour("#fafafa"))
        );
    }

    #[test]
    fn a_dropped_direct_switch_does_not_skip_a_later_edit() {
        let dir = TempDir::new();
        let paths = Paths::under(dir.path());
        let (mut editor, mut bus) = wired(Paths::under(dir.path()));
        switch_theme(&mut editor.store, &paths, "light").expect("applies");
        editor.store.outbox_mut().clear();

        editor.store.edit(|s| s.theme = "dark".to_owned());
        dispatch(&mut editor, &mut bus);

        assert_eq!(
            editor.store.palette.ui.get("window_bg"),
            Some(colour("#1e1e1e"))
        );
    }

    #[test]
    fn an_unknown_theme_changes_no_colours() {
        let dir = TempDir::new();
        let (mut editor, mut bus) = wired(Paths::under(dir.path()));
        editor.store.set_by_name("theme", "bogus").expect("sets");
        dispatch(&mut editor, &mut bus);
        assert_eq!(editor.store.palette, Settings::default().palette);
    }

    #[test]
    fn the_users_overlay_goes_on_top_of_the_theme() {
        let dir = TempDir::new();
        let paths = Paths::under(dir.path());
        let overlay = paths.user_theme_path("light").expect("a name");
        fs::create_dir_all(overlay.parent().expect("dir")).expect("makes the dir");
        fs::write(&overlay, "palette.ui.window_bg = #010203\nscrolloff = 1\n").expect("writes");
        let mut store = SettingsStore::default();

        let switched = switch_theme(&mut store, &paths, "light").expect("applies");

        assert!(switched.value);
        assert_eq!(store.palette.ui.get("window_bg"), Some(colour("#010203")));
        assert_eq!(store.palette.ui.get("window_fg"), Some(colour("#202020")));
        assert_eq!(store.scrolloff, 5);
        assert_eq!(switched.warnings.len(), 1);
    }
}
