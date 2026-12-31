//! [`FfmpegPlayer`]: the playback half of the media backend, mpv's part
//! in Python.
//!
//! [`FfmpegPlayer::spawn`] returns at once; the player's own thread
//! opens the file and the audio device and reports
//! [`PlayerEvent::BackendCreated`] (or [`PlayerEvent::Error`]). That
//! thread demuxes, decodes ahead into a short queue of pooled
//! [`VideoFrame`]s, and shows each when the clock reaches it: the audio
//! clock while audio plays (so the picture follows the sound), the wall
//! clock otherwise. The frontend paints [`FfmpegPlayer::frame`].
//!
//! Seeks are exact, as mpv's `hr-seek` is: the frame shown is the last
//! one at or before the target. Speed keeps the pitch (ffmpeg's `atempo`,
//! as mpv's `scaletempo`), and volume follows mpv's cubic curve.

use std::cell::Cell;
use std::collections::VecDeque;
use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ff::codec::{self, decoder};
use ff::format::Sample;
use ff::format::context::Input;
use ff::format::sample::Type as SampleType;
use ff::media::Type;
use ff::util::error::EAGAIN;
use ff::{filter, frame};
use ffmpeg_next as ff;
use moosub_core::event_hook::Outbox;
use moosub_core::media::backend::{MediaError, Player, PlayerCommand, PlayerEvent};
use moosub_core::media::video_crop::Crop;
use moosub_core::media::video_frame::{FramePool, VideoFrame};

use crate::demux;
use crate::index::{self, AudioSpan, VideoIndex, pts_to_ms, pts_to_us};
use crate::output::{AudioOut, AudioShared};
use crate::source::{decode_error, init};
use crate::video::{Decode, PlaybackConverter, VideoDecoder};
use crate::warm::{self, DEFAULT_CACHE_MIB, Warm};

/// Where a player plays its sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioOutput {
    /// Nowhere: the wall clock drives the picture.
    None,
    /// The default output device (or, without one, nowhere).
    Device,
    /// A simulated device that takes the samples at the wall's pace and
    /// drives the clock as a real one would, for tests.
    Simulated,
}

/// How a player is set up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerOptions {
    pub audio: AudioOutput,
    /// Frames decoded ahead of the one shown.
    pub queue: usize,
    /// Frames the frontend may hold on to besides (its back-step cache),
    /// so a steady stream reuses all their buffers.
    pub held: usize,
    /// The most memory, in MiB, for decoded frames kept for seeks.
    pub cache_mib: usize,
}

impl Default for PlayerOptions {
    fn default() -> Self {
        Self {
            audio: AudioOutput::Device,
            queue: 8,
            held: 4,
            cache_mib: DEFAULT_CACHE_MIB,
        }
    }
}

/// Wakes the frontend's loop, from the player's thread.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// The player thread's half of the event channel: wakes the frontend
/// after each event, so it polls (and paints a new frame, which comes
/// with a [`PlayerEvent::Position`]) without polling on a timer.
///
/// Each event goes with the number of seeks the thread had taken in by
/// then, so the frontend can tell a position from before its last seek.
struct Reporter {
    events: Sender<(u64, PlayerEvent)>,
    wake: Option<Waker>,
    /// The seeks the frontend has sent, counted as it sends them.
    seeks_sent: Arc<AtomicU64>,
    /// The seeks the thread has taken from its inbox.
    seeks_taken: Cell<u64>,
}

impl Reporter {
    fn send(&self, event: PlayerEvent) -> Result<(), mpsc::SendError<(u64, PlayerEvent)>> {
        self.events.send((self.seeks_taken.get(), event))?;
        if let Some(wake) = &self.wake {
            wake();
        }
        Ok(())
    }

    /// Whether a newer seek waits in the inbox: the one in hand would
    /// only be replaced by it, so it need not be decoded.
    fn superseded(&self) -> bool {
        self.seeks_sent.load(Ordering::Acquire) > self.seeks_taken.get()
    }
}

enum Message {
    Command(PlayerCommand),
    Stop,
}

/// Where the decoder is yet to be brought after a seek: decoding there
/// is put off so a command after the seek (playing, above all) is not
/// held up by it, and so the sound starts before the picture is found.
#[derive(Debug, Clone, Copy)]
struct Pending {
    /// The frame number the seek landed on.
    at: usize,
    /// Whether that frame is shown already, from the warm cache: the
    /// frames after it come from there too, as long as they are warm.
    shown: bool,
}

/// A frame shown this early is on time.
const EARLY_MS: f64 = 2.0;
/// Audio decoded ahead of the clock, in seconds of output.
const AUDIO_AHEAD: f64 = 1.0;
/// The longest the thread sleeps with nothing to do.
const IDLE: Duration = Duration::from_millis(5);
/// How often an audio-only file reports its position.
const AUDIO_POSITION_MS: f64 = 20.0;

