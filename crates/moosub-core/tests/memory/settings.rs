//! Memory budgets of the settings round: loading a settings file, switching
//! theme, and looking a key up in the keymap on each keypress. Each budget
//! is the value measured (in a comment) plus modest headroom.

use std::path::Path;

use moosub_core::keymap::{
    BUNDLED_BINDINGS, CommandCatalog, CommandKind, Mode, UserBindings, load_keymap,
};
use moosub_core::settings::{Settings, SettingsStore, parse_settings};
use moosub_core::theme::{apply_theme, bundled_theme};

use crate::common;

/// A settings file as the editor saves it: every palette colour and setting.
fn settings_text() -> String {
    Settings {
        scrolloff: 7,
        fonts_dir: "~/oc/fonts".to_owned(),
        ..Settings::default()
    }
    .dump()
}

#[test]
fn loading_settings_allocates_per_text_setting_not_per_line() {
    let text = settings_text();
    let lines = text.lines().count();
    // the names, entries and their table are built on first use
    let _ = parse_settings(&text, "settings.txt");

    let (loaded, usage) = common::measure(|| parse_settings(&text, "settings.txt"));

    eprintln!(
        "load settings: {usage:?}, {lines} lines, {} bytes of text",
        text.len()
    );
    assert!(loaded.warnings.is_empty());
    assert_eq!(loaded.value.scrolloff, 7);
    // measured: 13 allocations, peak 24 B, 14 B retained for 106 lines
    // (3.5 KB): a colour, number or bool is parsed in place, only the text
    // settings own a String
    assert!(usage.allocations <= 16, "{usage:?}");
    assert!(usage.peak <= 256, "{usage:?}");
    assert!(usage.retained <= 64, "{usage:?}");
}

#[test]
fn switching_theme_allocates_a_few_times() {
    let light = bundled_theme("light").expect("bundled");
    let dark = bundled_theme("dark").expect("bundled");
    let mut store = SettingsStore::default();
    // warm: the entry table, and the outbox's room for its event
    apply_theme(&mut store, light, "light", "light").expect("applies");
    store.outbox_mut().clear();

    let (applied, usage) = common::measure(|| apply_theme(&mut store, dark, "dark", "dark"));

    eprintln!("theme switch: {usage:?}");
    applied.expect("applies");
    assert_eq!(store.theme, "dark");
    assert_eq!(store.outbox_mut().len(), 1);
    // measured: 3 allocations, peak 2_592 B (the 80 parsed values held
    // until the whole file validated), 8 B retained (the event's names)
    assert!(usage.allocations <= 4, "{usage:?}");
    assert!(usage.peak <= 3 * 1024, "{usage:?}");
    assert!(usage.retained <= 64, "{usage:?}");
}

/// Accepts every command, as the bundled bindings need, as a motion
/// so that `move` takes it too.
struct Anything;

impl CommandCatalog for Anything {
    fn kind(&self, _target: &str) -> Option<CommandKind> {
        Some(CommandKind::Motion)
    }

    fn check_args(&self, _target: &str, _args: &[String]) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn a_keymap_lookup_allocates_nothing() {
    let keymap = load_keymap(BUNDLED_BINDINGS, "bindings.txt", &Anything).expect("loads");
    let presses: [(Mode, &[&str]); 8] = [
        (Mode::Normal, &["j"]),
        (Mode::Normal, &["g"]),
        (Mode::Normal, &["g", "g"]),
        (Mode::Visual, &["j"]),
        (Mode::TextVisual, &["i", "w"]),
        (Mode::TextInsert, &["<c-j>"]),
        (Mode::Timing, &["b", "Z"]),
        (Mode::CommandLine, &["<esc>"]),
    ];

    let (found, usage) = common::measure(|| {
        let mut found = 0;
        for _ in 0..1000 {
            for (mode, keys) in &presses {
                found += usize::from(keymap.get(*mode, keys).is_some());
                found += usize::from(keymap.get_exact(*mode, keys).is_some());
                found += usize::from(keymap.is_prefix(*mode, keys));
            }
        }
        found
    });

    eprintln!("keymap: {usage:?} for 24000 lookups, {found} hits");
    assert!(found > 0);
    assert_eq!(usage.allocations, 0, "{usage:?}");
    // measured: 0 allocations for 24_000 lookups
}

#[test]
fn user_bindings_share_the_keymap_instead_of_copying_it() {
    let mut keymap = load_keymap(BUNDLED_BINDINGS, "bindings.txt", &Anything).expect("loads");
    let missing = Path::new("/nonexistent/moosub/bindings.txt");

    let ((user, _), applied) =
        common::measure(|| UserBindings::apply(&mut keymap, missing, &Anything));
    let (_, reloaded) = common::measure(|| user.reload(&mut keymap, &Anything));

    eprintln!("keymap apply: {applied:?}; reload: {reloaded:?}");
    assert_eq!(user.base.len(), keymap.iter().count());
    // measured: apply retains 8_223 B in 10 allocations (the base's list
    // of shared handles, 530 x 8 B, plus the path); it was a deep copy of
    // 148 KB in 2_642 allocations
    assert!(applied.allocations <= 12, "{applied:?}");
    assert!(applied.retained <= 10 * 1024, "{applied:?}");
    // measured: reload 888 allocations (the trie's nodes and edge keys),
    // retains nothing; it was 3_520 when every binding was cloned too
    assert!(reloaded.allocations <= 1000, "{reloaded:?}");
    assert_eq!(reloaded.retained, 0, "{reloaded:?}");
}
