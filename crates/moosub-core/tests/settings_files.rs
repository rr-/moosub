//! Settings against existing files: a user's real `settings.txt`
//! (read-only; skipped where there is none) and the lines Python writes.

use std::fs;

use moosub_core::config::Paths;
use moosub_core::settings::{Settings, iter_setting_names, load_settings, parse_settings};

/// Settings moosub added: a file Python wrote has none of them.
const MOOSUB_ONLY: &[&str] = &[
    "palette.ui.footer_progress_dim ",
    "palette.ui.grid_cps_bg_warm ",
    "palette.ui.grid_karaoke_fg_neighbour ",
    "palette.ui.frame_cache_warm ",
    "ui.window_maximized ",
    "ui.window_size ",
    "ui.video_band_height ",
    "ui.which_key_delay ",
    "frame_cache_mib ",
    "audio_device ",
];

/// `text` without the lines of [`MOOSUB_ONLY`] settings.
fn shared(text: &str) -> String {
    text.lines()
        .filter(|line| !MOOSUB_ONLY.iter().any(|name| line.starts_with(name)))
        .flat_map(|line| [line, "\n"])
        .collect()
}

#[test]
fn a_real_settings_file_loads_without_a_warning() {
    let Some(paths) = Paths::discover() else {
        return;
    };
    let path = paths.settings_path();
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    let loaded = load_settings(&path);
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    // the same names in the same order, and each value prints as Python did,
    // past the settings Python never had
    // a file moosub wrote has them too
    let wrote = shared(&loaded.value.dump());
    let text = shared(&text);
    let names = |text: &str| -> Vec<String> {
        text.lines()
            .filter_map(|line| line.split_once('=').map(|(name, _)| name.trim().to_owned()))
            .collect()
    };
    assert_eq!(names(&wrote), names(&text));
    for (mine, theirs) in wrote.lines().zip(text.lines()) {
        // colours are written lower case and a fresh file may be older
        // than the settings it holds, so compare what is stable
        assert_eq!(
            mine.trim_end().to_lowercase(),
            theirs.trim_end().to_lowercase()
        );
    }
}

#[test]
fn what_python_wrote_is_what_moosub_writes() {
    let python = "palette.term.bg = 255\nui.scale = 1.0\ntheme = light\n\
                  timing_preview = False\nfonts_dir = ~/oc/fonts\n";
    let loaded = parse_settings(python, "python");
    assert!(loaded.warnings.is_empty());
    let wrote = loaded.value.dump();
    for line in python.lines() {
        assert!(wrote.lines().any(|l| l == line), "{line}");
    }
    assert_eq!(wrote.lines().count(), iter_setting_names().count());
    assert_eq!(
        Settings::default().dump().lines().count(),
        wrote.lines().count()
    );
}
