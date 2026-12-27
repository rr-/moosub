//! The video pane: the active video's frame with the document's
//! subtitles over it. Port of `bubblesub2_qt/video.py`, where mpv drew
//! into a `QOpenGLWidget`; here the frame the player shows
//! (`media.shown()`) goes up as YUV textures turned into RGB by a wgpu
//! shader ([`gpu`]), and libass draws the subtitles the player was given
//! over it ([`subs`]), as `spikes/video` proved.
//!
//! The subtitles are the core's preview (`media::preview`): the active
//! document's events with its scripts run, built once per edit and
//! handed to the player with the document's `Video Crop` and fonts
//! directory. The pane draws only what `Shown` carries.
//!
//! What mpv did on its own is done here: the picture keeps its display
//! aspect (its sample aspect ratio, from the core's media info,
//! included) and is letterboxed in `video_bg`, shows only the crop, and
//! the subtitles' colours follow the script's `YCbCr Matrix`
//! ([`color`]). With no video, or before its first frame, the pane is
//! `video_bg`.
//!
//! Python's `QtLibmpvSession` (seeks, pauses, range ends, subtitle
//! loading on executors) is the core's player and `media` now; the pane
//! only reads what it shows. Like `video.py`, it takes no clicks or
//! wheel: playback is driven by keys and commands.

mod color;
mod geometry;
mod gpu;
#[cfg(test)]
mod preview_e2e;
mod subs;

use std::sync::{Arc, Mutex};

use eframe::egui::Ui;
use eframe::egui_wgpu::Callback;
use moosub_core::changes::Topic;
use moosub_core::media::host::MediaHost;
use moosub_render::libass::FontSetup;

use crate::pane::{Pane, PaneCx, PaneSetup};
use crate::video::geometry::{Placement, Source, fit};
use crate::video::gpu::{SubFrame, VideoCallback};
use crate::video::subs::Subs;

/// The video pane. It reads what the player shows from
/// `core.editor.services.media.shown()`; the app drives the player (PANES.md).
pub(crate) struct Video {
    /// Whether the wgpu pipeline is installed.
    gpu: bool,
    subs: Subs,
    /// The shown picture's width over height as displayed, for
    /// `:fit_video`; `None` before a frame is shown.
    pub(crate) aspect: Option<f32>,
}

impl std::fmt::Debug for Video {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Video")
            .field("gpu", &self.gpu)
            .finish_non_exhaustive()
    }
}

impl Video {
    pub(crate) fn new(setup: &mut PaneSetup<'_>) -> Self {
        let shared = Arc::new(Mutex::new(SubFrame::default()));
        let gpu = setup.render_state.as_ref().is_some_and(|render_state| {
            gpu::install(render_state, Arc::clone(&shared));
            true
        });
        Self {
            gpu,
            aspect: None,
            subs: Subs::new(shared, FontSetup::default(), setup.repaint.waker()),
        }
    }
}

impl Pane for Video {
    fn topics(&self) -> Topic {
        Topic::MEDIA
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        let area = ui.max_rect();
        ui.painter().rect_filled(area, 0.0, cx.colors.video_bg);
        if let Some(message) = self.subs.take_panic() {
            cx.session
                .core
                .editor
                .flash(format!("The subtitles' loader stopped: {message}"));
        }
        let media = &cx.session.core.editor.services.media;
        let Some(shown) = media.shown() else {
            return;
        };
        let Some(frame) = shown.frame.clone() else {
            return;
        };
        if !self.gpu {
            return;
        }
        let (width, height) = (frame.layout.width, frame.layout.height);
        let source = Source::of(width, height, shown.crop);
        #[expect(clippy::cast_possible_truncation, reason = "a ratio near 1")]
        let sample_aspect = media
            .host()
            .and_then(MediaHost::sample_aspect)
            .filter(|ratio| *ratio > 0.0)
            .map_or(1.0, |ratio| ratio as f32);
        let ppp = ui.ctx().pixels_per_point();
        let aspect = source.display_aspect(sample_aspect);
        self.aspect = Some(aspect);
        let rect = fit(area, aspect, ppp);
        let Some(place) = Placement::of(area, rect, ppp) else {
            return;
        };
        let subs = self
            .subs
            .update(shown.subtitles, shown.fonts_dir, &frame, source, place);
        let crop = source.uv(width, height);
        // over the whole pane: the picture in its part, the subtitles
        // over all of it
        ui.painter().add(Callback::new_paint_callback(
            area,
            VideoCallback {
                frame,
                crop,
                picture: place.picture,
                subs,
            },
        ));
    }
}

#[cfg(test)]
pub(crate) mod hot_path {
    use std::sync::{Arc, Mutex};

    use moosub_core::media::video_frame::{ColorInfo, FrameLayout, FramePool, VideoFrame};
    use moosub_render::libass::FontSetup;

    use crate::video::geometry::{Placement, Source};
    use crate::video::gpu::SubFrame;
    use crate::video::subs::Subs;

    /// A moving box drawn over two frames 40 ms apart: a drawing, so
    /// whichever system font libass falls back to draws the same.
    const SCRIPT: &str = "[Script Info]\nScriptType: v4.00+\nPlayResX: 640\nPlayResY: 360\n\n\
        [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
        Dialogue: 0,0:00:00.00,0:00:10.00,Default,,0,0,0,,\
        {\\move(0,0,600,300)\\p1}m 0 0 l 100 0 100 100 0 100{\\p0}\n";

    pub(crate) struct Bench {
        shared: Arc<Mutex<SubFrame>>,
        subs: Subs,
        frames: [Arc<VideoFrame>; 2],
        text: Arc<str>,
    }

    impl Bench {
        pub(crate) fn new() -> Self {
            let pool = FramePool::new(2);
            let layout = FrameLayout {
                width: 640,
                height: 360,
                bits: 8,
                chroma_shift: (1, 1),
            };
            let frame = |pts| Arc::new(pool.frame(layout, ColorInfo::default(), pts, 0));
            let shared = Arc::new(Mutex::new(SubFrame::default()));
            Self {
                subs: Subs::new(Arc::clone(&shared), FontSetup::default(), || {}),
                shared,
                frames: [frame(1000), frame(1040)],
                text: Arc::from(SCRIPT),
            }
        }

        /// How many images the last paint packed.
        pub(crate) fn images(&self) -> usize {
            self.shared
                .lock()
                .map_or(0, |shared| shared.atlas.quads().len())
        }

        /// Brings the subtitles up to date for frame `index` (0 or 1),
        /// as a paint does; returns their generation.
        pub(crate) fn paint(&mut self, index: usize) -> u64 {
            let source = Source::of(640, 360, None);
            self.subs.update(
                Some(&self.text),
                None,
                &self.frames[index],
                source,
                Placement {
                    frame: (640, 360),
                    picture: [0, 0, 640, 360],
                },
            )
        }

        /// Waits for the script the first paint asked for to load.
        pub(crate) fn settle(&mut self) {
            self.subs.wait_loaded();
        }
    }
}
