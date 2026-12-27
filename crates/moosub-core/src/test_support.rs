//! Helpers for unit tests.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A fresh directory under the system's temp dir, removed on drop.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub(crate) fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("moosub-unit-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("makes a temp dir");
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A media backend made of arithmetic: audio is a function of the sample
/// index, frames a function of the frame index, so tests know what any
/// window or picture holds without a media file.
pub(crate) mod fake_media {
    use std::collections::VecDeque;
    use std::ops::Range;
    use std::path::Path;
    use std::sync::Arc;

    use crate::event_hook::Outbox;
    use crate::media::backend::{
        AudioFormat, AudioTrackInfo, Frame, FrameFormat, MediaBackend, MediaError, MediaSource,
        Player, PlayerCommand, PlayerEvent, StreamInfo, VideoInfo,
    };

    /// What [`FakeBackend::open`] hands out.
    #[derive(Debug, Clone)]
    pub(crate) struct FakeBackend {
        pub(crate) sample_rate: u32,
        pub(crate) duration_ms: i64,
        pub(crate) frames: usize,
        pub(crate) frame_size: (u32, u32),
        /// Paths that open as "not found".
        pub(crate) missing: Vec<String>,
    }

    impl Default for FakeBackend {
        fn default() -> Self {
            Self {
                sample_rate: 8000,
                duration_ms: 12_000,
                frames: 48,
                frame_size: (64, 45),
                missing: Vec::new(),
            }
        }
    }

    impl MediaBackend for FakeBackend {
        type Source = FakeSource;

        fn open(&self, path: &Path) -> Result<FakeSource, MediaError> {
            let shown = path.display().to_string();
            if self.missing.contains(&shown) {
                return Err(MediaError::NotFound(shown));
            }
            Ok(FakeSource::new(self.clone()))
        }
    }

    /// The sample at `index`: a ramp that wraps every 100 samples.
    pub(crate) fn sample_at(index: u64) -> f32 {
        #[expect(clippy::cast_precision_loss, reason = "index % 100 is small")]
        let step = (index % 100) as f32;
        step / 100.0 - 0.5
    }

    /// The colour of every pixel in frame `index`'s row `y`.
    pub(crate) fn frame_pixel(index: usize, y: u32) -> [u8; 3] {
        let index = u8::try_from(index % 256).unwrap();
        let y = u8::try_from(y % 256).unwrap();
        [index, y, index.wrapping_add(y)]
    }

    #[derive(Debug)]
    pub(crate) struct FakeSource {
        config: FakeBackend,
        info: StreamInfo,
        picture: Vec<u8>,
        /// How many frames and audio windows were decoded.
        pub(crate) decoded_frames: usize,
        pub(crate) decoded_windows: usize,
    }

    impl FakeSource {
        pub(crate) fn new(config: FakeBackend) -> Self {
            let frame_ms = config.duration_ms / i64::try_from(config.frames.max(1)).unwrap();
            let timecodes: Arc<[i64]> = (0..config.frames)
                .map(|i| i64::try_from(i).unwrap() * frame_ms)
                .collect();
            let info = StreamInfo {
                video: Some(VideoInfo {
                    keyframes_ms: timecodes.iter().step_by(12).copied().collect(),
                    timecodes_ms: timecodes,
                    width: config.frame_size.0,
                    height: config.frame_size.1,
                    sample_aspect: 1.0,
                }),
                audio: vec![AudioTrackInfo {
                    number: 1,
                    ..AudioTrackInfo::default()
                }],
                duration_ms: config.duration_ms,
            };
            Self {
                config,
                info,
                picture: Vec::new(),
                decoded_frames: 0,
                decoded_windows: 0,
            }
        }

        fn sample_count(&self) -> u64 {
            u64::try_from(self.config.duration_ms).unwrap() * u64::from(self.config.sample_rate)
                / 1000
        }
    }

    impl MediaSource for FakeSource {
        fn info(&self) -> &StreamInfo {
            &self.info
        }

        fn audio_format(&self, track: u32) -> Result<AudioFormat, MediaError> {
            if track != 1 {
                return Err(MediaError::Decode(format!("no audio track {track}")));
            }
            Ok(AudioFormat {
                sample_rate: self.config.sample_rate,
                channel_count: 1,
                sample_count: self.sample_count(),
                min_time_ms: 0,
                max_time_ms: self.config.duration_ms,
            })
        }

        fn decode_audio(
            &mut self,
            track: u32,
            range_ms: Range<i64>,
            out: &mut Vec<f32>,
        ) -> Result<(), MediaError> {
            let format = self.audio_format(track)?;
            self.decoded_windows += 1;
            let rate = u64::from(format.sample_rate);
            let start = u64::try_from(range_ms.start.max(0)).unwrap() * rate / 1000;
            let end = u64::try_from(range_ms.end.max(0)).unwrap() * rate / 1000;
            out.extend((start..end.min(format.sample_count)).map(sample_at));
            Ok(())
        }

        fn frame(&mut self, index: usize, format: FrameFormat) -> Result<Frame<'_>, MediaError> {
            if index >= self.config.frames {
                return Err(MediaError::Decode(format!("no frame {index}")));
            }
            self.decoded_frames += 1;
            let (width, height) = format.size.unwrap_or(self.config.frame_size);
            let stride = width as usize * 3 + 4; // padded, as decoders do
            self.picture.resize(stride * height as usize, 0);
            for y in 0..height {
                let row = &mut self.picture[y as usize * stride..][..width as usize * 3];
                row.as_chunks_mut::<3>().0.fill(frame_pixel(index, y));
            }
            Ok(Frame {
                width,
                height,
                stride,
                data: &self.picture,
            })
        }
    }

    /// A player that records what it was told and reports what a test
    /// queues.
    #[derive(Debug, Default)]
    pub(crate) struct FakePlayer {
        pub(crate) commands: Vec<PlayerCommand>,
        pub(crate) subtitles: Vec<Arc<str>>,
        pub(crate) pending: VecDeque<PlayerEvent>,
        pub(crate) position_ms: Option<i64>,
        pub(crate) paused: bool,
        pub(crate) stopped: bool,
    }

    impl FakePlayer {
        /// A player whose open on its own thread has finished, as a real
        /// backend reports it.
        pub(crate) fn opened() -> Self {
            Self {
                pending: VecDeque::from([PlayerEvent::BackendCreated]),
                ..Self::default()
            }
        }
    }

    impl Player for FakePlayer {
        fn apply(&mut self, command: PlayerCommand) {
            match command {
                PlayerCommand::Paused(paused) => self.paused = paused,
                PlayerCommand::Seek(ms) => self.position_ms = Some(ms),
                _ => {}
            }
            self.commands.push(command);
        }

        fn load_subtitles(&mut self, ass_text: Arc<str>) {
            self.subtitles.push(ass_text);
        }

        fn poll_events(&mut self, out: &mut Outbox<PlayerEvent>) {
            for event in self.pending.drain(..) {
                if let PlayerEvent::Position(ms) = event {
                    self.position_ms = Some(ms);
                }
                out.push(event);
            }
        }

        fn position_ms(&self) -> Option<i64> {
            self.position_ms
        }

        fn paused(&self) -> bool {
            self.paused
        }

        fn stop(&mut self) {
            self.stopped = true;
        }
    }
}
