//! What the commands reach media through: Python's `session.playback`,
//! `session.audio`, `session.video` and the session's `reload_media` and
//! `set_audio_track`.
//!
//! A command only gets the active document and the [`Editor`](crate::editor::Editor),
//! so [`Media`] lives in the editor. It holds the one concrete part,
//! [`Playback`], and the backend's managers behind [`MediaHost`], so the
//! editor is not generic over the backend's session types. [`Hub`] is the
//! host over an [`AudioManager`] and a [`VideoManager`]; a frontend (or a
//! test, with the fake backend) installs one with [`Media::install`].
//!
//! Differences from Python: the managers hear of the session's events
//! through [`Media::follow`] (the session's subscriber calls it) instead
//! of being called by `Session`; the spectrogram's manager stays with the
//! frontend that draws it. The video band's lives here, as in Python's
//! session, because its scene cuts feed the checkers: a frontend installs
//! it with [`Media::install_video_band`], [`Media::drive`] takes in its
//! cuts as the band fills, and [`Media::scene_cuts`] has them.

use std::fmt;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::changes::Topic;
use crate::document::Document;
use crate::event_hook::Outbox;
use crate::media::backend::{AudioTrackInfo, PlayerEvent, WARM_TIMES};
use crate::media::managers::{
    self, AudioManager, BinManager, DocumentAudio, DocumentVideo, VideoManager,
};
use crate::media::playback::{Playback, PlaybackTarget, Target};
use crate::media::preview::Preview;
use crate::media::video_band::{SCENE_CHANGES_REFRESH, VideoBand};
use crate::media::video_crop::Crop;
use crate::media::video_frame::VideoFrame;
use crate::session::{Documents, SessionEvent};

/// A picture of a video frame: tightly packed RGB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screenshot {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// What an [`AudioView`] captured besides the samples.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioClip {
    pub sample_rate: u32,
}

/// What a playing video shows now, for the frontend that paints it.
#[derive(Debug, Clone)]
pub struct Shown<'a> {
    /// The frame the player's clock has reached; `None` before the first.
    pub frame: Option<Arc<VideoFrame>>,
    /// The subtitles last loaded into the player, as ASS.
    pub subtitles: Option<&'a Arc<str>>,
    /// Where the subtitles' fonts are (`PlayerCommand::FontsDir`).
    pub fonts_dir: Option<&'a Arc<str>>,
    /// The crop to show the frame with (`PlayerCommand::VideoCrop`).
    pub crop: Option<Crop>,
}

/// A document's audio, as the commands use it. Sessions are shared
/// handles (decoding happens on their own state), so these take `&self`.
pub trait AudioView: DocumentAudio {
    /// Index the audio now (it opens lazily).
    fn ensure_loaded(&self);

    fn sample_rate(&self) -> u32;

    /// Appends the mono samples of `start_ms..end_ms` to `out`.
    fn sample_window(&self, start_ms: i64, end_ms: i64, out: &mut Vec<f32>) -> Result<(), String>;
}

/// A document's video, as the commands use it.
pub trait VideoView: DocumentVideo + PlaybackTarget {
    /// The frames' times, ascending (empty until the video is read).
    fn frame_times_ms(&self) -> &[i64];

    /// [`frame_times_ms`](Self::frame_times_ms) shared rather than
    /// borrowed. Copies by default; a source that already holds them in
    /// an `Arc` should hand that out.
    fn frame_times_shared(&self) -> Arc<[i64]> {
        Arc::from(self.frame_times_ms())
    }

    /// The keyframes' times, ascending (empty until the video is read).
    fn keyframes_ms(&self) -> &[i64];

    /// The stretches the player keeps decoded, in ms, ascending.
    fn warm_ranges(&self) -> Arc<[Range<i64>]> {
        Arc::from([])
    }

    /// The playhead; `None` until a player exists and has a position.
    fn position_ms(&self) -> Option<i64>;

    /// The current frame, with the subtitles on it when `with_subs`.
    fn capture(&mut self, with_subs: bool) -> Result<Screenshot, String>;

