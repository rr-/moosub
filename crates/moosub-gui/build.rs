//! Generates `ThemedColors` (see `src/colors.rs`) from the palette's
//! definition, the `palette.ui.*` lines of `themes/dark.txt`: one
//! `Color32` field per line, the `#` lines just above it as its doc. A
//! name `light.txt` doesn't set, or sets out of order, stops the build.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

const PREFIX: &str = "palette.ui.";

/// The `palette.ui.*` names of a theme file and the comment lines just
/// above each.
fn names(path: &Path) -> Vec<(String, Vec<String>)> {
    println!("cargo::rerun-if-changed={}", path.display());
    let text = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("reading {}: {error}", path.display()));
    let mut out = Vec::new();
    let mut comments = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(comment) = line.strip_prefix('#') {
            comments.push(comment.trim().to_owned());
            continue;
        }
        let key = line.split('=').next().unwrap_or_default().trim();
        match key.strip_prefix(PREFIX) {
            Some(name) => out.push((name.to_owned(), std::mem::take(&mut comments))),
            None => comments.clear(),
        }
    }
    out
}

fn main() {
    let themes =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets it")).join("../../themes");
    let dark = names(&themes.join("dark.txt"));
    let light: Vec<String> = names(&themes.join("light.txt"))
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    let dark_names: Vec<&String> = dark.iter().map(|(name, _)| name).collect();
    assert!(
        dark_names.iter().copied().eq(light.iter()),
        "themes/light.txt must set the palette.ui.* names of dark.txt, in its order"
    );

    let mut code = String::new();
    code.push_str(
        "/// The UI palette as egui colours: one field per `palette.ui.*` line\n\
         /// of `themes/dark.txt`.\n\
         #[derive(Debug, Clone, PartialEq)]\n\
         pub(crate) struct ThemedColors {\n",
    );
    for (name, comments) in &dark {
        for comment in comments {
            // brackets are text in a theme file, links in rustdoc
            let comment = comment.replace('[', "\\[").replace(']', "\\]");
            let _ = writeln!(code, "    /// {comment}");
        }
        let _ = writeln!(code, "    pub(crate) {name}: Color32,");
    }
    code.push_str(
        "    palette: UiPaletteSettings,\n}\n\n\
         impl ThemedColors {\n\
         \x20   /// The names, in the order of `UiPaletteSettings::values`.\n\
         \x20   #[cfg(test)]\n\
         \x20   pub(crate) const NAMES: &[&str] = &[\n",
    );
    for name in &dark_names {
        let _ = writeln!(code, "        {name:?},");
    }
    code.push_str(
        "    ];\n\n\
         \x20   pub(crate) fn new(palette: &UiPaletteSettings) -> Self {\n\
         \x20       let values = palette.values();\n\
         \x20       Self {\n",
    );
    for (slot, name) in dark_names.iter().enumerate() {
        let _ = writeln!(code, "            {name}: color32(values[{slot}]),");
    }
    code.push_str("            palette: palette.clone(),\n        }\n    }\n}\n");

    let out = PathBuf::from(env::var("OUT_DIR").expect("cargo sets it")).join("themed_colors.rs");
    fs::write(&out, code).unwrap_or_else(|error| panic!("writing {}: {error}", out.display()));
}
