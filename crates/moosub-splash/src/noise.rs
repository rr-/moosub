//! The spots: three-dimensional value noise, its third axis time,
//! thresholded into soft-edged blobs with a paler halo.

/// The noise's coarsest cell, in points: about a spot's size.
const CELL: f32 = 64.0;
/// How fast the spots morph, in cells per second along the time axis.
const MORPH: f32 = 0.45;

#[expect(clippy::cast_precision_loss, reason = "small counts")]
pub(crate) fn to_f32(n: usize) -> f32 {
    n as f32
}

/// One alpha per texel of a `size` texture, row by row, at `t` seconds,
/// a texel `texel` points wide: two octaves of the noise, cut into
/// spots with a paler halo round them.
pub(crate) fn spot_mask(size: [usize; 2], texel: f32, t: f32) -> Vec<u8> {
    let z = t * MORPH;
    let mut mask = Vec::with_capacity(size[0] * size[1]);
    for y in 0..size[1] {
        for x in 0..size[0] {
            let (px, py) = (
                (to_f32(x) + 0.5) * texel / CELL,
                (to_f32(y) + 0.5) * texel / CELL,
            );
            let n = 0.7 * noise(px, py, z) + 0.3 * noise(2.0 * px + 17.3, 2.0 * py + 5.1, 2.0 * z);
            let alpha = 0.3 * smoothstep(0.49, 0.53, n) + 0.7 * smoothstep(0.56, 0.6, n);
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "alpha is in 0..=1"
            )]
            mask.push((alpha * 255.0).round() as u8);
        }
    }
    mask
}

/// Value noise in 0..1: random values at the integer lattice, blended
/// smoothly between them.
fn noise(x: f32, y: f32, z: f32) -> f32 {
    let (fx, fy, fz) = (x.floor(), y.floor(), z.floor());
    #[expect(clippy::cast_possible_truncation, reason = "small lattice coordinates")]
    let (x0, y0, z0) = (fx as i32, fy as i32, fz as i32);
    let (tx, ty, tz) = (smooth(x - fx), smooth(y - fy), smooth(z - fz));
    let plane = |k: i32| {
        let top = lerp(hash(x0, y0, k), hash(x0 + 1, y0, k), tx);
        let bottom = lerp(hash(x0, y0 + 1, k), hash(x0 + 1, y0 + 1, k), tx);
        lerp(top, bottom, ty)
    };
    lerp(plane(z0), plane(z0 + 1), tz)
}

/// A lattice point's value in 0..1, the same each run.
fn hash(x: i32, y: i32, z: i32) -> f32 {
    #[expect(clippy::cast_sign_loss, reason = "only the bits matter")]
    let mut h = (x as u32).wrapping_mul(0x8da6_b343)
        ^ (y as u32).wrapping_mul(0xd816_3841)
        ^ (z as u32).wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    #[expect(clippy::cast_precision_loss, reason = "noise needs no precision")]
    let value = (h >> 8) as f32 / (1u32 << 24) as f32;
    value
}

fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

pub(crate) fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    smooth(((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0))
}

pub(crate) fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: [usize; 2] = [160, 120];
    /// How many points one texel covers in the tests' frames.
    const TEXEL: f32 = 2.0;

    #[test]
    fn a_frame_has_spots_and_milk() {
        for t in [0.0, 0.7, 3.1] {
            let mask = spot_mask(FRAME, TEXEL, t);
            let spotted = mask.iter().filter(|&&alpha| alpha > 128).count();
            let share = spotted * 100 / mask.len();
            assert!((5..=60).contains(&share), "{share}% spotted at {t}s");
        }
    }

    #[test]
    fn the_spots_morph_a_little_each_frame() {
        let changed = |a: f32, b: f32| {
            let (a, b) = (spot_mask(FRAME, TEXEL, a), spot_mask(FRAME, TEXEL, b));
            a.iter()
                .zip(&b)
                .filter(|(a, b)| a.abs_diff(**b) > 64)
                .count()
                * 1000
                / a.len()
        };
        let frame = changed(1.0, 1.0 + 1.0 / 60.0);
        let second = changed(1.0, 2.0);
        assert!(frame < 20, "{frame}‰ changed in a frame");
        assert!(second > 50, "{second}‰ changed in a second");
    }
}