    /// The frontend's turn: make the player if playback needs one, apply
    /// a pause a range end queued, and append what the player reported
    /// since the last turn to `out`. A video with no player (the
    /// headless one) has nothing to drive.
    fn drive(&mut self, out: &mut Outbox<PlayerEvent>) {
        let _ = out;
    }

    /// What the player shows now; `None` with no player.
    fn shown(&self) -> Option<Shown<'_>> {
        None
    }

    /// Shows `preview` over the frames from now on (Python's
    /// `load_subtitles` and `video-crop`).
    fn show_preview(&mut self, preview: &Preview) {
        let _ = preview;
    }

    /// The width of a pixel over its height, from the file.
    fn sample_aspect(&self) -> Option<f64> {
        None
    }
}

/// The part of the media services that depends on the backend's types.
pub trait MediaHost {
    /// The active video as playback's target; `None` when there is none.
    fn playback_target(&mut self) -> Target<'_>;

    /// The session's `event` happened: move the managers along.
    fn follow(
        &mut self,
        playback: &mut Playback,
        event: SessionEvent,
        documents: &Documents,
    ) -> Topic;

    /// `document`'s `Video File` or `Audio File` changed (and its entries
    /// were refreshed): drop its sessions and open them afresh.
    fn reload(&mut self, playback: &mut Playback, document: &Document) -> Topic;

    /// `document`'s `Audio Track` changed.
    fn set_audio_track(&mut self, playback: &mut Playback, document: &Document) -> Topic;

    fn video_path(&self) -> Option<&str>;

    /// Why there is no active video.
    fn video_error(&self) -> Option<&str>;

    fn audio_path(&self) -> Option<&str>;

    /// The active video's frame times; empty with none.
    fn frame_times(&self) -> &[i64];

    /// [`frame_times`](Self::frame_times) shared; empty with none.
    fn frame_times_shared(&self) -> Arc<[i64]> {
        Arc::from(self.frame_times())
    }

    /// The active video's keyframe times; empty with none.
    fn keyframes(&self) -> &[i64];

    /// The stretches of the active video the player keeps decoded, in
    /// ms, ascending; empty with none.
    fn warm_ranges(&self) -> Arc<[Range<i64>]> {
        Arc::from([])
    }

    /// The active video's playhead; `None` with no player.
    fn position_ms(&self) -> Option<i64>;

    /// Appends the active document's audio of `start_ms..end_ms` to `out`
    /// (opening the audio if need be); `Err` says why not.
    fn audio_clip(
        &mut self,
        document: &Document,
        start_ms: i64,
        end_ms: i64,
        out: &mut Vec<f32>,
    ) -> Result<AudioClip, String>;

    /// A picture of the active video's current frame.
    fn screenshot(&mut self, with_subs: bool) -> Result<Screenshot, String>;

    /// The audio streams of the file at `path`; none when unreadable.
    fn audio_tracks(&mut self, path: &Path) -> Vec<AudioTrackInfo>;

    /// Whether the videos show autobreak's breaks (the `autobreak`
    /// setting).
    fn set_autobreak(&mut self, enabled: bool);

    /// Drives the active video's player ([`VideoView::drive`]) and feeds
    /// what it reported to `playback`; returns what changed.
    fn drive(&mut self, playback: &mut Playback) -> Topic;

    /// What the active video's player shows now.
    fn shown(&self) -> Option<Shown<'_>>;

    /// Shows `preview` over the active video ([`VideoView::show_preview`]).
    fn show_preview(&mut self, preview: &Preview) {
        let _ = preview;
    }

    /// The active video's [`VideoView::sample_aspect`].
    fn sample_aspect(&self) -> Option<f64> {
        None
    }
}

/// What a command reads of the media services, owned: see
/// [`Media::snapshot`].
#[derive(Debug, Clone)]
pub struct MediaSnapshot {
    /// The playhead of the active video.
    pub pts_ms: Option<i64>,
    /// When each frame shows, ascending; empty with no video.
    pub frame_times: Arc<[i64]>,
}

