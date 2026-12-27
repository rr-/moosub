//! The headless editor's media: [`FfmpegVideoLoader`] backs
//! [`VideoLoader`] with visub-ffmpeg. As Python's session does on every
//! run, it gives the commands the active document's frames, a playhead
//! and its audio (opened on first use), and `:snap` its cuts; `--video`
//! makes a video without frames fatal and finds its scene cuts for the
//! checkers.
//!
//! There is no player: the playhead is where the commands last sought,
//! and playing never starts (Python's headless session has no player to
//! start either). A screenshot decodes the frame under the playhead.
//!
//! Differences from Python: the scene cuts come from decoding the video's
//! thumbnails now, not from the cached video band; and a screenshot with
//! the subtitles on it is refused, as the document's edits do not reach
//! the media.

use std::cell::{OnceCell, RefCell};
use std::path::{Path, PathBuf};

use visub_core::document::Document;
use visub_core::headless::VideoLoader;
use visub_core::include_snap::CutFinder;
use visub_core::media::backend::{FrameFormat, MediaError, MediaSource, PlayerCommand};
use visub_core::media::host::{AudioView, Hub, Screenshot, VideoView};
use visub_core::media::managers::{AudioManager, DocumentAudio, DocumentVideo, VideoManager};
use visub_core::media::playback::PlaybackTarget;
use visub_core::session::{Core, SessionEvent};
use visub_ffmpeg::{FfmpegBackend, FfmpegSource};

use crate::checks::SceneCuts;

/// Installs the ffmpeg-backed media and opens the active document's
/// video; says why, as Python does, when it has no frames.
#[derive(Debug, Default)]
pub(crate) struct FfmpegVideoLoader {
    /// Where to put the video's scene cuts (`--video`); `None` leaves
    /// them unfound.
    pub(crate) scene_cuts: Option<SceneCuts>,
}

impl VideoLoader for FfmpegVideoLoader {
    fn load(&mut self, core: &mut Core) -> Result<(), String> {
        core.editor.media.install(Box::new(hub()));
        let active = core.documents.active_index();
        core.editor
            .media
            .follow(SessionEvent::ActiveDocumentChanged(active), &core.documents);
        let cuts = core
            .editor
            .cuts
            .insert(Box::new(CutFinder::new(FfmpegBackend)));
        let media = &core.editor.media;
        let (Some(&last), Some(host)) = (media.frame_times().last(), media.host()) else {
            let why = media.host().and_then(|host| host.video_error());
            return Err(why.unwrap_or("no video").to_owned());
        };
        if let (Some(found), Some(path)) = (&self.scene_cuts, host.video_path()) {
            cuts.cuts(Path::new(path), 0, last + 1, &mut found.borrow_mut())
                .map_err(|error| format!("video band: {error}"))?;
        }
        Ok(())
    }
}

fn hub() -> Hub<HeadlessAudio, HeadlessVideo> {
    let video = VideoManager::new(|path: &Path, _: &Document| HeadlessVideo::open(path));
    let audio = AudioManager::new(|path: &Path, document: &Document| {
        HeadlessAudio::new(path, document.audio_track())
    });
    Hub::new(audio, video, |path| {
        FfmpegSource::open(path).map_or_else(|_| Vec::new(), |source| source.info().audio.clone())
    })
}

/// A video with no player: its frames, and a playhead the commands move.
pub(crate) struct HeadlessVideo {
    source: Result<FfmpegSource, String>,
    position_ms: i64,
    paused: bool,
}

impl HeadlessVideo {
    fn open(path: &Path) -> Self {
        let source = FfmpegSource::open(path).and_then(|source| {
            if source.info().video.is_some() {
                Ok(source)
            } else {
                Err(MediaError::Decode("no video stream".to_owned()))
            }
        });
        // Python's VideoSession's messages
        let source = source.map_err(|error| match error {
            MediaError::NotFound(_) => format!("Video not found: {}", path.display()),
            MediaError::Unavailable(why) => why,
            MediaError::Decode(why) => format!("Failed to load video metadata: {why}"),
        });
        Self {
            source,
            position_ms: 0,
            paused: true,
        }
    }

    /// The frame shown at the playhead: the last one starting at or
    /// before it.
    fn frame_index(&self) -> usize {
        let times = self.frame_times_ms();
        times
            .partition_point(|&start| start <= self.position_ms)
            .saturating_sub(1)
    }
}

