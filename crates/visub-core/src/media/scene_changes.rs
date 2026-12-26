//! Port of `bubblesub2/media/scene_changes.py`: scene changes, found in
//! the video band's thumbnails.
//!
//! The band keeps a small thumbnail of each frame; at a cut it changes all
//! at once, between two frames. Movement changes it too (in limited
//! animation, in jumps every two or three frames), so a jump counts as a
//! cut only when it clearly beats every other change around it. The
//! thresholds were tuned in bubblesub2 on hand-timed episodes; see its
//! module doc.

/// A cut changes the thumbnail by at least this much (mean of 0-255
/// values)...
pub const MIN_JUMP: f64 = 8.0;
/// ...and by this many times more than any other change within...
pub const OVER_NEIGHBOURS: f64 = 1.5;
/// ...this many frames either side, except its direct neighbours: a cut
/// that falls between two encoded frames can take two.
pub const NEIGHBOURHOOD: usize = 12;

/// Finds cuts, keeping its scratch between calls.
#[derive(Debug, Default)]
pub struct SceneChanges {
    jumps: Vec<f64>,
}

impl SceneChanges {
    pub fn new() -> Self {
        Self::default()
    }

    /// The first frame of each new shot, written over `out`, for frames'
    /// thumbnails (`thumbs`, `frame_len` bytes each) of which `computed`
    /// tells which are real.
    pub fn find(
        &mut self,
        thumbs: &[u8],
        frame_len: usize,
        computed: &[bool],
        out: &mut Vec<usize>,
    ) {
        out.clear();
        let frames = thumbs.len().checked_div(frame_len).unwrap_or(0);
        if frames < 2 {
            return;
        }
        #[expect(
            clippy::cast_precision_loss,
            reason = "a thumbnail's byte count is small"
        )]
        let len = frame_len as f64;
        self.jumps.clear();
        self.jumps.extend((1..frames).map(|i| {
            if !(computed[i] && computed[i - 1]) {
                return 0.0;
            }
            let (before, after) = (
                &thumbs[(i - 1) * frame_len..i * frame_len],
                &thumbs[i * frame_len..(i + 1) * frame_len],
            );
            let total: u64 = before
                .iter()
                .zip(after)
                .map(|(a, b)| u64::from(a.abs_diff(*b)))
                .sum();
            #[expect(clippy::cast_precision_loss, reason = "sums stay far below 2^52")]
            let total = total as f64;
            total / len
        }));
        let n = NEIGHBOURHOOD;
        for (i, &jump) in self.jumps.iter().enumerate() {
            if jump <= MIN_JUMP {
                continue;
            }
            let around = self.jumps[i.saturating_sub(n)..(i + n + 1).min(self.jumps.len())]
                .iter()
                .enumerate()
                .filter(|(k, _)| (i.saturating_sub(n) + k).abs_diff(i) > 1)
                .map(|(_, &v)| v)
                .fold(0.0, f64::max);
            if jump > OVER_NEIGHBOURS * around {
                out.push(i + 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STRIPE: usize = 45 * 3;

    /// Stripes for shots of (length, grey level), each with a little
    /// flicker: a two-pixel bar that moves every other frame.
    fn shots(shots: &[(usize, u8)]) -> Vec<u8> {
        let mut frames = Vec::new();
        for &(length, level) in shots {
            for i in 0..length {
                let mut stripe = [level; STRIPE];
                let row = (i / 2) % 40;
                stripe[row * 3..(row + 2) * 3].fill(level.saturating_add(60));
                frames.extend_from_slice(&stripe);
            }
        }
        frames
    }

    fn cuts(thumbs: &[u8], computed: &[bool]) -> Vec<usize> {
        let mut out = Vec::new();
        SceneChanges::new().find(thumbs, STRIPE, computed, &mut out);
        out
    }

    #[test]
    fn finds_the_first_frame_of_each_new_shot() {
        let stripes = shots(&[(30, 40), (20, 200), (40, 90)]);
        assert_eq!(cuts(&stripes, &[true; 90]), [30, 50]);
    }

    #[test]
    fn movement_alone_is_no_cut() {
        let stripes = shots(&[(60, 120)]);
        assert!(cuts(&stripes, &[true; 60]).is_empty());
    }

    #[test]
    fn frames_not_computed_yet_are_ignored() {
        let mut stripes = shots(&[(30, 40), (30, 200)]);
        let mut computed = [true; 60];
        // not decoded yet: zeros, as the cache holds them
        stripes[40 * STRIPE..].fill(0);
        computed[40..].fill(false);
        assert_eq!(cuts(&stripes, &computed), [30]);
    }

    #[test]
    fn one_frame_has_no_cuts() {
        assert!(cuts(&shots(&[(1, 9)]), &[true]).is_empty());
    }
}