/// The editor's media services: playback, and the backend if any.
#[derive(Default)]
pub struct Media {
    pub playback: Playback,
    host: Option<Box<dyn MediaHost>>,
    follow_suspended: u32,
    /// The next line change must not seek (see [`Media::skip_next_follow`]).
    skip_follow: bool,
    /// The `autobreak` setting, for the next backend installed.
    autobreak: bool,
    /// Announces [`SessionEvent::MediaChanged`] to the session's
    /// subscribers (the frontend's bin managers among them).
    pub outbox: Outbox<SessionEvent>,
    /// The active document's video band, filled in the background.
    video_band: Option<BinManager<VideoBand>>,
    /// The active video's scene cuts (ms) found so far, and the scratch
    /// the next ones are worked out in.
    scene_cuts: Vec<i64>,
    next_cuts: Vec<i64>,
}

impl fmt::Debug for Media {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Media")
            .field("playback", &self.playback)
            .field("host", &self.host.is_some())
            .field("follow_suspended", &self.follow_suspended)
            .field("skip_follow", &self.skip_follow)
            .field("autobreak", &self.autobreak)
            .field("video_band", &self.video_band)
            .field("scene_cuts", &self.scene_cuts.len())
            .finish_non_exhaustive()
    }
}

impl Media {
    /// Makes `host` the backend (replacing any); the active document is
    /// handed to it by the next session event.
    pub fn install(&mut self, mut host: Box<dyn MediaHost>) {
        host.set_autobreak(self.autobreak);
        self.host = Some(host);
    }

    /// Makes `band` the video band (replacing any), whose scene cuts
    /// [`drive`](Self::drive) takes in; the active document is handed to
    /// it by the next session event.
    pub fn install_video_band(&mut self, band: BinManager<VideoBand>) {
        self.video_band = Some(band);
    }

    /// The video band, for drawing it: its stripes, and the frames in view
    /// put ahead of its sweep (`active_cache()?.request_frames`).
    pub fn video_band(&self) -> Option<&BinManager<VideoBand>> {
        self.video_band.as_ref()
    }

    /// When each shot of the active video starts (ms), for the checkers:
    /// the installed video band's cuts among the frames it has filled so
    /// far, or what [`set_scene_cuts`](Self::set_scene_cuts) put.
    pub fn scene_cuts(&self) -> &[i64] {
        &self.scene_cuts
    }

    /// Sets the scene cuts, found all at once by a frontend with no band
    /// (`moosub run --video`).
    pub fn set_scene_cuts(&mut self, cuts: &[i64]) {
        self.scene_cuts.clear();
        self.scene_cuts.extend_from_slice(cuts);
    }

    /// Whether the videos show autobreak's breaks (the `autobreak`
    /// setting), now and in any backend installed later.
    pub fn set_autobreak(&mut self, enabled: bool) {
        self.autobreak = enabled;
        if let Some(host) = self.host_mut() {
            host.set_autobreak(enabled);
        }
    }

    pub fn host(&self) -> Option<&dyn MediaHost> {
        self.host.as_deref()
    }

    pub fn host_mut(&mut self) -> Option<&mut dyn MediaHost> {
        match &mut self.host {
            Some(host) => Some(&mut **host),
            None => None,
        }
    }

    /// Playback and the active video as its target, for one call.
    pub fn playback_with_target(&mut self) -> (&mut Playback, Target<'_>) {
        let target = self
            .host
            .as_deref_mut()
            .and_then(MediaHost::playback_target);
        (&mut self.playback, target)
    }

    /// Whether line changes must not seek (see [`crate::playback_follow`]).
    pub const fn follow_suspended(&self) -> bool {
        self.follow_suspended > 0
    }

    pub const fn suspend_follow(&mut self) {
        self.follow_suspended += 1;
    }

    pub const fn resume_follow(&mut self) {
        self.follow_suspended = self.follow_suspended.saturating_sub(1);
    }

    /// The line change a command just made must not seek: Python's
    /// `with editor.without_playback_follow(): subs.set_current(...)`,
    /// whose event is delivered after the command, at the next pump.
    pub const fn skip_next_follow(&mut self) {
        self.skip_follow = true;
    }

