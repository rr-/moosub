//! The interface the core talks to a media backend through: the contract of
//! the media metadata loaders and the playback session protocol, as traits.
//!
//! Two halves, split by who drives them:
//!
//! - **Decoding** ([`MediaBackend`] opens a file into a [`MediaSource`]):
//!   pulled by whoever needs samples or pictures, typically a bin cache's
//!   worker thread. A source is used by one thread at a time (`&mut
//!   self`), so a backend needs no locking inside it; it is `Send` only
//!   where a caller moves it to a worker (`bin_cache` asks for that bound,
//!   the trait does not).
//! - **Playback** ([`Player`]): a player runs on its own thread (mpv
//!   does). The core never blocks on it: [`Player::apply`] queues a
//!   command and returns, and [`Player::poll_events`] moves what the
//!   player reported since the last poll into the owner's
//!   [`Outbox`], which the owner dispatches as with any model
//!   (see `event_hook`). Neither method takes or needs `Send`.
//!
//! Zero-copy hand-off: [`MediaSource::decode_audio`] appends to a buffer
//! the caller keeps and reuses, and [`MediaSource::frame`] lends the
//! backend's own picture buffer ([`Frame`] borrows the source until the
//! next call), so a steady stream of windows or frames allocates nothing
//! on either side. Frame times are shared (`Arc<[i64]>`), not copied per
//! session.
//!
//! [`Frame`] is for analysis only (band stripes, scene-cut thumbnails, a
//! raw screenshot), where the consumer downsamples or copies it at once
//! on the same thread. Playback pictures cross threads and outlive the
//! call (decode queue, back-step cache, the paint callback), so a
//! backend's player hands out owned, pooled
//! [`VideoFrame`](crate::media::video_frame::VideoFrame)s instead; the
//! [`Player`] trait itself stays free of painting.

use std::fmt;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use crate::event_hook::Outbox;
use crate::media::video_crop::Crop;

/// Why a backend could not do something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaError {
    /// The file is not there.
    NotFound(String),
    /// No backend is built in or installed (Python's
    /// `VideoBackendUnavailable`).
    Unavailable(String),
    /// The file is there but could not be read or decoded.
    Decode(String),
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(path) => write!(f, "Media not found: {path}"),
            Self::Unavailable(why) | Self::Decode(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for MediaError {}

/// One audio stream's format (Python's `AudioMetadata`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channel_count: u32,
    pub sample_count: u64,
    pub min_time_ms: i64,
    pub max_time_ms: i64,
}

/// One audio stream of a file; `number` counts audio streams from 1.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AudioTrackInfo {
    pub number: u32,
    pub codec: String,
    pub language: String,
    pub title: String,
}

impl AudioTrackInfo {
    /// `"2: jpn, aac, Commentary"`; `"2: audio"` with no details.
    pub fn describe(&self) -> String {
        let details: Vec<&str> = [&self.language, &self.codec, &self.title]
            .into_iter()
            .map(String::as_str)
            .filter(|part| !part.is_empty())
            .collect();
        let details = if details.is_empty() {
            "audio".to_owned()
        } else {
            details.join(", ")
        };
        format!("{}: {details}", self.number)
    }
}

/// A video stream's shape and frame times (Python's `VideoMetadata`).
#[derive(Debug, Clone, PartialEq)]
pub struct VideoInfo {
    /// Each frame's presentation time, ascending.
    pub timecodes_ms: Arc<[i64]>,
    pub keyframes_ms: Arc<[i64]>,
    pub width: u32,
    pub height: u32,
    /// The sample (pixel) aspect ratio.
    pub sample_aspect: f64,
}

impl Default for VideoInfo {
    /// Python's `NullVideoMetadataLoader`: no frames and square pixels
    /// ([`VideoInfo::aspect_ratio`] is 16:9 for the empty picture).
    fn default() -> Self {
        Self {
            timecodes_ms: Arc::from([]),
            keyframes_ms: Arc::from([]),
            width: 0,
            height: 0,
            sample_aspect: 1.0,
        }
    }
}

impl VideoInfo {
    /// Width over height as displayed; 16:9 for an empty picture.
    pub fn aspect_ratio(&self) -> f64 {
        if self.width == 0 || self.height == 0 {
            return 16.0 / 9.0;
        }
        f64::from(self.width) * self.sample_aspect / f64::from(self.height)
    }
}

