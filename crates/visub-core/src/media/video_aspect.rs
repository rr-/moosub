//! Port of `bubblesub2/media/video_aspect.py`: a video's display aspect
//! ratio, kept per file.
//!
//! Text measured for a script has to know it: libass keeps glyphs
//! undistorted on screen, so on a video whose shape differs from the
//! script's `PlayRes` the same text spans a different share of
//! `PlayResX`. Python runs `ffprobe` itself; here the probe is the
//! caller's, handed to [`AspectCache::display_aspect`]: a backend that
//! opened the file builds the [`Shape`] from its [`VideoInfo`], and one
//! that runs `ffprobe` parses that output itself (container crops such
//! as Matroska's `PixelCrop` included), so no ffprobe JSON reaches core.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::media::backend::VideoInfo;
use crate::media::video_crop::Crop;

/// A picture's display aspect and its size in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    pub aspect: f64,
    pub width: u32,
    pub height: u32,
}

impl Shape {
    /// The shape of `info`'s picture: its size (less any container crop,
    /// as the backend reports it) at its sample aspect ratio, where a
    /// null ratio counts as 1. `None` for an empty picture.
    pub fn of(info: &VideoInfo) -> Option<Self> {
        if info.width == 0 || info.height == 0 {
            return None;
        }
        let sample = if info.sample_aspect > 0.0 {
            info.sample_aspect
        } else {
            1.0
        };
        Some(Self {
            aspect: f64::from(info.width) * sample / f64::from(info.height),
            width: info.width,
            height: info.height,
        })
    }
}

/// A file's size and modification time.
type Stamp = (u64, Option<SystemTime>);

/// Shapes by path, with the size and modification time they were read
/// at, so a replaced file is probed again.
#[derive(Debug, Default)]
pub struct AspectCache {
    shapes: HashMap<PathBuf, (Stamp, Option<Shape>)>,
}

impl AspectCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Width over height of `path`'s first video stream as displayed;
    /// `None` when it can't be read. With a `Video Crop`, that of the
    /// picture it cuts out. `probe` runs when the file is new or changed.
    pub fn display_aspect(
        &mut self,
        path: &Path,
        crop: Option<Crop>,
        probe: impl FnOnce(&Path) -> Option<Shape>,
    ) -> Option<f64> {
        let shape = self.shape(path, probe)?;
        let Some(crop) = crop else {
            return Some(shape.aspect);
        };
        // the sample aspect ratio stays that of the whole picture
        let sample = shape.aspect * f64::from(shape.height) / f64::from(shape.width);
        Some(f64::from(crop.width) * sample / f64::from(crop.height))
    }

    fn shape(&mut self, path: &Path, probe: impl FnOnce(&Path) -> Option<Shape>) -> Option<Shape> {
        let meta = fs::metadata(path).ok()?;
        let stamp = (meta.len(), meta.modified().ok());
        if let Some((seen, shape)) = self.shapes.get(path)
            && *seen == stamp
        {
            return *shape;
        }
        let shape = probe(path);
        self.shapes.insert(path.to_owned(), (stamp, shape));
        shape
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::test_support::TempDir;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn a_shape_is_its_size_times_its_sample_aspect() {
        let info = |width, height, sample_aspect| VideoInfo {
            width,
            height,
            sample_aspect,
            ..VideoInfo::default()
        };
        let anamorphic = Shape::of(&info(1440, 1080, 4.0 / 3.0)).unwrap();
        assert!(close(anamorphic.aspect, 16.0 / 9.0));
        assert_eq!((anamorphic.width, anamorphic.height), (1440, 1080));
        // a null sample aspect (`0:1`) is square pixels
        assert!(close(
            Shape::of(&info(640, 480, 0.0)).unwrap().aspect,
            4.0 / 3.0
        ));
        assert_eq!(Shape::of(&VideoInfo::default()), None);
    }

    #[test]
    fn a_missing_file_has_no_aspect() {
        let dir = TempDir::new();
        let found = AspectCache::new().display_aspect(&dir.path().join("x.mkv"), None, |_| {
            panic!("a missing file is not probed")
        });
        assert_eq!(found, None);
    }

    #[test]
    fn a_file_is_probed_again_only_once_it_changes() {
        let dir = TempDir::new();
        let video = dir.path().join("ep.mkv");
        fs::write(&video, "one").unwrap();
        let probed = Cell::new(0);
        let probe = |_: &Path| {
            probed.set(probed.get() + 1);
            Some(Shape {
                aspect: 16.0 / 9.0,
                width: 16,
                height: 9,
            })
        };
        let mut cache = AspectCache::new();
        assert!(close(
            cache.display_aspect(&video, None, probe).unwrap(),
            16.0 / 9.0
        ));
        assert!(close(
            cache.display_aspect(&video, None, probe).unwrap(),
            16.0 / 9.0
        ));
        fs::write(&video, "two!").unwrap();
        cache.display_aspect(&video, None, probe);
        assert_eq!(probed.get(), 2);
    }

    fn probed(width: u32, height: u32) -> impl Fn(&Path) -> Option<Shape> {
        move |_| {
            Some(Shape {
                aspect: 16.0 / 9.0,
                width,
                height,
            })
        }
    }

    #[test]
    fn a_crop_gives_the_aspect_of_its_picture() {
        let dir = TempDir::new();
        let video = dir.path().join("bars.mkv");
        fs::write(&video, "x").unwrap();
        let mut cache = AspectCache::new();
        let crop = Crop {
            x: 240,
            y: 0,
            width: 1440,
            height: 1080,
        };
        let cropped = cache.display_aspect(&video, Some(crop), probed(1920, 1080));
        assert!(close(cropped.unwrap(), 4.0 / 3.0));
        let whole = cache.display_aspect(&video, None, probed(1920, 1080));
        assert!(close(whole.unwrap(), 16.0 / 9.0));
    }

    #[test]
    fn a_crop_keeps_the_sample_aspect_ratio() {
        let dir = TempDir::new();
        let video = dir.path().join("anamorphic.mkv");
        fs::write(&video, "x").unwrap();
        // 720x480 at 32:27: 16:9 shown
        let crop = Crop {
            x: 0,
            y: 0,
            width: 360,
            height: 480,
        };
        let found = AspectCache::new().display_aspect(&video, Some(crop), probed(720, 480));
        assert!(close(
            found.unwrap(),
            360.0 * (16.0 / 9.0 * 480.0 / 720.0) / 480.0
        ));
    }
}