/// A running player.
pub struct FfmpegPlayer {
    commands: Sender<Message>,
    /// Asks a thread still opening the file to give up.
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    events: Receiver<(u64, PlayerEvent)>,
    shown: Arc<Mutex<Option<Arc<VideoFrame>>>>,
    /// The seeks sent, shared with the thread so it drops one a newer
    /// one has replaced.
    seeks: Arc<AtomicU64>,
    seeks_sent: u64,
    position_ms: Option<i64>,
    paused: bool,
    subtitles: Option<Arc<str>>,
    fonts_dir: Option<Arc<str>>,
    crop: Option<Crop>,
    stopped: bool,
    warm: Arc<Warm>,
}

impl fmt::Debug for FfmpegPlayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FfmpegPlayer")
            .field("position_ms", &self.position_ms)
            .field("paused", &self.paused)
            .field("stopped", &self.stopped)
            .finish_non_exhaustive()
    }
}

impl FfmpegPlayer {
    /// Start a player for `path` on its own thread, paused at the start.
    pub fn spawn(path: &Path, options: PlayerOptions) -> Result<Self, MediaError> {
        Self::start(path, options, None)
    }

    /// As [`spawn`](Self::spawn), calling `wake` after each event the
    /// player reports, for a frontend that sleeps until woken.
    pub fn spawn_waking(
        path: &Path,
        options: PlayerOptions,
        wake: Waker,
    ) -> Result<Self, MediaError> {
        Self::start(path, options, Some(wake))
    }

    fn start(path: &Path, options: PlayerOptions, wake: Option<Waker>) -> Result<Self, MediaError> {
        let (commands, inbox) = mpsc::channel();
        let (events_in, events) = mpsc::channel();
        let seeks = Arc::new(AtomicU64::new(0));
        let warm = Arc::new(Warm::new(
            options.cache_mib,
            events_in.clone(),
            wake.clone(),
        ));
        let outbox = Reporter {
            events: events_in,
            wake,
            seeks_sent: Arc::clone(&seeks),
            seeks_taken: Cell::new(0),
        };
        let shown = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_shown = Arc::clone(&shown);
        let thread_cancel = Arc::clone(&cancel);
        let thread_warm = Arc::clone(&warm);
        let path = path.to_owned();
        let thread = thread::Builder::new()
            .name("moosub-player".to_owned())
            .spawn(move || {
                run(
                    &path,
                    options,
                    &thread_cancel,
                    &inbox,
                    &outbox,
                    &thread_shown,
                    &thread_warm,
                );
            })
            .map_err(|error| MediaError::Unavailable(error.to_string()))?;
        Ok(Self {
            commands,
            cancel,
            thread: Some(thread),
            events,
            shown,
            seeks,
            seeks_sent: 0,
            position_ms: None,
            paused: true,
            subtitles: None,
            fonts_dir: None,
            crop: None,
            stopped: false,
            warm,
        })
    }

    /// The frame to paint now.
    pub fn frame(&self) -> Option<Arc<VideoFrame>> {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The stretches of the video kept decoded, in ms, ascending: a
    /// cheap snapshot, changed when a [`PlayerEvent::WarmChanged`] came.
    pub fn warm_ranges(&self) -> Arc<[std::ops::Range<i64>]> {
        self.warm.ranges()
    }

    /// The subtitles to draw over it, as last loaded.
    pub fn subtitles(&self) -> Option<&Arc<str>> {
        self.subtitles.as_ref()
    }

    pub fn fonts_dir(&self) -> Option<&Arc<str>> {
        self.fonts_dir.as_ref()
    }

    pub fn crop(&self) -> Option<Crop> {
        self.crop
    }

    fn send(&self, message: Message) {
        // a player whose thread ended has reported why already
        let _ = self.commands.send(message);
    }
}

impl Player for FfmpegPlayer {
    fn apply(&mut self, command: PlayerCommand) {
        match command {
            // painting's business, not the decoder's
            PlayerCommand::FontsDir(dir) => self.fonts_dir = dir,
            PlayerCommand::VideoCrop(crop) => self.crop = crop,
            PlayerCommand::Seek(ms) => {
                // the playhead moves now; the frame there comes when it
                // is decoded, with its position event
                self.position_ms = Some(ms.max(0));
                self.warm.set_busy(true);
                self.seeks_sent += 1;
                self.seeks.store(self.seeks_sent, Ordering::Release);
                self.send(Message::Command(command));
            }
            PlayerCommand::Warm(times) => {
                self.warm.set_focus(times.into_iter().flatten().collect());
            }
            PlayerCommand::FrameCache(mib) => self.warm.set_budget_mib(mib),
            PlayerCommand::Paused(false) => {
                self.warm.set_busy(true);
                self.send(Message::Command(command));
            }
            command => self.send(Message::Command(command)),
        }
    }

    fn load_subtitles(&mut self, ass_text: Arc<str>) {
        self.subtitles = Some(ass_text);
    }

