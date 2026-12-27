//! Colour maths for the video pane: the YUV to RGB conversion the shader
//! runs, and the subtitle colour mangling mpv applies for a script's
//! `YCbCr Matrix` (`--sub-ass-vsfilter-color-compat=basic`, mpv's
//! default, which bubblesub2 plays with).
//!
//! `VSFilter` turned a script's RGB colours into YUV with BT.601 and let
//! the player turn them back with the video's own matrix, so on a BT.709
//! video every colour came out shifted, and typesetters matched colours
//! through that shift. A script says so with `YCbCr Matrix: TV.601` (or
//! by having no such line); mpv then shifts the colours the same way,
//! and so does this pane. `None` (or a matrix that matches the video)
//! leaves them alone. Like mpv's `basic` mode, only limited-range BT.601
//! scripts over limited-range BT.709 video are shifted.

use moosub_core::media::video_frame::{ColorInfo, Matrix};

/// A script's `YCbCr Matrix`, as far as the mangling cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScriptMatrix {
    /// The line is missing: `VSFilter`'s BT.601, limited range.
    Missing,
    /// `None`: the colours are meant as they are.
    None,
    /// A known matrix and whether it is the full (PC) range.
    Known(Matrix, bool),
    /// A value mpv does not shift for (FCC, 240M, garbage).
    Other,
}

/// The `YCbCr Matrix` line of `ass`'s `[Script Info]`.
pub(crate) fn script_matrix(ass: &str) -> ScriptMatrix {
    let mut in_info = false;
    for line in ass.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            if in_info {
                break;
            }
            in_info = line.eq_ignore_ascii_case("[script info]");
            continue;
        }
        if !in_info {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("YCbCr Matrix") {
            return parse_matrix(value.trim());
        }
    }
    ScriptMatrix::Missing
}

fn parse_matrix(value: &str) -> ScriptMatrix {
    let lower = value.to_ascii_lowercase();
    match lower.as_str() {
        "none" => ScriptMatrix::None,
        "tv.601" => ScriptMatrix::Known(Matrix::Bt601, false),
        "pc.601" => ScriptMatrix::Known(Matrix::Bt601, true),
        "tv.709" => ScriptMatrix::Known(Matrix::Bt709, false),
        "pc.709" => ScriptMatrix::Known(Matrix::Bt709, true),
        _ => ScriptMatrix::Other,
    }
}

/// An affine map of straight RGB (0 to 1): `rgb' = m * rgb + offset`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Mangle {
    m: [[f32; 3]; 3],
    offset: [f32; 3],
}

impl Mangle {
    /// `rgba`'s colour as mpv shows it; alpha is kept.
    pub(crate) fn apply(&self, rgba: [f32; 4]) -> [f32; 4] {
        let rgb = [rgba[0], rgba[1], rgba[2]];
        let row = |i: usize| {
            let [a, b, c] = self.m[i];
            (a * rgb[0] + b * rgb[1] + c * rgb[2] + self.offset[i]).clamp(0.0, 1.0)
        };
        [row(0), row(1), row(2), rgba[3]]
    }
}

/// Kr and Kb of `matrix`.
const fn weights(matrix: Matrix) -> (f32, f32) {
    match matrix {
        Matrix::Bt601 => (0.299, 0.114),
        Matrix::Bt709 => (0.2126, 0.0722),
        Matrix::Bt2020 => (0.2627, 0.0593),
    }
}

/// Rows of the matrix from (Y, Cb, Cr) to RGB, Y in 0..1 and the chroma
/// in -0.5..0.5; the fourth column is padding for the shader.
pub(crate) fn yuv_to_rgb(matrix: Matrix) -> [[f32; 4]; 3] {
    let (kr, kb) = weights(matrix);
    let kg = 1.0 - kr - kb;
    [
        [1.0, 0.0, 2.0 * (1.0 - kr), 0.0],
        [
            1.0,
            -2.0 * kb * (1.0 - kb) / kg,
            -2.0 * kr * (1.0 - kr) / kg,
            0.0,
        ],
        [1.0, 2.0 * (1.0 - kb), 0.0, 0.0],
    ]
}

/// Maps a normalised texture sample back to Y in 0..1 and the chroma in
/// -0.5..0.5 (`value = sample * mul + add`): luma's mul and add, then
/// the chroma's. `uploaded_16` says whether the samples went up as
/// 16-bit texels; without, ones wider than 8 bits were shifted to 8.
pub(crate) fn sample_range(color: ColorInfo, bits: u8, uploaded_16: bool) -> [f32; 4] {
    let container = if uploaded_16 { 65535.0 } else { 255.0 };
    let bits = if uploaded_16 { i32::from(bits) } else { 8 };
    let step = 2_f32.powi(bits - 8);
    let max = 2_f32.powi(bits) - 1.0;
    if color.full_range {
        let mid = 2_f32.powi(bits - 1);
        [container / max, 0.0, container / max, -mid / max]
    } else {
        [
            container / (219.0 * step),
            -16.0 / 219.0,
            container / (224.0 * step),
            -128.0 / 224.0,
        ]
    }
}

/// RGB to (Y, Cb, Cr) code values out of 255, as `matrix` at the range
/// encodes them: an affine map.
fn rgb_to_codes(matrix: Matrix, full: bool) -> ([[f32; 3]; 3], [f32; 3]) {
    let (kr, kb) = weights(matrix);
    let kg = 1.0 - kr - kb;
    let y = [kr, kg, kb];
    let cb = [-kr, -kg, 1.0 - kb].map(|w| w / (2.0 * (1.0 - kb)));
    let cr = [1.0 - kr, -kg, -kb].map(|w| w / (2.0 * (1.0 - kr)));
    let (luma, chroma, low) = if full {
        (255.0, 255.0, 0.0)
    } else {
        (219.0, 224.0, 16.0)
    };
    (
        [
            y.map(|w| w * luma),
            cb.map(|w| w * chroma),
            cr.map(|w| w * chroma),
        ],
        [low, 128.0, 128.0],
    )
}

