//! Generates `ThemedColors` (see `src/colors.rs`) from the palette's
//! definition, the `palette.ui.*` lines of `themes/dark.txt`: one
//! `Color32` field per line, the `#` lines just above it as its doc. A
//! name `light.txt` doesn't set, or sets out of order, stops the build.
//!
//! For Windows it also builds the icon (`assets/icon.ico`) into the exe,
//! with mingw's windres (`WINDRES`, else `x86_64-w64-mingw32-windres`).

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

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
    windows_icon();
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

/// Links `assets/icon.ico` into a Windows exe as its icon resource, the
/// one Explorer and the taskbar show.
fn windows_icon() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let ico = Path::new("assets/icon.ico");
    println!("cargo::rerun-if-changed={}", ico.display());
    println!("cargo::rerun-if-env-changed=WINDRES");
    let out = PathBuf::from(env::var("OUT_DIR").expect("cargo sets it"));
    let rc = out.join("icon.rc");
    let ico = fs::canonicalize(ico).expect("assets/icon.ico is there");
    let ico = ico.to_str().expect("a UTF-8 path").replace('\\', "/");
    fs::write(&rc, format!("1 ICON \"{ico}\"\n")).expect("writing icon.rc");
    let object = out.join("icon.o");
    let windres = env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".to_owned());
    let status = Command::new(&windres)
        .args(["-O", "coff", "-i"])
        .arg(&rc)
        .arg("-o")
        .arg(&object)
        .status()
        .unwrap_or_else(|error| panic!("running {windres}: {error}"));
    assert!(status.success(), "{windres} failed: {status}");
    println!("cargo::rustc-link-arg-bins={}", object.display());
}
