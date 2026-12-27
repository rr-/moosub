//! The subtitles over the video: the document's ASS (see
//! [`DocumentSubs`](crate::video::document::DocumentSubs)), drawn by libass at the picture's
//! size on screen and packed into the [`SharedSubs`] atlas the paint
//! callback uploads. What mpv's `sub-add` and its OSD do in bubblesub2.
//!
//! libass runs again only when something it draws from changed: the
//! script, the fonts directory, the picture's size or the frame's time.
//! A steady paused frame does nothing; a playing one repacks the atlas
//! in place, which allocates nothing once its buffers have grown.

use std::path::Path;
use std::sync::{Arc, PoisonError};

use visub_core::media::subtitle_render::{Change, RenderSize, SubtitleRenderer};
use visub_core::media::video_frame::VideoFrame;
use visub_render::libass::FontSetup;
use visub_render::renderer::AssRenderer;

use crate::video::color::{ScriptMatrix, mangle, script_matrix};
use crate::video::geometry::Source;
use crate::video::gpu::SharedSubs;

/// What libass last drew from, and the renderer.
#[derive(Debug)]
pub(crate) struct Subs {
    fonts: FontSetup,
    renderer: Option<AssRenderer>,
    /// The renderer could not be made; not tried again.
    failed: bool,
    text: Option<Arc<str>>,
    fonts_dir: Option<Arc<str>>,
    script: ScriptMatrix,
    size: Option<RenderSize>,
    rendered_ms: Option<i64>,
    shared: SharedSubs,
}

fn same(a: Option<&Arc<str>>, b: Option<&Arc<str>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
        (None, None) => true,
        _ => false,
    }
}

impl Subs {
    /// Packs into `shared`, with libass finding fonts as `fonts` says
    /// (plus the document's fonts directory).
    pub(crate) fn new(shared: SharedSubs, fonts: FontSetup) -> Self {
        Self {
            fonts,
            renderer: None,
            failed: false,
            text: None,
            fonts_dir: None,
            script: ScriptMatrix::Missing,
            size: None,
            rendered_ms: None,
            shared,
        }
    }

    /// Brings the atlas up to date for `frame`, whose `source` part is
    /// shown `px` pixels large, with the script `text` and fonts from
    /// `fonts_dir`, and returns its generation.
    pub(crate) fn update(
        &mut self,
        text: Option<&Arc<str>>,
        fonts_dir: Option<&Arc<str>>,
        frame: &VideoFrame,
        source: Source,
        px: (u32, u32),
    ) -> u64 {
        let size = RenderSize {
            frame: px,
            storage: (source.width, source.height),
        };
        let mut dirty = false;
        if !same(fonts_dir, self.fonts_dir.as_ref()) {
            self.fonts_dir = fonts_dir.cloned();
            if let Some(renderer) = &mut self.renderer {
                renderer.set_fonts_dir(self.fonts_dir.as_deref().map(Path::new));
            }
            dirty = true;
        }
        if self.size != Some(size) {
            self.size = Some(size);
            if let Some(renderer) = &mut self.renderer {
                renderer.set_size(size);
            }
            dirty = true;
        }
        if !same(text, self.text.as_ref()) {
            self.text = text.cloned();
            self.load(size);
            dirty = true;
        }
        let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        let shift = mangle(self.script, frame.color);
        if shared.mangle != shift {
            shared.mangle = shift;
            shared.generation += 1;
        }
        if !dirty && self.rendered_ms == Some(frame.pts_ms) {
            return shared.generation;
        }
        self.rendered_ms = Some(frame.pts_ms);
        let shared = &mut *shared;
        shared.atlas.begin(px.0);
        shared.frame_px = px;
        let change = self.renderer.as_mut().map_or(Change::None, |renderer| {
            renderer.render(frame.pts_ms, &mut |image| shared.atlas.add(image))
        });
        shared.atlas.finish();
        if dirty || change != Change::None {
            shared.generation += 1;
        }
        shared.generation
    }

    /// Hands libass the new script (or drops the old one).
    fn load(&mut self, size: RenderSize) {
        let Some(text) = self.text.as_deref() else {
            self.script = ScriptMatrix::Missing;
            if let Some(renderer) = &mut self.renderer {
                renderer.clear_track();
            }
            return;
        };
        self.script = script_matrix(text);
        if self.renderer.is_none() && !self.failed {
            let fonts = FontSetup {
                dir: FontSetup::with_dir(self.fonts_dir.as_deref().map(Path::new)).dir,
                ..self.fonts.clone()
            };
            match AssRenderer::new(fonts, size) {
                Ok(renderer) => self.renderer = Some(renderer),
                Err(error) => {
                    log::warn!("no subtitles over the video: {error}");
                    self.failed = true;
                }
            }
        }
        if let Some(renderer) = &mut self.renderer
            && let Err(error) = renderer.load_track(text)
        {
            // the player reports the same parse error; show nothing
            log::debug!("subtitles over the video: {error}");
            renderer.clear_track();
        }
    }
}