    fn poll_events(&mut self, out: &mut Outbox<PlayerEvent>) {
        while let Ok((seeks, event)) = self.events.try_recv() {
            if seeks < self.seeks_sent && matches!(event, PlayerEvent::Position(_)) {
                // from before the last seek: the playhead is past it
                continue;
            }
            match event {
                PlayerEvent::Position(ms) => self.position_ms = Some(ms),
                PlayerEvent::Paused(paused) => self.paused = paused,
                _ => {}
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
        if !self.stopped {
            self.stopped = true;
            self.cancel.store(true, Ordering::Relaxed);
            self.warm.stop();
            self.send(Message::Stop);
        }
    }
}

impl Drop for FfmpegPlayer {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            // the thread ends at its next packet while it opens the file,
            // or at its next turn (a frame's decode at most) after
            let _ = thread.join();
        }
    }
}

fn run(
    path: &Path,
    options: PlayerOptions,
    cancel: &AtomicBool,
    inbox: &Receiver<Message>,
    events: &Reporter,
    shown: &Mutex<Option<Arc<VideoFrame>>>,
    warm: &Arc<Warm>,
) {
    let mut engine = match Engine::open(path, options, cancel, warm) {
        Ok(engine) => engine,
        Err(_) if cancel.load(Ordering::Relaxed) => return,
        Err(error) => {
            let _ = events.send(PlayerEvent::Error(error));
            return;
        }
    };
    let _ = events.send(PlayerEvent::BackendCreated);
    if let Some(error) = engine.audio_error.take() {
        let _ = events.send(PlayerEvent::Error(error));
    }
    engine.seek(0, events, shown);
    loop {
        if let Some(error) = engine.device_error() {
            let _ = events.send(PlayerEvent::Error(error));
        }
        let busy = engine.work_to_do();
        warm.set_busy(engine.holds_the_warmer() || events.superseded());
        let message = if busy {
            inbox.try_recv().map_err(|_| RecvTimeoutError::Timeout)
        } else {
            inbox.recv_timeout(engine.idle_for())
        };
        match message {
            Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            Ok(Message::Command(command)) => {
                if let PlayerCommand::Seek(_) = command {
                    events.seeks_taken.set(events.seeks_taken.get() + 1);
                }
                engine.apply(&command, events, shown);
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        engine.present(events, shown);
        if busy && let Err(error) = engine.decode_some(events, shown) {
            let _ = events.send(PlayerEvent::Error(error));
            engine.video_done = true;
            engine.finish_audio();
        }
    }
}

/// Where the wall clock was last set.
#[derive(Debug, Clone, Copy)]
struct WallAnchor {
    at: Instant,
    ms: f64,
}

/// The player thread's state.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent flags of the playback state"
)]
struct Engine {
    path: PathBuf,
    options: PlayerOptions,
    video_index: Option<Arc<VideoIndex>>,
    spans: Vec<AudioSpan>,
    video: Option<VideoDecoder>,
    converter: PlaybackConverter,
    pool: FramePool,
    queue: VecDeque<Arc<VideoFrame>>,
    video_done: bool,
    sound: Option<Sound>,
    audio_done: bool,
    out: Option<AudioOut>,
    audio_error: Option<MediaError>,
    /// The output device asked for by name; `None` is the default.
    device: Option<Arc<str>>,
    track: Option<u32>,
    paused: bool,
    speed: f64,
    volume: u8,
    muted: bool,
    delay_ms: i64,
    range_end: Option<i64>,
    generation: u64,
    wall: WallAnchor,
    /// The time last reported.
    position_ms: Option<f64>,
    end_ms: f64,
    eof_sent: bool,
    warm: Arc<Warm>,
    warmer: Option<JoinHandle<()>>,
    /// Where the decoder is yet to be brought.
    pending: Option<Pending>,
    /// The frame number of the decoder's next frame, once known: the
    /// frames it decodes are kept warm.
    next_frame: Option<usize>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.warm.stop();
        if let Some(warmer) = self.warmer.take() {
            let _ = warmer.join();
        }
    }
}

