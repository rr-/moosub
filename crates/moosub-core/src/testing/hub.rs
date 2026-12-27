//! A [`Hub`](crate::media::host::Hub) over the fake backend, for the tests
//! of the media host and of the commands that drive it.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::document::Document;
use crate::event_hook::Outbox;
use crate::media::backend::{
    AudioTrackInfo, FrameFormat, MediaBackend, MediaSource, PlayerCommand, PlayerEvent,
};
use crate::media::host::{AudioView, Hub, Screenshot, VideoView};
use crate::media::managers::{AudioManager, DocumentAudio, DocumentVideo, VideoManager};
use crate::media::playback::{PlaybackTarget, PlayerSession};
use crate::testing::fake_media::{FakeBackend, FakePlayer, FakeSource};

/// What the fake sessions were told and which files they opened.
#[derive(Debug, Default)]
pub struct Log {
    pub commands: Vec<PlayerCommand>,
    pub videos_opened: Vec<PathBuf>,
    pub audios_opened: Vec<PathBuf>,
    pub paused: usize,
    pub stopped: usize,
    /// What the videos were told of the `autobreak` setting.
    pub autobreak: Vec<bool>,
}

impl Log {
    pub fn seeks(&self) -> Vec<i64> {
        self.commands
            .iter()
            .filter_map(|command| match command {
                PlayerCommand::Seek(ms) => Some(*ms),
                _ => None,
            })
            .collect()
    }
}

pub type Shared = Rc<RefCell<Log>>;

#[expect(
    missing_debug_implementations,
    reason = "a test fake: its parts don't print"
)]
pub struct FakeVideo {
    session: PlayerSession<FakePlayer>,
    source: FakeSource,
    log: Shared,
    pub ready: bool,
}

impl DocumentVideo for FakeVideo {
    fn error(&self) -> Option<&str> {
        None
    }

    fn pause(&mut self) {
        self.log.borrow_mut().paused += 1;
    }

    fn stop(&mut self) {
        self.log.borrow_mut().stopped += 1;
    }

    fn reload_subtitles(&mut self) {}

    fn set_autobreak(&mut self, enabled: bool) {
        self.log.borrow_mut().autobreak.push(enabled);
    }
}

impl PlaybackTarget for FakeVideo {
    fn is_ready(&self) -> bool {
        self.ready
    }

    fn has_backend(&self) -> bool {
        self.session.has_backend()
    }

    fn paused(&self) -> bool {
        self.session.paused()
    }

    fn apply(&mut self, command: PlayerCommand) {
        self.log.borrow_mut().commands.push(command.clone());
        self.session.apply(command);
    }

    fn request_pause_at(&mut self, ms: Option<i64>) {
        self.session.request_pause_at(ms);
    }

    fn cancel_pause_at(&mut self) {
        self.session.cancel_pause_at();
    }
}

impl VideoView for FakeVideo {
    fn frame_times_ms(&self) -> &[i64] {
        self.source
            .info()
            .video
            .as_ref()
            .map_or(&[], |video| &video.timecodes_ms)
    }

    fn keyframes_ms(&self) -> &[i64] {
        self.source
            .info()
            .video
            .as_ref()
            .map_or(&[], |video| &video.keyframes_ms)
    }

    fn position_ms(&self) -> Option<i64> {
        self.session.position_ms()
    }

    fn drive(&mut self, out: &mut Outbox<PlayerEvent>) {
        self.session.sync();
        self.session.poll_events(out);
    }

    fn capture(&mut self, with_subs: bool) -> Result<Screenshot, String> {
        if with_subs {
            return Err(
                "Rendered screenshot not supported here; try without --with-subs".to_owned(),
            );
        }
        let frame = self
            .source
            .frame(0, FrameFormat { size: Some((4, 2)) })
            .map_err(|error| error.to_string())?;
        let rgb = (0..frame.height)
            .flat_map(|y| frame.row(y).to_vec())
            .collect();
        Ok(Screenshot {
            width: frame.width,
            height: frame.height,
            rgb,
        })
    }
}

#[expect(
    missing_debug_implementations,
    reason = "a test fake: its parts don't print"
)]
pub struct FakeAudio {
    source: RefCell<FakeSource>,
}

impl DocumentAudio for FakeAudio {
    fn is_ready(&self) -> bool {
        true
    }

    fn error(&self) -> Option<&str> {
        None
    }
}

impl AudioView for FakeAudio {
    fn ensure_loaded(&self) {}

    fn sample_rate(&self) -> u32 {
        8000
    }

    fn sample_window(&self, start_ms: i64, end_ms: i64, out: &mut Vec<f32>) -> Result<(), String> {
        self.source
            .borrow_mut()
            .decode_audio(1, start_ms..end_ms, out)
            .map_err(|error| error.to_string())
    }
}

/// A hub whose sessions log into `log`; the video is ready.
pub fn hub(log: &Shared) -> Hub<FakeAudio, FakeVideo> {
    hub_with_tracks(log, Vec::new())
}

/// As [`hub`], with `tracks` as every file's audio streams.
pub fn hub_with_tracks(log: &Shared, tracks: Vec<AudioTrackInfo>) -> Hub<FakeAudio, FakeVideo> {
    let for_video = Rc::clone(log);
    let video = VideoManager::new(move |path: &Path, _: &Document| {
        for_video
            .borrow_mut()
            .videos_opened
            .push(path.to_path_buf());
        let source = FakeBackend::default().open(path).expect("the fake opens");
        FakeVideo {
            session: PlayerSession::new(true, || Ok(FakePlayer::opened())),
            source,
            log: Rc::clone(&for_video),
            ready: true,
        }
    });
    let for_audio = Rc::clone(log);
    let audio = AudioManager::new(move |path: &Path, _: &Document| {
        for_audio
            .borrow_mut()
            .audios_opened
            .push(path.to_path_buf());
        FakeAudio {
            source: RefCell::new(FakeBackend::default().open(path).expect("the fake opens")),
        }
    });
    Hub::new(audio, video, move |_| tracks.clone())
}
