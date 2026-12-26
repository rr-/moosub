//! Port of `bubblesub2/media/video_crop.py`: the `Video Crop` header, the
//! part of the video file that is the picture.
//!
//! A video with bars burned into it (a 4:3 show in a 16:9 file) is
//! cropped with `Video Crop: W:H:X:Y` (the format `oc detect-crop`
//! prints), so the editor shows, and scripts and autobreak measure, the
//! picture alone. Python logs a malformed header once; here the parser
//! returns it as an error and the caller reports it.

use std::fmt;

use crate::document::Document;
use crate::document::ordered_map::OrderedMap;
use crate::includes::IncludeCache;

/// The Script Info key.
pub const KEY: &str = "Video Crop";

/// A crop in the video's pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// A `Video Crop` value that is not `W:H:X:Y` with a positive size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadCrop(pub String);

impl fmt::Display for BadCrop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{KEY}: {:?} is not W:H:X:Y, ignored", self.0)
    }
}

impl std::error::Error for BadCrop {}

/// The crop `info`'s `Video Crop` header gives; `Ok(None)` when it is
/// absent or empty.
pub fn parse_video_crop(info: &OrderedMap<String>) -> Result<Option<Crop>, BadCrop> {
    let value = info.get(KEY).map_or("", |value| value.trim());
    if value.is_empty() {
        return Ok(None);
    }
    let bad = || BadCrop(value.to_owned());
    let mut parts = value.split(':').map(|part| part.trim().parse::<i64>());
    let mut next = || parts.next().ok_or_else(bad)?.map_err(|_| bad());
    let (width, height, x, y) = (next()?, next()?, next()?, next()?);
    if next().is_ok() || width <= 0 || height <= 0 || x < 0 || y < 0 {
        return Err(bad());
    }
    let to_u32 = |n: i64| u32::try_from(n).map_err(|_| bad());
    Ok(Some(Crop {
        x: to_u32(x)?,
        y: to_u32(y)?,
        width: to_u32(width)?,
        height: to_u32(height)?,
    }))
}

/// `document`'s crop, its includes' headers counted; a missing include
/// leaves the document's own header (it is reported where includes are
/// used).
pub fn video_crop_of(
    document: &Document,
    includes: &mut IncludeCache,
) -> Result<Option<Crop>, BadCrop> {
    match includes.script_info_of(document) {
        Ok(info) => parse_video_crop(&info),
        Err(_) => parse_video_crop(&document.script_info),
    }
}

/// `crop` as mpv's `video-crop` (`WxH+X+Y`); empty for none.
pub fn mpv_crop(crop: Option<Crop>) -> String {
    crop.map_or_else(String::new, |c| {
        format!("{}x{}+{}+{}", c.width, c.height, c.x, c.y)
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::test_support::TempDir;

    fn info(value: &str) -> OrderedMap<String> {
        let mut info = OrderedMap::default();
        info.insert(KEY, value.to_owned());
        info
    }

    const fn crop(x: u32, y: u32, width: u32, height: u32) -> Crop {
        Crop {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn the_header_is_width_height_x_y() {
        let expected = Some(crop(240, 0, 1440, 1080));
        assert_eq!(parse_video_crop(&info("1440:1080:240:0")), Ok(expected));
        assert_eq!(parse_video_crop(&info(" 1440:1080:240:0 ")), Ok(expected));
    }

    #[test]
    fn no_header_is_no_crop() {
        assert_eq!(parse_video_crop(&OrderedMap::default()), Ok(None));
        assert_eq!(parse_video_crop(&info("")), Ok(None));
    }

    #[test]
    fn a_bad_header_is_an_error_naming_the_key() {
        for value in [
            "1440x1080",
            "1440:1080:240",
            "a:b:c:d",
            "0:1080:0:0",
            "10:10:-1:0",
        ] {
            let error = parse_video_crop(&info(value)).expect_err(value);
            assert!(error.to_string().contains("Video Crop"), "{value}");
        }
    }

    #[test]
    fn mpv_gets_the_crop_in_its_own_format() {
        assert_eq!(mpv_crop(Some(crop(240, 0, 1440, 1080))), "1440x1080+240+0");
        assert_eq!(mpv_crop(None), "");
    }

    #[test]
    fn an_included_header_counts() {
        let dir = TempDir::new();
        fs::write(
            dir.path().join("common.bsub"),
            "[Script Info]\nVideo Crop: 1440:1080:240:0\n",
        )
        .unwrap();
        let mut document = Document::new();
        document.source_path = Some(dir.path().join("ep.bsub"));
        document
            .script_info
            .insert("Include", "common.bsub".to_owned());
        let found = video_crop_of(&document, &mut IncludeCache::new());
        assert_eq!(found, Ok(Some(crop(240, 0, 1440, 1080))));
    }

    #[test]
    fn a_missing_include_leaves_the_documents_own_header() {
        let dir = TempDir::new();
        let mut document = Document::new();
        document.source_path = Some(dir.path().join("ep.bsub"));
        document
            .script_info
            .insert("Include", "nothing.bsub".to_owned());
        document.script_info.insert(KEY, "10:10:0:0".to_owned());
        let found = video_crop_of(&document, &mut IncludeCache::new());
        assert_eq!(found, Ok(Some(crop(0, 0, 10, 10))));
    }
}