    /// Whether a line change is to be let be, once
    /// ([`skip_next_follow`](Self::skip_next_follow)).
    pub const fn take_follow_skip(&mut self) -> bool {
        std::mem::replace(&mut self.skip_follow, false)
    }

    /// The active video's frame times; empty with no video.
    pub fn frame_times(&self) -> &[i64] {
        self.host().map_or(&[], MediaHost::frame_times)
    }

    /// What a command reads of the media services, owned so that the
    /// command can borrow the editor mutably meanwhile.
    pub fn snapshot(&self) -> MediaSnapshot {
        MediaSnapshot {
            pts_ms: self.position_ms(),
            frame_times: self
                .host()
                .map_or_else(|| Arc::from([]), MediaHost::frame_times_shared),
        }
    }

    /// The active video's keyframe times; empty with no video.
    pub fn keyframes(&self) -> &[i64] {
        self.host().map_or(&[], MediaHost::keyframes)
    }

    /// The stretches of the video the player keeps decoded, in ms.
    pub fn warm_ranges(&self) -> Arc<[Range<i64>]> {
        self.host()
            .map_or_else(|| Arc::from([]), MediaHost::warm_ranges)
    }

    /// Hints at where seeks are likely next, most likely first.
    pub fn warm(&mut self, times: [Option<i64>; WARM_TIMES]) {
        let (playback, target) = self.playback_with_target();
        playback.warm(target, times);
    }

    /// Sets the player's memory for kept decoded frames (the
    /// `frame_cache_mib` setting).
    pub fn set_frame_cache_mib(&mut self, mib: i64) {
        let (playback, target) = self.playback_with_target();
        playback.set_frame_cache_mib(target, mib);
    }

    /// Delays the audio by `ms` (the `audio_delay` setting).
    pub fn set_audio_delay_ms(&mut self, ms: i64) {
        let (playback, target) = self.playback_with_target();
        playback.set_audio_delay_ms(target, ms);
    }

    /// The playhead of the active video.
    pub fn position_ms(&self) -> Option<i64> {
        self.host().and_then(MediaHost::position_ms)
    }

    /// Jump to `ms`; `false` with no ready video. Allocates nothing.
    pub fn seek(&mut self, ms: i64, pause: bool) -> bool {
        let (playback, target) = self.playback_with_target();
        playback.seek(target, ms, pause)
    }

    /// `document`'s `Video File` or `Audio File` changed (its entries
    /// refreshed): open the media afresh.
    pub fn reload(&mut self, document: &Document) -> Topic {
        self.outbox.push(SessionEvent::MediaChanged);
        match self.host.as_deref_mut() {
            Some(host) => host.reload(&mut self.playback, document),
            None => Topic::NONE,
        }
    }

    /// `document`'s `Audio Track` changed.
    pub fn set_audio_track(&mut self, document: &Document) -> Topic {
        self.outbox.push(SessionEvent::MediaChanged);
        match self.host.as_deref_mut() {
            Some(host) => host.set_audio_track(&mut self.playback, document),
            None => Topic::NONE,
        }
    }

    /// The frontend's once-a-turn call while it shows media: drives the
    /// active video's player and takes in what it reported (Python's
    /// window-level `_sync_video`). Returns what changed, for the panes.
    /// The video band's new scene cuts, if any, are taken in too
    /// ([`Topic::MEDIA`], as when Python's band progresses).
    pub fn drive(&mut self) -> Topic {
        let topics = match self.host.as_deref_mut() {
            Some(host) => host.drive(&mut self.playback),
            None => Topic::NONE,
        };
        topics | self.poll_video_band()
    }

    /// Python's `Session.scene_changes_ms`: the band's cut frames as
    /// times, worked out again only when the band found new ones.
    fn poll_video_band(&mut self) -> Topic {
        let Some(manager) = self.video_band.as_mut() else {
            return Topic::NONE;
        };
        let mut topics = manager.poll();
        let times = self.host.as_deref().map_or(&[][..], MediaHost::frame_times);
        self.next_cuts.clear();
        if let Some(band) = manager.active_cache_mut() {
            let frames = band.scene_change_frames();
            self.next_cuts
                .extend(frames.iter().filter_map(|&frame| times.get(frame)));
        }
        if self.next_cuts != self.scene_cuts {
            std::mem::swap(&mut self.next_cuts, &mut self.scene_cuts);
            topics |= Topic::MEDIA;
        }
        topics
    }

