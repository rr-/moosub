//! The video pane: the active video's frame with the document's
//! subtitles over it. Port of `bubblesub2_qt/video.py`, where mpv drew
//! into a `QOpenGLWidget`; here the frame the player shows
//! (`media.shown()`) goes up as YUV textures turned into RGB by a wgpu
//! shader ([`gpu`]), and libass draws the active document's subtitles
//! ([`document`]) over it ([`subs`]), as `spikes/video` proved.
//!
//! What mpv did on its own is done here: the picture keeps its display
//! aspect (its sample aspect ratio included) and is letterboxed in
//! `video_bg`, shows only the document's `Video Crop`, and the
//! subtitles' colours follow the script's `YCbCr Matrix` ([`color`]).
//! With no video, or before its first frame, the pane is `video_bg`.
//!
//! Python's `QtLibmpvSession` (seeks, pauses, range ends, subtitle
//! loading on executors) is the core's player and `media` now; the pane
//! only reads what it shows. Like `video.py`, it takes no clicks or
//! wheel: playback is driven by keys and commands.

mod color;
mod document;
mod geometry;
mod gpu;
mod subs;

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use eframe::egui::Ui;
use eframe::egui_wgpu::Callback;
use visub_core::changes::Topic;
use visub_core::media::video_aspect::Shape;
use visub_render::libass::FontSetup;

use crate::pane::{Pane, PaneCx, PaneSetup, Repaint};
use crate::video::document::DocumentSubs;
use crate::video::geometry::{Source, fit, framebuffer_size};
use crate::video::gpu::{SubFrame, VideoCallback};
use crate::video::subs::Subs;

type Probed = (String, Option<Shape>);

/// The video's sample aspect ratio, read by `ffprobe` off the UI thread
/// once per file (mpv reads it from the stream itself).
#[derive(Debug)]
struct SampleAspect {
    /// The file it is (or is being) read for.
    path: Option<String>,
    /// Its pixels' width over height; 1 until read.
    ratio: f32,
    sender: Sender<Probed>,
    receiver: Receiver<Probed>,
}

impl SampleAspect {
    fn new() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            path: None,
            ratio: 1.0,
            sender,
            receiver,
        }
    }

    /// Starts reading `path`'s ratio if it is not the file last asked
    /// for, waking `repaint` when it is known.
    fn follow(&mut self, path: Option<&str>, repaint: &Repaint) {
        if self.path.as_deref() == path {
            return;
        }
        self.path = path.map(str::to_owned);
        self.ratio = 1.0;
        let Some(path) = path else {
            return;
        };
        let path = path.to_owned();
        let sender = self.sender.clone();
        let wake = repaint.waker();
        let spawned = thread::Builder::new()
            .name("video-aspect".to_owned())
            .spawn(move || {
                let shape = visub_ffmpeg::probe::probe_shape(path.as_ref());
                if sender.send((path, shape)).is_ok() {
                    wake();
                }
            });
        if let Err(error) = spawned {
            log::warn!("cannot read the video's aspect: {error}");
        }
    }

    /// Takes in what the worker read for the current file.
    fn take_results(&mut self) {
        while let Ok((path, shape)) = self.receiver.try_recv() {
            if self.path.as_deref() != Some(path.as_str()) {
                continue;
            }
            if let Some(shape) = shape.filter(|shape| shape.width > 0 && shape.aspect > 0.0) {
                #[expect(clippy::cast_possible_truncation, reason = "a ratio near 1")]
                let ratio =
                    (shape.aspect * f64::from(shape.height) / f64::from(shape.width)) as f32;
                self.ratio = ratio;
            }
        }
    }
}

/// The video pane. It reads what the player shows from
/// `core.editor.media.shown()`; the app drives the player (PANES.md).
pub(crate) struct Video {
    /// Whether the wgpu pipeline is installed.
    gpu: bool,
    subs: Subs,
    document: DocumentSubs,
    aspect: SampleAspect,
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
            subs: Subs::new(shared, FontSetup::default()),
            document: DocumentSubs::default(),
            aspect: SampleAspect::new(),
        }
    }
}

impl Pane for Video {
    fn topics(&self) -> Topic {
        Topic::MEDIA | Topic::DOCUMENT | Topic::SETTINGS
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut PaneCx<'_>) {
        let area = ui.max_rect();
        ui.painter().rect_filled(area, 0.0, cx.colors.video_bg);
        let core = &cx.session.core;
        self.document.follow(core);
        let media = &core.editor.media;
        self.aspect
            .follow(media.host().and_then(|host| host.video_path()), cx.repaint);
        self.aspect.take_results();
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
        let source = Source::of(width, height, shown.crop.or(self.document.crop));
        let ppp = ui.ctx().pixels_per_point();
        let rect = fit(area, source.display_aspect(self.aspect.ratio), ppp);
        let px = framebuffer_size(rect.width(), rect.height(), ppp);
        if px.0 == 0 || px.1 == 0 {
            return;
        }
        let subs = self.subs.update(
            self.document.text.as_ref(),
            self.document.fonts_dir.as_ref(),
            &frame,
            source,
            px,
        );
        let crop = source.uv(width, height);
        ui.painter().add(Callback::new_paint_callback(
            rect,
            VideoCallback { frame, crop, subs },
        ));
    }
}

/// The subtitles' per-frame path, for the allocation budget in
/// `memory_gui_shell.rs`.
#[cfg(test)]
pub(crate) mod hot_path {
    use std::sync::{Arc, Mutex};

    use visub_core::media::video_frame::{ColorInfo, FrameLayout, FramePool, VideoFrame};
    use visub_render::libass::FontSetup;

    use crate::video::geometry::Source;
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
                subs: Subs::new(Arc::clone(&shared), FontSetup::default()),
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
                (640, 360),
            )
        }
    }
}
