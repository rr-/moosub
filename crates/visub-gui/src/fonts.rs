//! The fonts: egui's own, with a CJK font from the system after them so
//! Japanese renders (egui ships none). Qt found one through fontconfig;
//! here a few usual paths are tried, as `spikes/ime` does.

use eframe::egui::{Context, FontData, FontDefinitions, FontFamily};

const CJK_CANDIDATES: &[&str] = &[
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/noto/NotoSansJP-Regular.otf",
    "/usr/share/fonts/TTF/ipag.ttf",
    "C:\\Windows\\Fonts\\YuGothR.ttc",
    "C:\\Windows\\Fonts\\msgothic.ttc",
];

/// Adds the first CJK font found to both families, as a fallback.
pub(crate) fn install(ctx: &Context) {
    let Some(bytes) = CJK_CANDIDATES
        .iter()
        .find_map(|path| std::fs::read(path).ok())
    else {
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
