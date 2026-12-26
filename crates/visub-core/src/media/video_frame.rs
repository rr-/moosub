//! Playback pictures: owned YUV frames a backend's decode thread fills
//! and the frontend paints, shared as `Arc<VideoFrame>` and recycled
//! through a [`FramePool`].
//!
//! Analysis reads pictures through the borrowed RGB
//! [`Frame`](crate::media::backend::Frame) on the thread that decoded
//! them. Playback can't: a frame waits in the decoder's queue, sits in
//! the frontend's back-step cache and goes into a paint callback that
//! must be `'static`, all on other threads, and the shader needs the
//! planes as decoded (10-bit samples, the colour matrix) rather than
//! RGB24. A 1080p 10-bit frame is about 6 MB and playback makes 24 to
//! 60 a second, so the planes' buffers go back to the pool when the last
//! `Arc` drops, and a steady stream allocates nothing once warm.
//!
//! The pool's lock is taken twice per frame (once to take buffers, once
//! to give them back), never while a frame is painted or decoded.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError, Weak};

/// The YUV to RGB matrix a frame was encoded with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Matrix {
    Bt601,
    #[default]
    Bt709,
    Bt2020,
}

/// How to turn a frame's samples into colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ColorInfo {
    pub matrix: Matrix,
    /// Full (0-255) rather than limited (16-235) range.
    pub full_range: bool,
    /// The stream left the matrix unspecified and it was guessed from
    /// the picture size.
    pub guessed_matrix: bool,
}

/// One plane (Y, U or V) of a frame.
#[derive(Debug, Default)]
pub struct Plane {
    pub data: Vec<u8>,
    /// Bytes from one row to the next.
    pub stride: usize,
    pub width: usize,
    pub height: usize,
}

/// The size and layout of a frame, which decides its planes' sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameLayout {
    pub width: u32,
    pub height: u32,
    /// Significant bits per sample (8, 10, 12); two bytes a sample above
    /// 8.
    pub bits: u8,
    /// Chroma planes are this many times smaller in x and y (1 for 4:4:4,
    /// 2 for 4:2:0).
    pub chroma_shift: (u8, u8),
}

impl FrameLayout {
    fn bytes_per_sample(self) -> usize {
        if self.bits > 8 { 2 } else { 1 }
    }

    /// Each plane's width and height in samples.
    fn plane_sizes(self) -> [(usize, usize); 3] {
        let (width, height) = (self.width as usize, self.height as usize);
        let (sx, sy) = self.chroma_shift;
        let chroma = (width.div_ceil(1 << sx), height.div_ceil(1 << sy));
        [(width, height), chroma, chroma]
    }
}

type FreeList = Mutex<Vec<[Vec<u8>; 3]>>;

/// A decoded picture for playback.
pub struct VideoFrame {
    pub layout: FrameLayout,
    pub planes: [Plane; 3],
    pub color: ColorInfo,
    pub pts_ms: i64,
    /// Bumped by every seek, so frames decoded before it can be dropped.
    pub generation: u64,
    pool: Weak<FreeList>,
    keep: usize,
}

impl fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoFrame")
            .field("layout", &self.layout)
            .field("color", &self.color)
            .field("pts_ms", &self.pts_ms)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl Drop for VideoFrame {
    /// Give the planes' buffers back to the pool, if it is still there
    /// and not full.
    fn drop(&mut self) {
        let Some(pool) = self.pool.upgrade() else {
            return;
        };
        let mut free = pool.lock().unwrap_or_else(PoisonError::into_inner);
        if free.len() < self.keep {
            free.push(
                self.planes
                    .each_mut()
                    .map(|plane| std::mem::take(&mut plane.data)),
            );
        }
    }
}

/// Recycles frames' plane buffers. The decode thread owns it; frames
/// find their way back from whichever thread drops them last.
#[derive(Debug)]
pub struct FramePool {
    free: Arc<FreeList>,
    /// The most buffer sets kept: the decode queue's depth plus the
    /// frontend's back-step cache, so a steady stream reuses them all.
    keep: usize,
}

impl FramePool {
    pub fn new(keep: usize) -> Self {
        Self {
            free: Arc::default(),
            keep,
        }
    }

    /// A frame of `layout`, its planes sized and tightly strided, in
    /// buffers taken from the pool when it has some (their contents are
    /// stale; the decoder overwrites them).
    pub fn frame(
        &self,
        layout: FrameLayout,
        color: ColorInfo,
        pts_ms: i64,
        generation: u64,
    ) -> VideoFrame {
        let buffers = self
            .free
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop()
            .unwrap_or_default();
        let sample = layout.bytes_per_sample();
        let mut sizes = layout.plane_sizes().into_iter();
        let planes = buffers.map(|mut data| {
            let (width, height) = sizes.next().unwrap_or_default();
            let stride = width * sample;
            data.resize(stride * height, 0);
            Plane {
                data,
                stride,
                width,
                height,
            }
        });
        VideoFrame {
            layout,
            planes,
            color,
            pts_ms,
            generation,
            pool: Arc::downgrade(&self.free),
            keep: self.keep,
        }
    }

    /// How many buffer sets wait to be reused.
    pub fn idle(&self) -> usize {
        self.free
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    const HD10: FrameLayout = FrameLayout {
        width: 1920,
        height: 1080,
        bits: 10,
        chroma_shift: (1, 1),
    };

    #[test]
    fn planes_are_sized_by_the_layout() {
        let pool = FramePool::new(4);
        let frame = pool.frame(HD10, ColorInfo::default(), 0, 0);
        assert_eq!(frame.planes[0].stride, 3840);
        assert_eq!(frame.planes[0].data.len(), 3840 * 1080);
        assert_eq!((frame.planes[1].width, frame.planes[1].height), (960, 540));
        assert_eq!(frame.planes[2].data.len(), 1920 * 540);
    }

    #[test]
    fn a_shared_frame_returns_its_buffers_from_another_thread() {
        let pool = FramePool::new(4);
        let frame = Arc::new(pool.frame(HD10, ColorInfo::default(), 40, 1));
        let luma = frame.planes[0].data.as_ptr();
        let held = Arc::clone(&frame);
        drop(frame);
        assert_eq!(pool.idle(), 0, "still held");
        thread::spawn(move || drop(held)).join().unwrap();
        assert_eq!(pool.idle(), 1);
        let again = pool.frame(HD10, ColorInfo::default(), 80, 1);
        assert_eq!(again.planes[0].data.as_ptr(), luma, "reused");
    }

    #[test]
    fn the_pool_keeps_at_most_its_limit() {
        let pool = FramePool::new(2);
        let frames: Vec<_> = (0..5)
            .map(|n| pool.frame(HD10, ColorInfo::default(), n, 0))
            .collect();
        drop(frames);
        assert_eq!(pool.idle(), 2);
        let orphan = {
            let gone = FramePool::new(2);
            gone.frame(HD10, ColorInfo::default(), 0, 0)
        };
        drop(orphan); // its pool is gone: the buffers are freed
    }
}
