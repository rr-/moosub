//! The fonts: egui's own, with a CJK font from the system after them so
//! Japanese renders (egui ships none). Qt found one through fontconfig,
//! so fontconfig is asked first; a few usual paths are the fallback
//! where it is missing (Windows, a bare container).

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

/// The first CJK font found: fontconfig's, else one of the usual paths.
/// Slow enough (fontconfig, a file of megabytes) to run on a thread
/// while the editor opens.
pub(crate) fn find_cjk() -> Option<Vec<u8>> {
    let path = timed("asking fontconfig for a CJK font", fontconfig_font);
    let from_fontconfig =
        path.and_then(|path| timed(&format!("reading {path}"), || std::fs::read(&path).ok()));
    from_fontconfig.or_else(|| {
        CJK_CANDIDATES
            .iter()
            .find_map(|path| std::fs::read(path).ok())
    })
}

/// Adds `cjk`, the font [`find_cjk`] found, to both families, as a
/// fallback.
pub(crate) fn install(ctx: &Context, cjk: Option<Vec<u8>>) {
    let Some(bytes) = cjk else {
        log::warn!("no CJK font found; Japanese will render as boxes");
        return;
    };
    let mut fonts = FontDefinitions::default();
    fonts
        .font_data
        .insert("cjk".into(), FontData::from_owned(bytes).into());
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.entry(family).or_default().push("cjk".into());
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