    /// How soon to drive again while the active video band fills, for a
    /// frontend that sleeps between turns: its cuts are found again at
    /// most this often.
    pub fn next_wake(&self) -> Option<Duration> {
        let manager = self.video_band.as_ref()?;
        if manager.current_path().is_none() || manager.error().is_some() {
            return None;
        }
        let filling = manager
            .active_cache()
            .is_none_or(|band| !band.cache().complete());
        filling.then_some(SCENE_CHANGES_REFRESH)
    }

    /// Stops the video band's worker and waits for it to save.
    pub fn stop_video_band(&mut self) {
        if let Some(manager) = &mut self.video_band {
            manager.stop_all();
        }
    }

    /// What the active video's player shows now, for painting it.
    pub fn shown(&self) -> Option<Shown<'_>> {
        self.host()?.shown()
    }

    /// Passes a session event on to the backend.
    pub fn follow(&mut self, event: SessionEvent, documents: &Documents) -> Topic {
        let band = match &mut self.video_band {
            Some(manager) => managers::follow(manager, event, documents),
            None => Topic::NONE,
        };
        let host = match self.host.as_deref_mut() {
            Some(host) => host.follow(&mut self.playback, event, documents),
            None => Topic::NONE,
        };
        band | host
    }
}

type Probe = Box<dyn FnMut(&Path) -> Vec<AudioTrackInfo>>;

/// A [`MediaHost`] over an audio and a video manager.
pub struct Hub<A, V> {
    pub audio: AudioManager<A>,
    pub video: VideoManager<V>,
    probe: Probe,
    active: Option<u64>,
    /// What the active player reported this turn; kept to reuse its
    /// buffer.
    events: Outbox<PlayerEvent>,
}

impl<A, V> fmt::Debug for Hub<A, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hub")
            .field("audio", &self.audio)
            .field("video", &self.video)
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

impl<A: AudioView, V: VideoView> Hub<A, V> {
    /// `probe` lists a media file's audio streams.
    pub fn new(
        audio: AudioManager<A>,
        video: VideoManager<V>,
        probe: impl FnMut(&Path) -> Vec<AudioTrackInfo> + 'static,
    ) -> Self {
        Self {
            audio,
            video,
            probe: Box::new(probe),
            active: None,
            events: Outbox::new(),
        }
    }

    /// Python's `_sync_audio_track`.
    fn sync_audio_track(&mut self, playback: &mut Playback, document: Option<&Document>) {
        let remembered =
            document.filter(|document| document.script_info.get("Audio Track").is_some());
        let track = remembered.map(Document::audio_track);
        let target = self
            .video
            .active_session_mut()
            .map(|v| v as &mut dyn PlaybackTarget);
        playback.set_audio_track(target, track);
    }

    fn activate(&mut self, playback: &mut Playback, document: Option<&Document>) -> Topic {
        let active = self.active.zip(document);
        let mut topic = self.video.set_active_document(active);
        topic |= self.audio.set_active_document(active);
        let target = self
            .video
            .active_session_mut()
            .map(|v| v as &mut dyn PlaybackTarget);
        playback.session_changed(target);
        self.sync_audio_track(playback, document);
        topic | Topic::MEDIA
    }
}