/// The colour shift mpv applies to `script`'s colours over a frame
/// encoded as `video`; `None` when it shows them as they are.
pub(crate) fn mangle(script: ScriptMatrix, video: ColorInfo) -> Option<Mangle> {
    let (matrix, full) = match script {
        ScriptMatrix::Missing => (Matrix::Bt601, false),
        ScriptMatrix::Known(matrix, full) => (matrix, full),
        ScriptMatrix::None | ScriptMatrix::Other => return None,
    };
    // mpv's `basic`: `VSFilter`'s TV.601 over a TV.709 picture, nothing else
    if matrix != Matrix::Bt601 || video.matrix != Matrix::Bt709 || full || video.full_range {
        return None;
    }
    let (encode, codes) = rgb_to_codes(matrix, full);
    let decode = yuv_to_rgb(video.matrix);
    let (luma, chroma, low) = if video.full_range {
        (255.0, 255.0, 0.0)
    } else {
        (219.0, 224.0, 16.0)
    };
    // codes -> normalised YCbCr with the video's range
    let scale = [1.0 / luma, 1.0 / chroma, 1.0 / chroma];
    let shift = [low / luma, 128.0 / chroma, 128.0 / chroma];
    let mut m = [[0.0; 3]; 3];
    let mut offset = [0.0; 3];
    for (row, out) in decode.iter().enumerate() {
        for (k, &weight) in out[..3].iter().enumerate() {
            for (col, cell) in m[row].iter_mut().enumerate() {
                *cell += weight * scale[k] * encode[k][col];
            }
            offset[row] += weight * (scale[k] * codes[k] - shift[k]);
        }
    }
    Some(Mangle { m, offset })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BT709_TV: ColorInfo = ColorInfo {
        matrix: Matrix::Bt709,
        full_range: false,
        guessed_matrix: false,
    };

    fn close(a: [f32; 4], b: [f32; 4]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.002)
    }

    #[test]
    fn the_matrix_line_is_read_from_script_info_only() {
        let ass = "[Script Info]\nTitle: x\nYCbCr Matrix: TV.709\n\n[V4+ Styles]\n";
        assert_eq!(
            script_matrix(ass),
            ScriptMatrix::Known(Matrix::Bt709, false)
        );
        let later = "[Script Info]\nTitle: x\n[Events]\nYCbCr Matrix: None\n";
        assert_eq!(script_matrix(later), ScriptMatrix::Missing);
    }

    #[test]
    fn matrix_values_parse_as_libass_reads_them() {
        for (value, want) in [
            ("None", ScriptMatrix::None),
            ("pc.601", ScriptMatrix::Known(Matrix::Bt601, true)),
            ("TV.601", ScriptMatrix::Known(Matrix::Bt601, false)),
            ("PC.709", ScriptMatrix::Known(Matrix::Bt709, true)),
            ("TV.FCC", ScriptMatrix::Other),
        ] {
            let ass = format!("[Script Info]\nYCbCr Matrix: {value}\n");
            assert_eq!(script_matrix(&ass), want, "{value}");
        }
    }

    #[test]
    fn a_matching_or_none_matrix_leaves_colours_alone() {
        assert_eq!(mangle(ScriptMatrix::None, BT709_TV), None);
        assert_eq!(
            mangle(ScriptMatrix::Known(Matrix::Bt709, false), BT709_TV),
            None
        );
        let bt601 = ColorInfo {
            matrix: Matrix::Bt601,
            ..BT709_TV
        };
        assert_eq!(mangle(ScriptMatrix::Missing, bt601), None);
    }

    #[test]
    fn full_range_on_either_side_leaves_colours_alone() {
        let pc_709 = ColorInfo {
            full_range: true,
            ..BT709_TV
        };
        assert_eq!(
            mangle(ScriptMatrix::Known(Matrix::Bt601, true), BT709_TV),
            None
        );
        assert_eq!(
            mangle(ScriptMatrix::Known(Matrix::Bt601, false), pc_709),
            None
        );
        assert_eq!(mangle(ScriptMatrix::Missing, pc_709), None);
    }

    #[test]
    fn a_601_script_over_709_video_shifts_as_vsfilter_did() {
        let shift = mangle(ScriptMatrix::Missing, BT709_TV).unwrap();
        // greys have no chroma: they stay put
        assert!(close(shift.apply([0.5; 4]), [0.5; 4]));
        assert!(close(
            shift.apply([1.0, 1.0, 1.0, 0.3]),
            [1.0, 1.0, 1.0, 0.3]
        ));
        // pure red: 601's YCbCr read back as 709 gains some green
        let red = shift.apply([1.0, 0.0, 0.0, 1.0]);
        assert!(red[0] > 0.99, "{red:?}");
        assert!((red[1] - 0.097).abs() < 0.005, "{red:?}");
        assert!(red[2] < 0.01, "{red:?}");
    }

    #[test]
    fn full_range_samples_map_to_unit_luma() {
        let full = ColorInfo {
            full_range: true,
            ..BT709_TV
        };
        let [mul, add, ..] = sample_range(full, 8, false);
        assert!((mul + add - 1.0).abs() < 1e-6);
        let [mul, add, cmul, cadd] = sample_range(BT709_TV, 10, true);
        // 10-bit white (940) in a 16-bit texel is 940 / 65535
        assert!((940.0 / 65535.0 * mul + add - 1.0).abs() < 1e-4);
        assert!((512.0 / 65535.0 * cmul + cadd).abs() < 1e-4);
    }
}