impl Engine {
    fn open(
        path: &Path,
        options: PlayerOptions,
        cancel: &AtomicBool,
        warm: &Arc<Warm>,
    ) -> Result<Self, MediaError> {
        if !path.exists() {
            return Err(MediaError::NotFound(path.display().to_string()));
        }
        init()?;
        let mut input = ff::format::input(path).map_err(decode_error)?;
        let duration_ms = input.duration() / 1000;
        let cancelled = || cancel.load(Ordering::Relaxed);
        let index = index::shared(path, cancelled, || index::build(&mut input, cancelled))
            .map_err(decode_error)?;
        drop(input);
        let video_index = index.video.clone();
        let video = video_index
            .as_ref()
            .map(|index| VideoDecoder::open(path, Arc::clone(index), Decode::Playback))
            .transpose()
            .map_err(decode_error)?;
        let audio_end = index
            .audio
            .iter()
            .map(|span| pts_to_ms(span.end_pts, span.time_base))
            .max();
        #[expect(clippy::cast_precision_loss, reason = "ms fit f64 exactly")]
        let end_ms = video_index
            .as_ref()
            .and_then(|index| {
                let times = &index.timecodes_ms;
                let last = *times.last()?;
                let step = times.len().checked_sub(2).map_or(40, |at| last - times[at]);
                Some(last + step)
            })
            .or(audio_end)
            .unwrap_or(duration_ms)
            .max(0) as f64;
        let opened = match options.audio {
            _ if index.audio.is_empty() => None,
            AudioOutput::Device => Some(AudioOut::open(None)),
            AudioOutput::Simulated => Some(AudioOut::simulated()),
            AudioOutput::None => None,
        };
        let (out, audio_error) = match opened {
            Some(Ok(out)) => (Some(out), None),
            Some(Err(why)) => (None, Some(MediaError::Unavailable(why))),
            None => (None, None),
        };
        let mut engine = Self {
            path: path.to_owned(),
            options,
            video_index,
            spans: index.audio,
            video,
            converter: PlaybackConverter::new(),
            pool: FramePool::new(options.queue + options.held + 1),
            queue: VecDeque::with_capacity(options.queue + 1),
            video_done: false,
            sound: None,
            audio_done: true,
            out,
            audio_error,
            device: None,
            track: None,
            paused: true,
            speed: 1.0,
            volume: 100,
            muted: false,
            delay_ms: 0,
            range_end: None,
            generation: 0,
            wall: WallAnchor {
                at: Instant::now(),
                ms: 0.0,
            },
            position_ms: None,
            end_ms,
            eof_sent: false,
            warm: Arc::clone(warm),
            warmer: None,
            pending: None,
            next_frame: None,
        };
        #[expect(clippy::cast_possible_truncation, reason = "ms fit i64")]
        if let Some(index) = engine.video_index.clone() {
            engine.warmer = warm::spawn(warm, path.to_owned(), index, end_ms as i64);
        }
        engine.open_sound()?;
        engine.update_gain();
        Ok(engine)
    }

    /// Play through [`device`](Self::device) from now on: the stream is
    /// opened afresh for its rate and channels. Does nothing for a player
    /// without a real device (none asked for, or a file without sound).
    fn reopen_output(&mut self) -> Result<(), MediaError> {
        if self.options.audio != AudioOutput::Device || self.spans.is_empty() {
            return Ok(());
        }
        // the old stream goes first: some hosts open a card only once
        self.sound = None;
        self.out = None;
        let out = AudioOut::open(self.device.as_deref()).map_err(MediaError::Unavailable)?;
        self.out = Some(out);
        self.sync_stop();
        self.update_gain();
        self.open_sound()
    }

    /// Open the chosen audio stream for the output, if there is one.
    fn open_sound(&mut self) -> Result<(), MediaError> {
        self.sound = None;
        let Some(out) = &self.out else {
            return Ok(());
        };
        let span = match self.track {
            Some(track) => usize::try_from(track)
                .ok()
                .and_then(|track| track.checked_sub(1))
                .and_then(|at| self.spans.get(at)),
            None => self.spans.first(),
        };
        let Some(span) = span.copied() else {
            return Ok(());
        };
        let sound = Sound::open(&self.path, span, &out.shared).map_err(decode_error)?;
        self.sound = Some(sound);
        Ok(())
    }

    /// What the audio device reported going wrong since the last call.
    fn device_error(&self) -> Option<MediaError> {
        let why = self.out.as_ref()?.shared.take_error()?;
        Some(MediaError::Unavailable(format!(
            "Audio output failed: {why}"
        )))
    }

    /// No more sound until the next seek: the clock runs on without it
    /// once what is queued has played.
    fn finish_audio(&mut self) {
        self.audio_done = true;
        if let Some(out) = &self.out {
            out.shared.finish();
        }
    }

    /// Have the output play nothing past the range's end: its samples
    /// are already queued (up to [`AUDIO_AHEAD`]) and in the device's
    /// buffer by the time a frame there is shown.
    fn sync_stop(&self) {
        if let Some(out) = &self.out {
            #[expect(clippy::cast_precision_loss, reason = "ms fit f64 exactly")]
            let stop = self
                .range_end
                .map(|end| (end - self.delay_ms) as f64 / 1000.0);
            out.shared.set_stop(stop);
        }
    }

    fn update_gain(&self) {
        if let Some(out) = &self.out {
            let level = if self.muted {
                0.0
            } else {
                f32::from(self.volume) / 100.0
            };
            // mpv's volume curve
            out.shared.set_gain(level * level * level);
        }
    }

