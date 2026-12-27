//! The editor's measurer for `visub run`: libass's widths (visub-render's
//! [`LibassMeasurer`]), on the shape of the document's video as
//! `ffprobe` (visub-ffmpeg's probe) reports it, as Python's autobreak
//! measures with `_video_aspect`.
//!
//! Difference from Python: the fonts are those of the `fonts_dir`
//! setting when the session opens; changing it later doesn't reach the
//! measurer.

use std::path::Path;

use visub_core::autobreak::TextMeasurer;
use visub_core::document::{AssStyle, Document};
use visub_core::includes::IncludeCache;
use visub_core::media::video_aspect::AspectCache;
use visub_core::media::video_crop::video_crop_of;
use visub_ffmpeg::probe::probe_shape;
use visub_render::fonts;
use visub_render::libass::FontSetup;
use visub_render::measure::LibassMeasurer;

/// A [`LibassMeasurer`] that measures each document on its own video's
/// shape.
#[derive(Debug)]
pub(crate) struct VideoMeasurer {
    libass: LibassMeasurer,
    aspects: AspectCache,
    includes: IncludeCache,
    /// The video and crop the aspect was last worked out for.
    shown: Option<(String, Option<String>)>,
}

impl VideoMeasurer {
    /// Finds fonts in the system's and `fonts_dir`'s (the setting); `None`
    /// when libass won't start.
    pub(crate) fn new(fonts_dir: &str) -> Option<Self> {
        let dir = fonts::resolve(fonts_dir);
        let libass = LibassMeasurer::new(FontSetup::with_dir(dir.as_deref())).ok()?;
        Some(Self {
            libass,
            aspects: AspectCache::new(),
            includes: IncludeCache::new(),
            shown: None,
        })
    }

    /// Sets the aspect for `document`'s video, unless it is the one the
    /// last width was for (widths are asked for word by word).
    fn follow(&mut self, document: &Document) {
        let video = document.remembered_videos.first();
        let key = video.map(|video| {
            let crop = document.script_info.get("Video Crop").cloned();
            (video.resolved_path.clone(), crop)
        });
        if key == self.shown {
            return;
        }
        let aspect = video.and_then(|video| {
            let crop = video_crop_of(document, &mut self.includes).ok().flatten();
            let aspect =
                self.aspects
                    .display_aspect(Path::new(&video.resolved_path), crop, probe_shape)?;
            // rounded, as Python does, so re-encodes keep the widths
            Some((aspect * 1000.0).round() / 1000.0)
        });
        self.libass.set_aspect(aspect);
        self.shown = key;
    }
}

impl TextMeasurer for VideoMeasurer {
    fn width(&mut self, document: &Document, styles: &[AssStyle], style: &str, text: &str) -> i64 {
        self.follow(document);
        self.libass.width(document, styles, style, text)
    }
}