impl<A: AudioView, V: VideoView> MediaHost for Hub<A, V> {
    fn playback_target(&mut self) -> Target<'_> {
        self.video
            .active_session_mut()
            .map(|session| session as &mut dyn PlaybackTarget)
    }

    fn follow(
        &mut self,
        playback: &mut Playback,
        event: SessionEvent,
        documents: &Documents,
    ) -> Topic {
        match event {
            SessionEvent::ActiveDocumentChanged(_) => {
                self.active = documents.active().map(|open| open.key);
                let document = documents.active().map(|open| &open.document);
                self.activate(playback, document)
            }
            SessionEvent::DocumentEvicted(key) => {
                self.video.evict_document(key);
                self.audio.evict_document(key);
                Topic::NONE
            }
            // `reload` and `set_audio_track` already moved this host
            SessionEvent::PathChanged(_) | SessionEvent::MediaChanged => Topic::NONE,
        }
    }

    fn reload(&mut self, playback: &mut Playback, document: &Document) -> Topic {
        if let Some(key) = self.active {
            self.video.evict_document(key);
            self.audio.evict_document(key);
        }
        self.activate(playback, Some(document))
    }

    fn set_audio_track(&mut self, playback: &mut Playback, document: &Document) -> Topic {
        if let Some(key) = self.active {
            self.audio.evict_document(key);
            let topic = self.audio.set_active_document(Some((key, document)));
            self.sync_audio_track(playback, Some(document));
            return topic;
        }
        Topic::NONE
    }

    fn video_path(&self) -> Option<&str> {
        self.video.current_path()
    }

    fn video_error(&self) -> Option<&str> {
        self.video.error()
    }

    fn audio_path(&self) -> Option<&str> {
        self.audio.current_path()
    }

    fn frame_times(&self) -> &[i64] {
        self.video.active_session().map_or(&[], V::frame_times_ms)
    }

    fn frame_times_shared(&self) -> Arc<[i64]> {
        self.video
            .active_session()
            .map_or_else(|| Arc::from([]), V::frame_times_shared)
    }

    fn keyframes(&self) -> &[i64] {
        self.video.active_session().map_or(&[], V::keyframes_ms)
    }

    fn warm_ranges(&self) -> Arc<[Range<i64>]> {
        self.video
            .active_session()
            .map_or_else(|| Arc::from([]), V::warm_ranges)
    }

    fn position_ms(&self) -> Option<i64> {
        self.video.active_session().and_then(V::position_ms)
    }

    fn audio_clip(
        &mut self,
        document: &Document,
        start_ms: i64,
        end_ms: i64,
        out: &mut Vec<f32>,
    ) -> Result<AudioClip, String> {
        let (session, _) = self.audio.ensure_active_audio(document);
        let Some(session) = session else {
            return Err(self.audio.error().unwrap_or("No active audio").to_owned());
        };
        session.ensure_loaded();
        if !session.is_ready() {
            return Err(session.error().unwrap_or("No active audio").to_owned());
        }
        session.sample_window(start_ms, end_ms, out)?;
        Ok(AudioClip {
            sample_rate: session.sample_rate(),
        })
    }

    fn screenshot(&mut self, with_subs: bool) -> Result<Screenshot, String> {
        match self.video.active_session_mut() {
            Some(session) if session.is_ready() => session.capture(with_subs),
            _ => Err(self.video.error().unwrap_or("No active video").to_owned()),
        }
    }

    fn audio_tracks(&mut self, path: &Path) -> Vec<AudioTrackInfo> {
        (self.probe)(path)
    }

    fn set_autobreak(&mut self, enabled: bool) {
        self.video.set_autobreak(enabled);
    }

    fn drive(&mut self, playback: &mut Playback) -> Topic {
        let Some(video) = self.video.active_session_mut() else {
            return Topic::NONE;
        };
        video.drive(&mut self.events);
        let mut topics = Topic::NONE;
        for event in self.events.as_slice() {
            topics |= playback.handle_event(video, event);
        }
        self.events.clear();
        topics
    }

    fn shown(&self) -> Option<Shown<'_>> {
        self.video.active_session()?.shown()
    }

    fn show_preview(&mut self, preview: &Preview) {
        if let Some(video) = self.video.active_session_mut() {
            video.show_preview(preview);
        }
    }

    fn sample_aspect(&self) -> Option<f64> {
        self.video.active_session()?.sample_aspect()
    }
}