impl DocumentVideo for HeadlessVideo {
    fn error(&self) -> Option<&str> {
        self.source.as_ref().err().map(String::as_str)
    }

    fn pause(&mut self) {
        self.paused = true;
    }

    fn stop(&mut self) {
        self.paused = true;
    }

    fn reload_subtitles(&mut self) {}

    fn set_autobreak(&mut self, _: bool) {}
}

impl PlaybackTarget for HeadlessVideo {
    fn is_ready(&self) -> bool {
        self.source.is_ok()
    }

    fn has_backend(&self) -> bool {
        self.source.is_ok()
    }

    fn paused(&self) -> bool {
        self.paused
    }

    fn apply(&mut self, command: PlayerCommand) {
        match command {
            PlayerCommand::Seek(ms) => self.position_ms = ms.max(0),
            // Nothing plays: the playhead stays put.
            PlayerCommand::Paused(_) => self.paused = true,
            _ => {}
        }
    }

    fn request_pause_at(&mut self, ms: Option<i64>) {
        self.paused = true;
        if let Some(ms) = ms {
            self.position_ms = ms.max(0);
        }
    }

    fn cancel_pause_at(&mut self) {}
}

impl VideoView for HeadlessVideo {
    fn frame_times_ms(&self) -> &[i64] {
        self.source
            .as_ref()
            .ok()
            .and_then(|source| source.info().video.as_ref())
            .map_or(&[], |video| &video.timecodes_ms)
    }

    fn position_ms(&self) -> Option<i64> {
        self.source.is_ok().then_some(self.position_ms)
    }

    fn capture(&mut self, with_subs: bool) -> Result<Screenshot, String> {
        if with_subs {
            return Err(
                "Rendered screenshot not supported headless; try without --with-subs".to_owned(),
            );
        }
        let index = self.frame_index();
        let source = self.source.as_mut().map_err(|error| error.clone())?;
        let frame = source
            .frame(index, FrameFormat { size: None })
            .map_err(|error| error.to_string())?;
        let row = frame.width as usize * 3;
        let mut rgb = Vec::with_capacity(row * frame.height as usize);
        for y in 0..frame.height {
            rgb.extend_from_slice(&frame.row(y)[..row]);
        }
        Ok(Screenshot {
            width: frame.width,
            height: frame.height,
            rgb,
        })
    }
}

/// A document's audio, opened on first use.
pub(crate) struct HeadlessAudio {
    path: PathBuf,
    track: u32,
    source: RefCell<Option<FfmpegSource>>,
    /// Why the audio would not open, once it was tried.
    error: OnceCell<String>,
}

impl HeadlessAudio {
    fn new(path: &Path, track: u32) -> Self {
        Self {
            path: path.to_path_buf(),
            track,
            source: RefCell::new(None),
            error: OnceCell::new(),
        }
    }

    fn with_source<T>(
        &self,
        each: impl FnOnce(&mut FfmpegSource, u32) -> Result<T, String>,
    ) -> Result<T, String> {
        self.ensure_loaded();
        let mut source = self.source.borrow_mut();
        match (source.as_mut(), self.error.get()) {
            (Some(source), _) => each(source, self.track),
            (None, Some(error)) => Err(error.clone()),
            (None, None) => Err("no audio".to_owned()),
        }
    }
}

impl DocumentAudio for HeadlessAudio {
    fn is_ready(&self) -> bool {
        self.source.borrow().is_some()
    }

    fn error(&self) -> Option<&str> {
        self.error.get().map(String::as_str)
    }
}

impl AudioView for HeadlessAudio {
    fn ensure_loaded(&self) {
        let mut source = self.source.borrow_mut();
        if source.is_some() || self.error.get().is_some() {
            return;
        }
        match FfmpegSource::open(&self.path) {
            Ok(opened) => *source = Some(opened),
            Err(error) => {
                let _ = self.error.set(error.to_string());
            }
        }
    }

    fn sample_rate(&self) -> u32 {
        self.with_source(|source, track| {
            source
                .audio_format(track)
                .map(|format| format.sample_rate)
                .map_err(|error| error.to_string())
        })
        .unwrap_or(0)
    }

    fn sample_window(&self, start_ms: i64, end_ms: i64, out: &mut Vec<f32>) -> Result<(), String> {
        self.with_source(|source, track| {
            source
                .decode_audio(track, start_ms..end_ms, out)
                .map_err(|error| error.to_string())
        })
    }
}
