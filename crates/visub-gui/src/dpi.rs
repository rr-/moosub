//! Port of `bubblesub2_qt/dpi.py` and the scale handling of `app.py`.
//!
//! Qt needed a dance here: it rounds fractional display scales to whole
//! ones so 1px borders rasterise alike, then hardcoded pixel sizes had to
//! be scaled back up by the scale the rounding lost (`scaled_px`). egui
//! has none of it: every size is in points, the display's scale
//! (fractional or not) maps points to pixels, and strokes are snapped to
//! pixels when painted. What is left is the `ui.scale` setting, which
//! Python fed to `QT_SCALE_FACTOR` and which becomes egui's zoom factor,
//! applied once at start-up as the setting needs a restart.

/// The zoom factor for the `ui.scale` setting; the setting's own minimum
/// keeps it positive, and a value egui cannot use is 1.
pub(crate) fn zoom_factor(scale: f64) -> f32 {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a UI scale is a small number; f32 holds it"
    )]
    let zoom = scale as f32;
    if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scale_setting_is_the_zoom() {
        assert!((zoom_factor(1.5) - 1.5).abs() < f32::EPSILON);
        assert!((zoom_factor(1.0) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn a_scale_egui_cannot_use_is_one() {
        for scale in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!((zoom_factor(scale) - 1.0).abs() < f32::EPSILON);
        }
    }
}