/// What a file holds.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StreamInfo {
    pub video: Option<VideoInfo>,
    pub audio: Vec<AudioTrackInfo>,
    pub duration_ms: i64,
}

/// The pixel layout [`MediaSource::frame`] delivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameFormat {
    /// Packed RGB24 at this size; `None` keeps the coded size.
    pub size: Option<(u32, u32)>,
}

/// A decoded RGB24 picture, borrowed from the source that made it: for
/// analysis on the decoding thread, not for playback (see the module
/// docs).
#[derive(Debug, Clone, Copy)]
pub struct Frame<'a> {
    pub width: u32,
    pub height: u32,
    /// Bytes from one row to the next (at least `width * 3`).
    pub stride: usize,
    pub data: &'a [u8],
}

impl Frame<'_> {
    /// Row `y`'s pixels, without the stride's padding.
    pub fn row(&self, y: u32) -> &[u8] {
        let start = y as usize * self.stride;
        &self.data[start..start + self.width as usize * 3]
    }

    /// The RGB of pixel (`x`, `y`).
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        let at = y as usize * self.stride + x as usize * 3;
        [self.data[at], self.data[at + 1], self.data[at + 2]]
    }
}

/// An opened media file, decoded on demand by one thread at a time.
pub trait MediaSource {
    fn info(&self) -> &StreamInfo;

    /// The format of audio track `track` (from 1).
    fn audio_format(&self, track: u32) -> Result<AudioFormat, MediaError>;

    /// Track `track`'s samples for `range_ms`, downmixed to mono `f32`,
    /// appended to `out` (what it holds is kept, so a caller can pad
    /// around the samples in one buffer). A range past the end yields
    /// fewer samples, or none.
    fn decode_audio(
        &mut self,
        track: u32,
        range_ms: Range<i64>,
        out: &mut Vec<f32>,
    ) -> Result<(), MediaError>;

    /// Video frame `index`, valid until the next call on this source.
    fn frame(&mut self, index: usize, format: FrameFormat) -> Result<Frame<'_>, MediaError>;
}

/// Opens media files.
pub trait MediaBackend {
    type Source: MediaSource;

    fn open(&self, path: &Path) -> Result<Self::Source, MediaError>;
}

/// How many times a [`PlayerCommand::Warm`] hint names.
pub const WARM_TIMES: usize = 6;

/// A playback setting or action the core sends a player (mpv's
/// properties in Python: `paused`, `speed`, `pts`, `range_end`, ...).
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerCommand {
    Paused(bool),
    Speed(f64),
    /// 0 to 100.
    Volume(u8),
    Muted(bool),
    /// The audio stream playing (from 1); `None` lets the player choose.
    AudioTrack(Option<u32>),
    /// Positive plays the audio later.
    AudioDelayMs(i64),
    /// The output device to play through, by name; `None` is the
    /// system's default (as is a name no device has).
    AudioDevice(Option<Arc<str>>),
    /// Where the subtitles' fonts are; `None` is the player's default.
    FontsDir(Option<Arc<str>>),
    /// Jump to this time.
    Seek(i64),
    /// Pause on reaching this time, if the player can do it itself.
    RangeEnd(Option<i64>),
    VideoCrop(Option<Crop>),
    /// Times the user is likely to seek to next (the selected
    /// subtitle's boundaries and its neighbours'), most likely first: the
    /// player may decode the frames there ahead, when it has nothing
    /// else to do.
    Warm([Option<i64>; WARM_TIMES]),
    /// The most memory, in MiB, the player may spend on decoded frames
    /// kept for seeks.
    FrameCache(usize),
}

/// What a player reports back (mpv's observed properties in Python).
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerEvent {
    /// The player finished opening on its thread and needs the settings
    /// sent again.
    BackendCreated,
    /// The video's file finished opening on a worker, or failed to: its
    /// frames, times and error are what to show now.
    Opened,
    /// The player could not open, or could not do what it was asked
    /// (subtitles that failed to parse, a device that went away).
    Error(MediaError),
    /// Playback reached the end of the file.
    EndOfFile,
    Paused(bool),
    Speed(f64),
    Volume(u8),
    Muted(bool),
    /// The playhead, in ms.
    Position(i64),
    /// The stretches of the video kept decoded changed.
    WarmChanged,
}