/// A [`Hub`] over the fake backend, for the tests of this module and of
/// the commands that drive it.
#[cfg(test)]
pub(crate) mod fakes {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    use super::{AudioView, Hub, Screenshot, VideoView};
    use crate::document::Document;
    use crate::event_hook::Outbox;
    use crate::media::backend::{
        AudioTrackInfo, FrameFormat, MediaBackend, MediaSource, PlayerCommand, PlayerEvent,
    };
    use crate::media::managers::{AudioManager, DocumentAudio, DocumentVideo, VideoManager};
    use crate::media::playback::{PlaybackTarget, PlayerSession};
    use crate::test_support::fake_media::{FakeBackend, FakePlayer, FakeSource};

    /// What the fake sessions were told and which files they opened.
    #[derive(Debug, Default)]
    pub(crate) struct Log {
        pub(crate) commands: Vec<PlayerCommand>,
        pub(crate) videos_opened: Vec<PathBuf>,
        pub(crate) audios_opened: Vec<PathBuf>,
        pub(crate) paused: usize,
        pub(crate) stopped: usize,
        /// What the videos were told of the `autobreak` setting.
        pub(crate) autobreak: Vec<bool>,
    }

    impl Log {
        pub(crate) fn seeks(&self) -> Vec<i64> {
            self.commands
                .iter()
                .filter_map(|command| match command {
                    PlayerCommand::Seek(ms) => Some(*ms),
                    _ => None,
                })
                .collect()
        }
    }

    pub(crate) type Shared = Rc<RefCell<Log>>;

    pub(crate) struct FakeVideo {
        session: PlayerSession<FakePlayer>,
        source: FakeSource,
        log: Shared,
        pub(crate) ready: bool,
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

    pub(crate) struct FakeAudio {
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

        fn sample_window(
            &self,
            start_ms: i64,
            end_ms: i64,
            out: &mut Vec<f32>,
        ) -> Result<(), String> {
            self.source
                .borrow_mut()
                .decode_audio(1, start_ms..end_ms, out)
                .map_err(|error| error.to_string())
        }
    }

    /// A hub whose sessions log into `log`; the video is ready.
    pub(crate) fn hub(log: &Shared) -> Hub<FakeAudio, FakeVideo> {
        hub_with_tracks(log, Vec::new())
    }

