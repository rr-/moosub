//! The core's [`SubtitleRenderer`] over libass: the video's subtitles,
//! what mpv draws in bubblesub2.

use std::path::Path;

use moosub_core::media::backend::MediaError;
use moosub_core::media::subtitle_render::{Change, RenderSize, SubtitleImage, SubtitleRenderer};

use crate::libass::{FontSetup, Libass, Margins};

/// Renders one track with libass, using the system's fonts and those of
/// a fonts directory.
#[derive(Debug)]
pub struct AssRenderer {
    libass: Libass,
}

impl AssRenderer {
    pub fn new(fonts: FontSetup, size: RenderSize) -> Result<Self, MediaError> {
        Ok(Self {
            libass: Libass::new(fonts, size)?,
        })
    }

    pub fn libass(&self) -> &Libass {
        &self.libass
    }

    /// Places the video inside the frame (see [`Margins`]).
    pub fn set_margins(&mut self, margins: Margins) {
        self.libass.set_margins(margins);
    }
}

impl SubtitleRenderer for AssRenderer {
    fn load_track(&mut self, ass_text: &str) -> Result<(), MediaError> {
        self.libass.read_track(ass_text)
    }

    fn clear_track(&mut self) {
        self.libass.free_track();
    }

    fn set_size(&mut self, size: RenderSize) {
        self.libass.set_size(size);
    }

    fn set_fonts_dir(&mut self, dir: Option<&Path>) {
        let fonts = FontSetup {
            dir: FontSetup::with_dir(dir).dir,
            ..self.libass.fonts().clone()
        };
        self.libass.set_fonts(fonts);
    }

    fn render(&mut self, time_ms: i64, each: &mut dyn FnMut(&SubtitleImage<'_>)) -> Change {
        self.libass.render(time_ms, each)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 150-wide box centred on a 100x100 video: wider than the video.
    const WIDE_BOX: &str = "[Script Info]\nScriptType: v4.00+\nPlayResX: 100\nPlayResY: 100\n\n\
        [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
        Dialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,\
        {\\an5\\bord0\\shad0\\p1}m 0 0 l 150 0 150 20 0 20{\\p0}\n";

    /// The left and right edges of what is drawn at 1 s.
    fn drawn_span(renderer: &mut AssRenderer) -> (i32, i32) {
        let mut span = (i32::MAX, i32::MIN);
        renderer.render(1000, &mut |image| {
            let right = image.x + i32::try_from(image.width).unwrap_or(i32::MAX);
            span = (span.0.min(image.x), span.1.max(right));
        });
        span
    }

    #[test]
    fn margins_place_the_video_in_the_frame() {
        let size = RenderSize {
            frame: (100, 100),
            storage: (100, 100),
        };
        let mut renderer = AssRenderer::new(FontSetup::default(), size).unwrap();
        renderer.load_track(WIDE_BOX).unwrap();
        // the frame is the video: the box is cut at its edges
        assert_eq!(drawn_span(&mut renderer), (0, 100));
        // the video pillarboxed in a 200-wide pane: the box is centred on
        // it and still cut at its edges, as mpv draws it by default
        renderer.set_size(RenderSize {
            frame: (200, 100),
            storage: (100, 100),
        });
        renderer.set_margins(Margins {
            top: 0,
            bottom: 0,
            left: 50,
            right: 50,
        });
        assert_eq!(drawn_span(&mut renderer), (50, 150));
    }
}