/// A running player. Commands and events cross to its thread through
/// queues; nothing here waits on it.
pub trait Player {
    /// Queue `command` for the player.
    fn apply(&mut self, command: PlayerCommand);

    /// Replace the subtitles shown with `ass_text`, shared rather than
    /// copied to the player's thread. A parse error comes back as a
    /// [`PlayerEvent::Error`].
    fn load_subtitles(&mut self, ass_text: Arc<str>);

    /// Move what the player reported since the last poll into `out`.
    fn poll_events(&mut self, out: &mut Outbox<PlayerEvent>);

    /// The playhead as of the last poll.
    fn position_ms(&self) -> Option<i64>;

    fn paused(&self) -> bool;

    fn stop(&mut self);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::fake_media::{FakeBackend, FakePlayer, frame_pixel, sample_at};

    #[test]
    fn a_source_fills_the_callers_buffer_and_keeps_its_capacity() {
        let backend = FakeBackend::default();
        let mut source = backend.open(Path::new("a.mkv")).unwrap();
        let mut out = Vec::with_capacity(16_000);
        source.decode_audio(1, 1000..2000, &mut out).unwrap();
        assert_eq!(out.len(), 8000);
        assert!((out[0] - sample_at(8000)).abs() < f32::EPSILON);
        let capacity = out.capacity();
        source.decode_audio(1, 11_500..13_000, &mut out).unwrap();
        assert_eq!(out.len(), 8000 + 4000, "appends, and stops at the end");
        assert!((out[8000] - sample_at(92_000)).abs() < f32::EPSILON);
        assert_eq!(out.capacity(), capacity);
        assert!(source.decode_audio(2, 0..10, &mut out).is_err());
    }

    #[test]
    fn a_frame_borrows_the_sources_picture() {
        let mut source = FakeBackend::default().open(Path::new("a.mkv")).unwrap();
        let frame = source
            .frame(
                3,
                FrameFormat {
                    size: Some((16, 9)),
                },
            )
            .unwrap();
        assert_eq!((frame.width, frame.height), (16, 9));
        assert_eq!(frame.row(2).len(), 48);
        assert_eq!(frame.pixel(5, 2), frame_pixel(3, 2));
        assert!(source.frame(48, FrameFormat { size: None }).is_err());
    }

    #[test]
    fn a_missing_file_does_not_open() {
        let backend = FakeBackend {
            missing: vec!["gone.mkv".to_owned()],
            ..FakeBackend::default()
        };
        let error = backend.open(Path::new("gone.mkv")).unwrap_err();
        assert_eq!(error.to_string(), "Media not found: gone.mkv");
    }

    #[test]
    fn a_player_reports_through_the_owners_outbox() {
        let mut player = FakePlayer::default();
        player.apply(PlayerCommand::Seek(500));
        player.load_subtitles(Arc::from("[Script Info]"));
        player.pending.push_back(PlayerEvent::Position(750));
        let mut outbox = Outbox::new();
        player.poll_events(&mut outbox);
        assert_eq!(outbox.as_slice(), [PlayerEvent::Position(750)]);
        assert_eq!(player.position_ms(), Some(750));
        assert!(!player.paused());
        player.stop();
        assert!(player.stopped);
        assert_eq!(player.subtitles.len(), 1);
    }

    #[test]
    fn a_track_describes_its_details_or_just_audio() {
        let full = AudioTrackInfo {
            number: 2,
            codec: "aac".to_owned(),
            language: "jpn".to_owned(),
            title: "Commentary".to_owned(),
        };
        assert_eq!(full.describe(), "2: jpn, aac, Commentary");
        let bare = AudioTrackInfo {
            number: 1,
            ..AudioTrackInfo::default()
        };
        assert_eq!(bare.describe(), "1: audio");
    }

    #[test]
    fn the_aspect_ratio_applies_the_sample_aspect() {
        let info = VideoInfo {
            width: 720,
            height: 480,
            sample_aspect: 32.0 / 27.0,
            ..VideoInfo::default()
        };
        assert!((info.aspect_ratio() - 16.0 / 9.0).abs() < 1e-9);
        assert!((VideoInfo::default().aspect_ratio() - 16.0 / 9.0).abs() < 1e-9);
    }
}