    fn apply(
        &mut self,
        command: &PlayerCommand,
        events: &Reporter,
        shown: &Mutex<Option<Arc<VideoFrame>>>,
    ) {
        let report = |event| {
            let _ = events.send(event);
        };
        match *command {
            PlayerCommand::Paused(paused) => {
                if paused && let Some(pending) = self.pending.filter(|pending| !pending.shown) {
                    // no sound to start first: the seek's frame is shown
                    // (and reported) before the pause is
                    self.resolve_pending(pending, events, shown);
                }
                let restart = !paused && self.eof_sent;
                if paused != self.paused {
                    let now = self.clock_ms();
                    self.paused = paused;
                    self.restart_clock(now);
                }
                report(PlayerEvent::Paused(paused));
                if restart {
                    // play again from the start, as mpv does at the end
                    self.seek(0, events, shown);
                }
            }
            PlayerCommand::Speed(speed) => {
                let now = self.clock_ms();
                self.speed = speed;
                report(PlayerEvent::Speed(speed));
                // the stretched audio already queued is at the old speed
                #[expect(clippy::cast_possible_truncation, reason = "a playhead in ms")]
                self.seek(now as i64, events, shown);
            }
            PlayerCommand::Volume(volume) => {
                self.volume = volume.min(100);
                self.update_gain();
                report(PlayerEvent::Volume(self.volume));
            }
            PlayerCommand::Muted(muted) => {
                self.muted = muted;
                self.update_gain();
                report(PlayerEvent::Muted(muted));
            }
            PlayerCommand::AudioTrack(track) => {
                self.track = track;
                let now = self.clock_ms();
                if let Err(error) = self.open_sound() {
                    report(PlayerEvent::Error(error));
                }
                #[expect(clippy::cast_possible_truncation, reason = "a playhead in ms")]
                self.seek(now as i64, events, shown);
            }
            PlayerCommand::AudioDevice(ref device) => {
                if *device != self.device {
                    self.device.clone_from(device);
                    // read off the old device's clock, before it goes
                    let now = self.clock_ms();
                    if let Err(error) = self.reopen_output() {
                        report(PlayerEvent::Error(error));
                    }
                    #[expect(clippy::cast_possible_truncation, reason = "a playhead in ms")]
                    self.seek(now as i64, events, shown);
                }
            }
            PlayerCommand::AudioDelayMs(delay) => {
                let now = self.clock_ms();
                self.delay_ms = delay;
                self.sync_stop();
                #[expect(clippy::cast_possible_truncation, reason = "a playhead in ms")]
                self.seek(now as i64, events, shown);
            }
            PlayerCommand::Seek(ms) => self.seek(ms, events, shown),
            PlayerCommand::RangeEnd(end) => {
                self.range_end = end;
                self.sync_stop();
            }
            PlayerCommand::FontsDir(_)
            | PlayerCommand::VideoCrop(_)
            | PlayerCommand::Warm(_)
            | PlayerCommand::FrameCache(_) => {}
        }
    }

    /// Jump to `ms`: show the last frame at or before it and restart the
    /// audio there.
    ///
    /// Nothing happens if a newer seek has been sent, and the video's
    /// decoding stops as soon as one is: holding a key that seeks
    /// decodes only where it lands.
    fn seek(&mut self, ms: i64, events: &Reporter, shown: &Mutex<Option<Arc<VideoFrame>>>) {
        if events.superseded() {
            return;
        }
        self.generation += 1;
        self.queue.clear();
        self.pending = None;
        self.next_frame = None;
        self.eof_sent = false;
        self.video_done = self.video.is_none();
        let ms = ms.max(0);
        if let (Some(_), Some(index)) = (self.video.as_ref(), self.video_index.as_ref()) {
            let at = index
                .timecodes_ms
                .partition_point(|&t| t <= ms)
                .saturating_sub(1);
            self.warm.set_playhead(ms);
            // warm: shown at once; otherwise decoded once the commands
            // after this one are in, with the sound buffered first
            let warm = self.warm.get(at);
            let was_warm = warm.is_some();
            if let Some(frame) = warm {
                show(shown, frame);
            }
            self.pending = Some(Pending {
                at,
                shown: was_warm,
            });
        }
        #[expect(clippy::cast_precision_loss, reason = "ms fit f64 exactly")]
        let at_ms = ms as f64;
        self.audio_done = true;
        if let (Some(sound), Some(out)) = (self.sound.as_mut(), self.out.as_ref()) {
            out.shared.flush(self.generation, self.speed);
            #[expect(clippy::cast_precision_loss, reason = "ms fit f64 exactly")]
            let from = (at_ms - self.delay_ms as f64) / 1000.0;
            match sound.seek(from, self.speed) {
                Ok(()) => self.audio_done = false,
                Err(error) => {
                    let _ = events.send(PlayerEvent::Error(decode_error(error)));
                    out.shared.finish();
                }
            }
        }
        self.restart_clock(at_ms);
        self.position_ms = Some(at_ms);
        // a frame still to be decoded comes with its own position event
        if self.pending.is_none_or(|pending| pending.shown) {
            let _ = events.send(PlayerEvent::Position(ms));
        }
    }

    /// The frame the pending seek needs next, and whether it is warm;
    /// `None` past the video's end.
    fn pending_next(&self, pending: Pending) -> Option<(usize, bool)> {
        let index = self.video_index.as_ref()?;
        let next = pending.at + usize::from(pending.shown);
        (next < index.pts.len()).then(|| (next, pending.shown && self.warm.has(next)))
    }

    /// Whether the video's next step decodes: seeking the decoder, which
    /// takes a while on a long group of pictures, so the sound is
    /// buffered first.
    fn video_blocks(&self) -> bool {
        self.pending
            .and_then(|pending| self.pending_next(pending))
            .is_some_and(|(_, warm)| !warm)
    }

