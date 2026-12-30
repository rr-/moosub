//! The fonts: egui's own, with a CJK font from the system after them so
//! Japanese renders (egui ships none). Qt found one through fontconfig,
//! so fontconfig is asked first; a few usual paths are the fallback
//! where it is missing (Windows, a bare container). Windows also gets
//! Segoe UI Symbol after it, for the grid's marks (✦, ⤷, 📺), which no
//! Japanese font there has; on Linux the CJK font covers them.

#[cfg(not(windows))]
use std::process::Command;

use eframe::egui::{Context, FontData, FontDefinitions, FontFamily};
use moosub_core::timing::timed;

const CJK_CANDIDATES: &[&str] = &[
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/noto/NotoSansJP-Regular.otf",
    "/usr/share/fonts/TTF/ipag.ttf",
    "C:\\Windows\\Fonts\\YuGothR.ttc",
    "C:\\Windows\\Fonts\\meiryo.ttc",
    "C:\\Windows\\Fonts\\msgothic.ttc",
];

/// Where Windows keeps a font with the grid's marks.
#[cfg(windows)]
const SYMBOLS: &str = "C:\\Windows\\Fonts\\seguisym.ttf";

/// Hiragana "a" and the fullwidth asterisk of `TAG_GLYPH`: a font that
/// lacks either is fontconfig's stand-in, not a CJK font.
#[cfg(not(windows))]
const PROBE_CHARSET: &str = "3042 ff0a";

#[cfg(not(windows))]
fn fontconfig(program: &str, args: &[&str]) -> Vec<String> {
    let Ok(out) = Command::new(program).args(args).output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The best match when it really covers the probe characters, else the
/// first font that does.
#[cfg(not(windows))]
fn pick(best: Option<&str>, covering: &[String]) -> Option<String> {
    best.filter(|file| covering.iter().any(|c| c == file))
        .map(str::to_owned)
        .or_else(|| covering.first().cloned())
}

/// A Japanese-capable font file according to fontconfig.
#[cfg(not(windows))]
fn fontconfig_font() -> Option<String> {
    let pattern = format!(":lang=ja:charset={PROBE_CHARSET}");
    let covering = fontconfig("fc-list", &["-f", "%{file}\n", &pattern]);
    let best = fontconfig("fc-match", &["-f", "%{file}", ":lang=ja"]);
    pick(best.first().map(String::as_str), &covering)
}

/// Windows has no fontconfig: its candidates below are tried.
#[cfg(windows)]
fn fontconfig_font() -> Option<String> {
    None
}

/// The size of the text in the grid, the editors, the footer and the
/// tabs; the grid lays its cells out in the same size as the editor, so
/// the edited text lines up with the cell's.
pub(crate) const FONT_SIZE: f32 = 13.0;

/// The fonts egui's own fall back to, by name, in order: the CJK font
/// [`find_cjk`] finds and, on Windows, the symbol font. Slow enough
/// (fontconfig, files of megabytes) to run on a thread while the editor
/// opens.
pub(crate) fn find_fallbacks() -> Vec<(&'static str, Vec<u8>)> {
    let cjk = find_cjk().map(|bytes| ("cjk", bytes));
    #[cfg(windows)]
    let symbols = std::fs::read(SYMBOLS).ok().map(|bytes| ("symbols", bytes));
    #[cfg(not(windows))]
    let symbols = None;
    cjk.into_iter().chain(symbols).collect()
}

/// The first CJK font found: fontconfig's, else one of the usual paths.
fn find_cjk() -> Option<Vec<u8>> {
    let path = timed("asking fontconfig for a CJK font", fontconfig_font);
    let from_fontconfig =
        path.and_then(|path| timed(&format!("reading {path}"), || std::fs::read(&path).ok()));
    from_fontconfig.or_else(|| {
        CJK_CANDIDATES
            .iter()
            .find_map(|path| std::fs::read(path).ok())
    })
}

/// Adds `fallbacks`, the fonts [`find_fallbacks`] found, to both
/// families, after egui's own.
pub(crate) fn install(ctx: &Context, fallbacks: Vec<(&'static str, Vec<u8>)>) {
    if !fallbacks.iter().any(|(name, _)| *name == "cjk") {
        log::warn!("no CJK font found; Japanese will render as boxes");
    }
    if fallbacks.is_empty() {
        return;
    }
    let mut fonts = FontDefinitions::default();
    for (name, bytes) in fallbacks {
        fonts
            .font_data
            .insert(name.into(), FontData::from_owned(bytes).into());
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push(name.into());
        }
    }
    ctx.set_fonts(fonts);
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::pick;

    #[test]
    fn pick_rejects_a_stand_in_font() {
        let covering = vec!["/f/han.ttc".to_owned(), "/f/ipa.ttf".to_owned()];
        assert_eq!(
            pick(Some("/f/ipa.ttf"), &covering).as_deref(),
            Some("/f/ipa.ttf")
        );
        assert_eq!(
            pick(Some("/f/dejavu.ttf"), &covering).as_deref(),
            Some("/f/han.ttc")
        );
        assert_eq!(pick(Some("/f/dejavu.ttf"), &[]), None);
    }
}
