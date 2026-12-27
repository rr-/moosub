//! The core's [`SubtitleRenderer`] over libass: the video's subtitles,
//! what mpv draws in bubblesub2.

use std::path::Path;

use visub_core::media::backend::MediaError;
use visub_core::media::subtitle_render::{Change, RenderSize, SubtitleImage, SubtitleRenderer};

use crate::libass::{FontSetup, Libass};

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