    /// One step of a pending seek: the next frame from the warm cache,
    /// or the decoder brought to it (and its frame shown, if the seek's
    /// own frame was not warm).
    fn resolve_pending(
        &mut self,
        pending: Pending,
        events: &Reporter,
        shown: &Mutex<Option<Arc<VideoFrame>>>,
    ) {
        let Some((next, warm)) = self.pending_next(pending) else {
            self.pending = None;
            self.video_done = true;
            return;
        };
        if warm && let Some(frame) = self.warm.get(next) {
            self.queue.push_back(frame);
            self.pending = Some(Pending {
                at: next,
                shown: true,
            });
            return;
        }
        let (Some(video), Some(index)) = (self.video.as_mut(), self.video_index.as_ref()) else {
            self.pending = None;
            return;
        };
        match video.seek_until(index.pts[next], &|| events.superseded()) {
            Ok(true) => {}
            // the newer seek takes over from here
            Err(ff::Error::Exit) => return,
            Ok(false) => {
                self.pending = None;
                self.video_done = true;
                return;
            }
            Err(error) => {
                self.pending = None;
                self.video_done = true;
                let _ = events.send(PlayerEvent::Error(decode_error(error)));
                return;
            }
        }
        self.pending = None;
        let pts_ms = video
            .last_pts()
            .map_or(index.timecodes_ms[next], |p| pts_to_ms(p, index.time_base));
        let converted = self
            .converter
            .convert(video.frame(), &self.pool, pts_ms, self.generation);
        if let Ok(frame) = &converted {
            self.warm.keep(next, frame);
            self.next_frame = Some(next + 1);
        }
        match converted {
            Ok(frame) if pending.shown => self.queue.push_back(frame),
            Ok(frame) => {
                show(shown, frame);
                // the frontend paints with a position event
                #[expect(clippy::cast_possible_truncation, reason = "a playhead in ms")]
                let ms = self.position_ms.map_or(pts_ms, |at| at as i64);
                let _ = events.send(PlayerEvent::Position(ms));
            }
            Err(error) => {
                let _ = events.send(PlayerEvent::Error(decode_error(error)));
            }
        }
    }

    fn restart_clock(&mut self, ms: f64) {
        self.wall = WallAnchor {
            at: Instant::now(),
            ms,
        };
        if let Some(out) = &self.out {
            out.shared.playing.store(!self.paused, Ordering::Relaxed);
            out.shared.unanchor();
        }
    }

    /// The playhead in ms on the video's timeline.
    fn clock_ms(&self) -> f64 {
        if self.paused {
            return self.wall.ms;
        }
        let audio = self
            .out
            .as_ref()
            .filter(|_| self.sound.is_some())
            .and_then(|out| out.shared.clock(self.generation));
        #[expect(clippy::cast_precision_loss, reason = "ms fit f64 exactly")]
        let delay = self.delay_ms as f64;
        match audio {
            Some(seconds) => seconds * 1000.0 + delay,
            None => self.wall.ms + self.wall.at.elapsed().as_secs_f64() * 1000.0 * self.speed,
        }
    }

    /// Show the frames the clock has reached, and stop at a range's end
    /// or the file's.
    fn present(&mut self, events: &Reporter, shown: &Mutex<Option<Arc<VideoFrame>>>) {
        if self.paused {
            return;
        }
        let clock = self.clock_ms();
        let mut due = None;
        #[expect(clippy::cast_precision_loss, reason = "ms fit f64 exactly")]
        while self
            .queue
            .front()
            .is_some_and(|frame| frame.pts_ms as f64 <= clock + EARLY_MS)
        {
            due = self.queue.pop_front();
        }
        let mut position = None;
        if let Some(frame) = due {
            position = Some(frame.pts_ms);
            self.warm.set_playhead(frame.pts_ms);
            show(shown, frame);
        } else if self.video.is_none()
            && self
                .position_ms
                .is_none_or(|last| clock - last >= AUDIO_POSITION_MS)
        {
            #[expect(clippy::cast_possible_truncation, reason = "a playhead in ms")]
            let ms = clock as i64;
            position = Some(ms);
        }
        if let Some(ms) = position {
            #[expect(clippy::cast_precision_loss, reason = "ms fit f64 exactly")]
            let at = ms as f64;
            self.position_ms = Some(at);
            let _ = events.send(PlayerEvent::Position(ms));
            if self.range_end.is_some_and(|end| ms >= end) {
                self.range_end = None;
                self.sync_stop();
                self.pause_here(events, at);
                return;
            }
        }
        let finished = self.video_done
            && self.queue.is_empty()
            && (self.audio_done || self.video.is_some())
            && clock >= self.end_ms;
        if finished && !self.eof_sent {
            self.eof_sent = true;
            let last = self.position_ms.unwrap_or(clock);
            self.pause_here(events, last);
            let _ = events.send(PlayerEvent::EndOfFile);
        }
    }

    fn pause_here(&mut self, events: &Reporter, ms: f64) {
        self.paused = true;
        self.restart_clock(ms);
        let _ = events.send(PlayerEvent::Paused(true));
    }

    /// Whether the warming thread should stand aside: while the decoder
    /// is brought to a seek's frame, and while playing on and on. A
    /// region play (Alt+1 and the like) leaves it at work on a core of
    /// its own, so the next one finds its frames warm.
    fn holds_the_warmer(&self) -> bool {
        self.video_blocks() || (!self.paused && self.range_end.is_none())
    }

