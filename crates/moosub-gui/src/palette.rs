//! Port of `bubblesub2_qt/qpalette.py`: the theme's few generic colours
//! onto egui's [`Visuals`], so egui's own widgets (the tab bar, buttons,
//! popups' frames, text) follow `:theme` without a `ui.*` setting each.
//!
//! As in Python every colour here is a palette field (`alternate_bg`,
//! `placeholder_fg`), none derived. egui's roles are not Qt's: the window
//! and the panels take `window_bg`, the faint background (striped rows)
//! `alternate_bg`, a selection `lane_edge_current` under `window_bg`
//! text, weak text `placeholder_fg`; widgets keep egui's own fills for
//! hover and press, which the palette has no fields for, but draw their
//! text in `window_fg`.

use eframe::egui::{Stroke, Visuals};

use crate::colors::ThemedColors;

/// egui's dark or light visuals (whichever the window background is
/// closer to), recoloured with the theme's.
pub(crate) fn visuals(colors: &ThemedColors) -> Visuals {
    let mut visuals = if is_dark(colors) {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.override_text_color = Some(colors.window_fg);
    visuals.weak_text_color = Some(colors.placeholder_fg);
    visuals.window_fill = colors.window_bg;
    visuals.panel_fill = colors.window_bg;
    visuals.extreme_bg_color = colors.window_bg;
    visuals.text_edit_bg_color = Some(colors.window_bg);
    visuals.faint_bg_color = colors.alternate_bg;
    visuals.selection.bg_fill = colors.lane_edge_current;
    visuals.selection.stroke = Stroke::new(1.0, colors.window_bg);
    let widgets = &mut visuals.widgets;
    for state in [
        &mut widgets.noninteractive,
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        state.fg_stroke.color = colors.window_fg;
    }
    widgets.noninteractive.bg_fill = colors.window_bg;
    widgets.inactive.weak_bg_fill = colors.window_bg;
    visuals
}

/// Whether the window background is darker than mid grey.
fn is_dark(colors: &ThemedColors) -> bool {
    let [r, g, b, _] = colors.window_bg.to_srgba_unmultiplied();
    u16::from(r) + u16::from(g) + u16::from(b) < 3 * 128
}

#[cfg(test)]
mod tests {
    use moosub_core::settings::{Color, Settings};

    use super::*;

    #[test]
    fn generic_roles_take_the_theme_colours() {
        let colors = ThemedColors::new(&Settings::default().palette.ui);
        let visuals = visuals(&colors);
        assert_eq!(visuals.panel_fill, colors.window_bg);
        assert_eq!(visuals.override_text_color, Some(colors.window_fg));
        assert_eq!(visuals.faint_bg_color, colors.alternate_bg);
        assert_eq!(visuals.selection.bg_fill, colors.lane_edge_current);
        assert_eq!(visuals.weak_text_color, Some(colors.placeholder_fg));
    }

    #[test]
    fn a_light_background_starts_from_egui_light_visuals() {
        let mut palette = Settings::default().palette.ui;
        assert!(visuals(&ThemedColors::new(&palette)).dark_mode);
        assert!(palette.set("window_bg", Color::parse("#f0f0f0").expect("a colour")));
        assert!(!visuals(&ThemedColors::new(&palette)).dark_mode);
    }
}
