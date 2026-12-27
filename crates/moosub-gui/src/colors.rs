//! Port of `bubblesub2_qt/colorutil.py`: the theme's UI colours, ready to
//! paint.
//!
//! [`ThemedColors`] holds one [`Color32`] per [`UiPaletteSettings`] field,
//! under the same name. The app owns the only instance and rebuilds it
//! when the settings change ([`ThemedColors::update`]); panes borrow it
//! through [`PaneCx::colors`](crate::pane::PaneCx::colors) and never build
//! their own or derive a colour while painting. A colour a pane needs
//! that is no field yet becomes a new `UiPaletteSettings` field (and a
//! line in both theme files), so `:theme` controls it.
//!
//! Differences from Python: Python parses lazily and caches until the
//! next settings event; here every colour is converted at once on a
//! change (one conversion per field), and reading one is a field access.

use eframe::egui::Color32;
use moosub_core::settings::{Color, UiPaletteSettings};

/// Converts a palette colour; the six-digit form is opaque.
pub(crate) fn color32(color: Color) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r, color.g, color.b, color.a.unwrap_or(u8::MAX))
}

macro_rules! themed_colors {
    ($($(#[$meta:meta])* $name:ident: Color = $default:expr;)*) => {
        /// The UI palette as egui colours: one field per
        /// [`UiPaletteSettings`] field.
        #[derive(Debug, Clone, PartialEq)]
        pub(crate) struct ThemedColors {
            $(pub(crate) $name: Color32,)*
            palette: UiPaletteSettings,
        }

        impl ThemedColors {
            pub(crate) fn new(palette: &UiPaletteSettings) -> Self {
                Self {
                    $($name: color32(palette.$name),)*
                    palette: *palette,
                }
            }
        }
    };
}

// the fields come from core's declaration of the palette
moosub_core::ui_palette_fields!(themed_colors);

impl ThemedColors {
    /// Takes `palette`'s colours if they differ from the ones held;
    /// whether they did, so the caller restyles only then.
    pub(crate) fn update(&mut self, palette: &UiPaletteSettings) -> bool {
        if self.palette == *palette {
            return false;
        }
        *self = Self::new(palette);
        true
    }
}

#[cfg(test)]
mod tests {
    use moosub_core::settings::Settings;

    use super::*;

    fn parse(text: &str) -> Color {
        Color::parse(text).expect("a colour")
    }

    #[test]
    fn six_digits_are_opaque() {
        assert_eq!(
            color32(parse("#102030")),
            Color32::from_rgb(0x10, 0x20, 0x30)
        );
    }

    #[test]
    fn eight_digits_are_rrggbbaa_not_aarrggbb() {
        let color = color32(parse("#4a1c5e80"));
        assert_eq!(color.to_srgba_unmultiplied(), [0x4a, 0x1c, 0x5e, 0x80]);
    }

    #[test]
    fn every_field_comes_from_the_palette_of_the_same_name() {
        let palette = Settings::default().palette.ui;
        let colors = ThemedColors::new(&palette);
        assert_eq!(colors.window_bg, color32(palette.window_bg));
        assert_eq!(colors.grid_tag_fg, color32(palette.grid_tag_fg));
        assert_eq!(
            colors.field_edit_selection_bg,
            color32(palette.field_edit_selection_bg)
        );
    }

    #[test]
    fn update_says_whether_anything_changed() {
        let mut palette = Settings::default().palette.ui;
        let mut colors = ThemedColors::new(&palette);
        assert!(!colors.update(&palette));
        palette.window_bg = parse("#ffffff");
        assert!(colors.update(&palette));
        assert_eq!(colors.window_bg, Color32::WHITE);
        assert!(!colors.update(&palette));
    }
}