    fn work_to_do(&self) -> bool {
        let video = !self.video_done && self.queue.len() < self.options.queue;
        video || self.audio_wanted()
    }

    fn audio_wanted(&self) -> bool {
        !self.audio_done
            && self
                .out
                .as_ref()
                .is_some_and(|out| out.shared.buffered_secs() < AUDIO_AHEAD)
    }

    /// How long to sleep: until the next frame is due, at most [`IDLE`].
    fn idle_for(&self) -> Duration {
        if self.paused {
            return IDLE;
        }
        #[expect(clippy::cast_precision_loss, reason = "ms fit f64 exactly")]
        let wait_ms = self
            .queue
            .front()
            .map_or(f64::INFINITY, |frame| frame.pts_ms as f64 - self.clock_ms());
        Duration::from_secs_f64((wait_ms / 1000.0).clamp(0.0, IDLE.as_secs_f64()))
    }

    /// Decode one video frame, or one audio frame if the sound runs low
    /// or the video's next step would hold the thread up.
    fn decode_some(
        &mut self,
        events: &Reporter,
        shown: &Mutex<Option<Arc<VideoFrame>>>,
    ) -> Result<(), MediaError> {
        let video_wanted = !self.video_done && self.queue.len() < self.options.queue;
        let low = if self.video_blocks() {
            AUDIO_AHEAD
        } else {
            AUDIO_AHEAD / 4.0
        };
        let audio_first = self.audio_wanted()
            && self
                .out
                .as_ref()
                .is_some_and(|out| out.shared.buffered_secs() < low);
        if video_wanted && !audio_first {
            return self.decode_video(events, shown);
        }
        if let (Some(sound), Some(out)) = (self.sound.as_mut(), self.out.as_ref()) {
            if !sound.decode(&out.shared).map_err(decode_error)? {
                self.audio_done = true;
                out.shared.finish();
            }
            return Ok(());
        }
        if video_wanted {
            return self.decode_video(events, shown);
        }
        Ok(())
    }

    fn decode_video(
        &mut self,
        events: &Reporter,
        shown: &Mutex<Option<Arc<VideoFrame>>>,
    ) -> Result<(), MediaError> {
        if let Some(pending) = self.pending {
            self.resolve_pending(pending, events, shown);
            return Ok(());
        }
        let (Some(video), Some(index)) = (self.video.as_mut(), self.video_index.as_ref()) else {
            self.video_done = true;
            return Ok(());
        };
        if !video.next_frame().map_err(decode_error)? {
            self.video_done = true;
            return Ok(());
        }
        let pts_ms = video.last_pts().map_or_else(
            || self.queue.back().map_or(0, |frame| frame.pts_ms),
            |pts| pts_to_ms(pts, index.time_base),
        );
        let frame = self
            .converter
            .convert(video.frame(), &self.pool, pts_ms, self.generation)
            .map_err(decode_error)?;
        if let Some(at) = self.next_frame {
            self.warm.keep(at, &frame);
            self.next_frame = Some(at + 1);
        }
        self.queue.push_back(frame);
        Ok(())
    }
}

fn show(shown: &Mutex<Option<Arc<VideoFrame>>>, frame: Arc<VideoFrame>) {
    // the frame shown before goes back to the pool when the frontend
    // lets go of it too
    let previous = shown
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .replace(frame);
    drop(previous);
}

/// The audio stream playing, decoded and stretched to the output.
struct Sound {
    input: Input,
    decoder: decoder::Audio,
    span: AudioSpan,
    packet: ff::Packet,
    decoded: frame::Audio,
    filtered: frame::Audio,
    graph: Option<filter::Graph>,
    rate: u32,
    channels: u16,
    speed: f64,
    /// Media seconds of the first sample out of the graph, and how many
    /// have come out since.
    start: Option<f64>,
    out_frames: u64,
    /// Samples before this media time are dropped (the seek's target).
    skip_before: f64,
    demux_done: bool,
}

impl Sound {
    fn open(path: &Path, span: AudioSpan, shared: &AudioShared) -> Result<Self, ff::Error> {
        let input = ff::format::input(path)?;
        let stream = input.stream(span.stream).ok_or(ff::Error::StreamNotFound)?;
        if stream.parameters().medium() != Type::Audio {
            return Err(ff::Error::StreamNotFound);
        }
        let context = codec::context::Context::from_parameters(stream.parameters())?;
        let decoder = context.decoder().audio()?;
        Ok(Self {
            input,
            decoder,
            span,
            packet: ff::Packet::empty(),
            decoded: frame::Audio::empty(),
            filtered: frame::Audio::empty(),
            graph: None,
            rate: shared.rate,
            channels: shared.channels,
            speed: 1.0,
            start: None,
            out_frames: 0,
            skip_before: 0.0,
            demux_done: false,
        })
    }

