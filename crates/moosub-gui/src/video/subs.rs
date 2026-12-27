//! The subtitles over the video: the ASS the core's preview sync hands
//! the player (`Shown::subtitles`), drawn by libass over the whole pane
//! with the picture placed by margins, as mpv's OSD (so a line past the
//! picture's edge is not cut off), at the size it is shown and packed into the [`SharedSubs`] atlas the paint callback
//! uploads. What mpv's `sub-add` and its OSD do in bubblesub2.
//!
//! A new script (or fonts directory) is parsed off the UI thread, as
//! Python's `subs_executor` loaded it: a loader thread makes a renderer
//! with the newest script, the old one keeps drawing until it arrives,
//! and its arrival wakes a repaint. Scripts asked for in between are
//! skipped.
//!
//! libass draws again only when something it draws from changed: the
//! renderer, the picture's size or the frame's time. A steady paused
//! frame does nothing; a playing one repacks the atlas in place, which
//! allocates nothing once its buffers have grown.

use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, PoisonError};

use moosub_core::media::subtitle_render::{Change, RenderSize, SubtitleRenderer};
use moosub_core::media::video_frame::VideoFrame;
use moosub_core::worker::Worker;
use moosub_render::libass::{FontSetup, Margins};
use moosub_render::renderer::AssRenderer;

use crate::video::color::{ScriptMatrix, mangle, script_matrix};
use crate::video::geometry::{Placement, Source};
use crate::video::gpu::SharedSubs;

/// What the loader is asked to make a renderer for.
struct Job {
    seq: u64,
    text: Arc<str>,
    fonts_dir: Option<Arc<str>>,
    size: RenderSize,
}

/// A renderer the loader made, with `text` loaded.
struct Loaded {
    seq: u64,
    renderer: Option<AssRenderer>,
    script: ScriptMatrix,
}

/// The loader's side: makes renderers for the newest job until the
/// pane goes.
fn load_jobs(fonts: &FontSetup, jobs: &Receiver<Job>, done: &Sender<Loaded>, wake: &dyn Fn()) {
    // what was last warned about, so a broken script warns once
    let mut warned: Option<(Option<Arc<str>>, Arc<str>)> = None;
    while let Ok(mut job) = jobs.recv() {
        while let Ok(newer) = jobs.try_recv() {
            job = newer;
        }
        let fonts = FontSetup {
            dir: FontSetup::with_dir(job.fonts_dir.as_deref().map(Path::new)).dir,
            ..fonts.clone()
        };
        let key = (job.fonts_dir.clone(), Arc::clone(&job.text));
        let fresh = warned.as_ref() != Some(&key);
        let renderer = match AssRenderer::new(fonts, job.size) {
            Ok(mut renderer) => match renderer.load_track(&job.text) {
                Ok(()) => Some(renderer),
                Err(error) => {
                    if fresh {
                        log::warn!("subtitles over the video: {error}");
                    }
                    warned = Some(key);
                    None
                }
            },
            Err(error) => {
                if fresh {
                    log::warn!("no subtitles over the video: {error}");
                }
                warned = Some(key);
                None
            }
        };
        let loaded = Loaded {
            seq: job.seq,
            renderer,
            script: script_matrix(&job.text),
        };
        if done.send(loaded).is_err() {
            return;
        }
        wake();
    }
}

/// Starts the loader thread; `None`, warned, if it did not start.
fn spawn_loader(
    fonts: &FontSetup,
    wake: &Arc<dyn Fn() + Send + Sync>,
) -> Option<Worker<Job, Loaded>> {
    let (fonts, wake) = (fonts.clone(), Arc::clone(wake));
    Worker::spawn("video-subs", move |jobs, done| {
        load_jobs(&fonts, &jobs, &done, &*wake);
    })
    .map_err(|error| log::warn!("no subtitles over the video: {error}"))
    .ok()
}

/// What libass last drew from, and the renderer.
pub(crate) struct Subs {
    renderer: Option<AssRenderer>,
    script: ScriptMatrix,
    /// The last job asked for; only its renderer is taken.
    seq: u64,
    /// The loader thread, joined with this; `None` if it did not start.
    loader: Option<Worker<Job, Loaded>>,
    /// What a new loader starts with.
    fonts: FontSetup,
    wake: Arc<dyn Fn() + Send + Sync>,
    text: Option<Arc<str>>,
    fonts_dir: Option<Arc<str>>,
    size: Option<(RenderSize, Margins)>,
    rendered_ms: Option<i64>,
    /// The loader died on the current script: the next update reports a
    /// change, so the atlas is emptied.
    lost: bool,
    shared: SharedSubs,
}