    /// As [`hub`], with `tracks` as every file's audio streams.
    pub(crate) fn hub_with_tracks(
        log: &Shared,
        tracks: Vec<AudioTrackInfo>,
    ) -> Hub<FakeAudio, FakeVideo> {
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
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::rc::Rc;
    use std::time::Instant;

    use super::fakes::{Log, hub};
    use super::*;
    use crate::media::backend::PlayerCommand;
    use crate::media::bin_cache::{BinCache, ComputeBin};
    use crate::media::managers::video_entry;
    use crate::media::video_band::{THUMBS, store};
    use crate::test_support::TempDir;

    /// Thumbnails dark up to frame 10 and bright from it: one cut.
    struct OneCut;

    impl ComputeBin for OneCut {
        fn compute(&mut self, bin: usize, parts: &mut [Vec<u8>]) {
            parts[THUMBS].fill(if bin < 10 { 0 } else { 200 });
        }
    }

    /// A document in `dir` naming `clip.mkv` as its video and audio.
    fn document(dir: &TempDir, video: &str) -> Document {
        fs::write(dir.path().join(video), b"").unwrap();
        let mut document = Document::new();
        document.source_path = Some(dir.path().join("episode.bsub"));
        document.script_info.insert("Video File", video.to_owned());
        document.refresh_video_entries();
        document
    }

    fn open(media: &mut Media, document: Document) -> Documents {
        let mut documents = Documents::default();
        let index = documents.add(document, 10);
        documents.set_active(Some(index)).unwrap();
        media.follow(SessionEvent::ActiveDocumentChanged(Some(index)), &documents);
        documents
    }

    fn media(log: &Rc<RefCell<Log>>) -> Media {
        let mut media = Media::default();
        media.install(Box::new(hub(log)));
        media
    }

    #[test]
    fn the_video_bands_cuts_arrive_as_it_fills() {
        let dir = TempDir::new();
        let log = Rc::default();
        let mut media = media(&log);
        media.install_video_band(BinManager::new(video_entry, |_: &Path, _: &Document| {
            let cache = BinCache::spawn(None, || Ok((store(48), OneCut)));
            cache.map(VideoBand::new).map_err(|error| error.to_string())
        }));
        let mut documents = open(&mut media, document(&dir, "clip.mkv"));
        let start = Instant::now();
        while media.scene_cuts().is_empty() {
            media.drive();
            assert!(start.elapsed() < Duration::from_secs(10), "{media:?}");
            std::thread::yield_now();
        }
        assert_eq!(media.scene_cuts(), [media.frame_times()[10]]);
        assert!(media.video_band().unwrap().is_ready());
        while media.next_wake().is_some() {
            assert!(start.elapsed() < Duration::from_secs(10), "{media:?}");
            std::thread::yield_now();
        }
        documents.set_active(None).unwrap();
        media.follow(SessionEvent::ActiveDocumentChanged(None), &documents);
        assert!(media.drive().contains(Topic::MEDIA), "no video, no cuts");
        assert!(media.scene_cuts().is_empty());
        media.stop_video_band();
    }

    #[test]
    fn the_active_document_opens_its_video_and_playback_drives_it() {
        let dir = TempDir::new();
        let log = Rc::default();
        let mut media = media(&log);
        assert!(!media.seek(500, false), "no document, no video");
        open(&mut media, document(&dir, "clip.mkv"));
        assert_eq!(log.borrow().videos_opened.len(), 1);
        assert_eq!(media.frame_times().len(), 48);
        assert_eq!(media.keyframes().len(), 4, "every 12th of 48 frames");
        assert!(
            media
                .host()
                .unwrap()
                .video_path()
                .unwrap()
                .ends_with("clip.mkv")
        );
        assert!(media.seek(500, false));
        assert_eq!(log.borrow().seeks(), [500]);
    }

    #[test]
    fn driving_makes_the_player_and_takes_in_what_it_reports() {
        let dir = TempDir::new();
        let log = Rc::default();
        let mut media = media(&log);
        assert_eq!(media.drive(), Topic::NONE, "no document, no video");
        open(&mut media, document(&dir, "clip.mkv"));
        log.borrow_mut().commands.clear();
        let topics = media.drive();
        assert!(topics.contains(Topic::PLAYBACK | Topic::MEDIA));
        assert!(
            log.borrow().commands.contains(&PlayerCommand::Paused(true)),
            "the new player is told the playback state"
        );
        assert_eq!(media.drive(), Topic::NONE, "nothing more reported");
        assert!(media.shown().is_none(), "the fake shows nothing");
    }

    #[test]
    fn a_reload_opens_the_new_file_and_an_evicted_document_stops_its_video() {
        let dir = TempDir::new();
        let log = Rc::default();
        let mut media = media(&log);
        let mut documents = open(&mut media, document(&dir, "a.mkv"));
        fs::write(dir.path().join("b.mkv"), b"").unwrap();
        let active = documents.active_mut().unwrap();
        let key = active.key;
        active
            .document
            .script_info
            .insert("Video File", "b.mkv".to_owned());
        active.document.refresh_video_entries();
        media.reload(&documents.active().unwrap().document);
        assert!(log.borrow().videos_opened[1].ends_with("b.mkv"));
        assert!(
            media
                .host()
                .unwrap()
                .video_path()
                .unwrap()
                .ends_with("b.mkv")
        );
        media.follow(SessionEvent::DocumentEvicted(key), &documents);
        assert_eq!(
            log.borrow().stopped,
            2,
            "the replaced video, then the evicted one"
        );
    }

    #[test]
    fn the_documents_audio_track_goes_to_playback() {
        let dir = TempDir::new();
        let log = Rc::default();
        let mut media = media(&log);
        let mut documents = open(&mut media, document(&dir, "a.mkv"));
        assert_eq!(media.playback.audio_track(), None, "none remembered");
        let document = &mut documents.active_mut().unwrap().document;
        document.script_info.insert("Audio Track", "2".to_owned());
        media.set_audio_track(&documents.active().unwrap().document);
        assert_eq!(media.playback.audio_track(), Some(2));
    }
}