    /// Restart at media time `seconds`, at `speed`.
    fn seek(&mut self, seconds: f64, speed: f64) -> Result<(), ff::Error> {
        let tb = self.span.time_base;
        // a little early, so the codec has warmed up by the target
        let from = seconds - 0.25;
        #[expect(clippy::cast_possible_truncation, reason = "a time in ticks fits i64")]
        let ticks = (from * f64::from(tb.denominator()) / f64::from(tb.numerator().max(1))) as i64;
        let ts = pts_to_us(ticks, tb);
        if self.input.seek(ts, ..ts).is_err() {
            self.input.seek(ts, ..)?;
        }
        self.decoder.flush();
        self.graph = None;
        self.speed = speed;
        self.start = None;
        self.out_frames = 0;
        self.skip_before = seconds;
        self.demux_done = false;
        Ok(())
    }

    /// Decode a frame and queue what the graph makes of it; `false` at
    /// the end.
    fn decode(&mut self, shared: &AudioShared) -> Result<bool, ff::Error> {
        loop {
            match self.decoder.receive_frame(&mut self.decoded) {
                Ok(()) => {
                    self.filter(shared)?;
                    return Ok(true);
                }
                Err(ff::Error::Eof) => return Ok(false),
                Err(ff::Error::Other { errno: EAGAIN }) => {}
                Err(_) if !self.demux_done => {}
                Err(error) => return Err(error),
            }
            loop {
                match demux::next_packet(&mut self.packet, &mut self.input) {
                    Ok(()) if self.packet.stream() == self.span.stream => {
                        let _ = self.decoder.send_packet(&self.packet);
                        break;
                    }
                    Ok(()) => {}
                    Err(_) => {
                        self.demux_done = true;
                        self.decoder.send_eof()?;
                        break;
                    }
                }
            }
        }
    }

    fn filter(&mut self, shared: &AudioShared) -> Result<(), ff::Error> {
        if self.graph.is_none() {
            self.graph = Some(self.build_graph()?);
            let tb = self.span.time_base;
            // media time, as the video's frame times are: the stream's
            // own timestamps, not counted from its first sample
            self.start = self.decoded.timestamp().map(|pts| {
                #[expect(clippy::cast_precision_loss, reason = "timestamps fit f64")]
                let ticks = pts as f64;
                ticks * f64::from(tb.numerator()) / f64::from(tb.denominator())
            });
        }
        let Some(graph) = self.graph.as_mut() else {
            return Ok(());
        };
        if let Some(mut source) = graph.get("in") {
            source.source().add(&self.decoded)?;
        }
        let Some(mut sink) = graph.get("out") else {
            return Ok(());
        };
        let channels = usize::from(self.channels);
        let per_frame = self.speed / f64::from(self.rate);
        while sink.sink().frame(&mut self.filtered).is_ok() {
            let frames = self.filtered.samples();
            let data = self.filtered.plane::<f32>(0);
            let data = &data[..(frames * channels).min(data.len())];
            #[expect(clippy::cast_precision_loss, reason = "sample counts fit f64")]
            let pts = self.start.unwrap_or(0.0) + self.out_frames as f64 * per_frame;
            self.out_frames += frames as u64;
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a non-negative count of frames to drop"
            )]
            let skip = (((self.skip_before - pts) / per_frame).max(0.0) as usize).min(frames);
            if skip < frames {
                #[expect(clippy::cast_precision_loss, reason = "sample counts fit f64")]
                let first = pts + skip as f64 * per_frame;
                shared.push(&data[skip * channels..], first);
            }
        }
        Ok(())
    }

    /// `abuffer` → `atempo` (chained, each within 0.5..=2) → `aformat`
    /// at the output's rate and channel count → `abuffersink`.
    fn build_graph(&self) -> Result<filter::Graph, ff::Error> {
        let frame = &self.decoded;
        let layout = frame.channel_layout();
        let layout_arg = if layout.bits() == 0 {
            format!("channels={}", frame.channels())
        } else {
            format!("channel_layout=0x{:x}", layout.bits())
        };
        let args = format!(
            "time_base=1/{rate}:sample_rate={rate}:sample_fmt={fmt}:{layout_arg}",
            rate = frame.rate(),
            fmt = frame.format().name(),
        );
        let mut graph = filter::Graph::new();
        let abuffer = filter::find("abuffer").ok_or(ff::Error::FilterNotFound)?;
        let sink = filter::find("abuffersink").ok_or(ff::Error::FilterNotFound)?;
        graph.add(&abuffer, "in", &args)?;
        graph.add(&sink, "out", "")?;
        let mut spec = String::new();
        let mut speed = self.speed.clamp(0.1, 4.0);
        while (speed - 1.0).abs() > 1e-6 {
            let step = speed.clamp(0.5, 2.0);
            let _ = write!(spec, "atempo={step},");
            speed /= step;
        }
        let layout = ff::ChannelLayout::default(i32::from(self.channels));
        let _ = write!(
            spec,
            "aformat=sample_fmts={}:sample_rates={}:channel_layouts=0x{:x}",
            Sample::F32(SampleType::Packed).name(),
            self.rate,
            layout.bits(),
        );
        graph.output("in", 0)?.input("out", 0)?.parse(&spec)?;
        graph.validate()?;
        Ok(graph)
    }
}