impl std::fmt::Debug for Subs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subs")
            .field("seq", &self.seq)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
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
    /// (plus the script's fonts directory); `wake` is called from the
    /// loader thread when a new renderer is ready.
    pub(crate) fn new(
        shared: SharedSubs,
        fonts: FontSetup,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let loader = spawn_loader(&fonts, &wake);
        Self {
            renderer: None,
            script: ScriptMatrix::Missing,
            seq: 0,
            loader,
            fonts,
            wake,
            text: None,
            fonts_dir: None,
            size: None,
            rendered_ms: None,
            lost: false,
            shared,
        }
    }

    /// If the loader panicked, starts another and returns the message,
    /// once. The script it died on is not asked for again (that would
    /// panic again, at every repaint); the next script is.
    pub(crate) fn take_panic(&mut self) -> Option<String> {
        let message = self.loader.as_ref().and_then(Worker::take_panic)?;
        self.loader = spawn_loader(&self.fonts, &self.wake);
        self.renderer = None;
        self.script = ScriptMatrix::Missing;
        self.lost = true;
        Some(message)
    }

    /// Brings the atlas up to date for `frame`, whose `source` part is
    /// shown where `place` says, with the script `text` and fonts from
    /// `fonts_dir`, and returns its generation.
    pub(crate) fn update(
        &mut self,
        text: Option<&Arc<str>>,
        fonts_dir: Option<&Arc<str>>,
        frame: &VideoFrame,
        source: Source,
        place: Placement,
    ) -> u64 {
        let px = place.frame;
        let size = RenderSize {
            frame: px,
            storage: (source.width, source.height),
        };
        let margins = place.margins();
        let mut dirty = std::mem::take(&mut self.lost);
        if self.size != Some((size, margins)) {
            self.size = Some((size, margins));
            if let Some(renderer) = &mut self.renderer {
                renderer.set_size(size);
                renderer.set_margins(margins);
            }
            dirty = true;
        }
        if !same(text, self.text.as_ref()) || !same(fonts_dir, self.fonts_dir.as_ref()) {
            self.text = text.cloned();
            self.fonts_dir = fonts_dir.cloned();
            dirty |= self.ask(size);
        }
        dirty |= self.take_loaded(size, margins);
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

    /// Asks the loader for a renderer with the current script; with no
    /// script, drops the renderer at once. Whether that changed what is
    /// drawn.
    fn ask(&mut self, size: RenderSize) -> bool {
        self.seq += 1;
        let Some(text) = &self.text else {
            self.renderer = None;
            self.script = ScriptMatrix::Missing;
            return true;
        };
        let job = Job {
            seq: self.seq,
            text: Arc::clone(text),
            fonts_dir: self.fonts_dir.clone(),
            size,
        };
        // a loader that did not start already warned
        if let Some(loader) = &self.loader {
            loader.send(job);
        }
        false
    }

    /// Swaps in the renderer for the last job, if it is ready; whether
    /// it was.
    fn take_loaded(&mut self, size: RenderSize, margins: Margins) -> bool {
        let mut swapped = false;
        while let Some(loaded) = self.loader.as_ref().and_then(Worker::try_recv) {
            if loaded.seq != self.seq {
                continue;
            }
            self.renderer = loaded.renderer;
            self.script = loaded.script;
            if let Some(renderer) = &mut self.renderer {
                renderer.set_size(size);
                renderer.set_margins(margins);
            }
            swapped = true;
        }
        swapped
    }

    /// Blocks until the last job's renderer is in, for tests.
    #[cfg(test)]
    pub(crate) fn wait_loaded(&mut self) {
        while let Some(loaded) = self.loader.as_ref().and_then(Worker::recv) {
            if loaded.seq == self.seq {
                self.renderer = loaded.renderer;
                self.script = loaded.script;
                self.rendered_ms = None;
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::thread;
    use std::time::{Duration, Instant};

    use moosub_core::media::video_frame::{ColorInfo, FrameLayout, FramePool};

    use crate::video::gpu::SubFrame;

    use super::*;

    #[test]
    fn a_panicking_loader_is_reported_once_and_started_again() {
        let mut subs = Subs::new(
            Arc::new(Mutex::new(SubFrame::default())),
            FontSetup::default(),
            || {},
        );
        subs.loader = Worker::spawn("test-loader", |_, _| panic!("boom")).ok();
        let start = Instant::now();
        while !subs.loader.as_ref().unwrap().is_finished()
            && start.elapsed() < Duration::from_secs(5)
        {
            thread::yield_now();
        }
        assert_eq!(subs.take_panic().as_deref(), Some("boom"));
        assert_eq!(subs.take_panic(), None);
        assert!(!subs.loader.as_ref().unwrap().is_finished());
    }

    /// Gives `subs` the same script `times` times, after each waiting
    /// for the loader to die; how many panics it took.
    fn panics_over(subs: &mut Subs, times: usize) -> usize {
        let text: Arc<str> = Arc::from("[Script Info]\n");
        let pool = FramePool::new(1);
        let layout = FrameLayout {
            width: 16,
            height: 16,
            bits: 8,
            chroma_shift: (1, 1),
        };
        let place = Placement {
            frame: (16, 16),
            picture: [0, 0, 16, 16],
        };
        let frame = pool.frame(layout, ColorInfo::default(), 0, 0);
        let mut panics = 0;
        for _ in 0..times {
            subs.update(Some(&text), None, &frame, Source::of(16, 16, None), place);
            let start = Instant::now();
            while !subs.loader.as_ref().unwrap().is_finished()
                && start.elapsed() < Duration::from_millis(300)
            {
                thread::yield_now();
            }
            panics += usize::from(subs.take_panic().is_some());
        }
        panics
    }

    #[test]
    fn a_script_that_kills_the_loader_is_not_asked_again() {
        // the wake runs in the loader after each job: it panics on all
        let mut subs = Subs::new(
            Arc::new(Mutex::new(SubFrame::default())),
            FontSetup::default(),
            || panic!("boom"),
        );
        assert_eq!(panics_over(&mut subs, 3), 1);
        assert!(subs.renderer.is_none());
    }
}
