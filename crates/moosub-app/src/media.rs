//! The headless editor's media: [`FfmpegVideoLoader`] backs [`VideoLoader`]
//! with moosub-ffmpeg. As Python's session does on every run, it gives the
//! commands the active document's frames, a playhead and its audio (opened
//! on first use), and `:snap` its cuts; `--video` makes a video without
//! frames fatal and finds its scene cuts for the checkers.
//!
//! There is no player: the playhead is where the commands last sought,
//! and playing never starts (Python's headless session has no player to
//! start either). A screenshot decodes the frame under the playhead.
//!
//! A frontend that draws the video band (the GUI) has the loader install
//! it in `Media`, filled from ffmpeg in the background and cached on disk
//! as Python's: its scene cuts reach the checkers as it fills, without
//! the whole-video scan holding up the start.
//!
//! A frontend that plays (the GUI) gives the loader a waker instead: its
//! videos are [`PlayingVideo`]s, with an ffmpeg player made on first use
//! that plays the sound on the default device, as mpv
//! did. The frontend drives it once a turn through `Media::drive`, woken
//! by the player after each event.
//!
//! Each video keeps what the core's preview sync last gave it to show
//! (`show_preview`): the document's subtitles, scripted lines run, and
//! its crop. A playing video hands them to its player, for the GUI to
//! draw over the frame; a screenshot with the subtitles draws them with
//! libass over the frame decoded, cut to the crop, as mpv's `subtitles`
//! screenshot does.
//!
//! Difference from Python: without the band (`--video`), the scene cuts
//! come from decoding the video's thumbnails at once.

use std::cell::{OnceCell, RefCell};
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use moosub_core::document::Document;
use moosub_core::event_hook::Outbox;
use moosub_core::headless::VideoLoader;
use moosub_core::include_snap::CutFinder;
use moosub_core::media::backend::{
    FrameFormat, MediaError, MediaSource, Player, PlayerCommand, PlayerEvent,
};
use moosub_core::media::bin_cache::cache_path;
use moosub_core::media::host::{
    AudioView, Hub, Media, Screenshot, Shown, VideoView, no_warm_ranges,
};
use moosub_core::media::managers::{
    AudioManager, BinManager, DocumentAudio, DocumentVideo, VideoManager, video_entry,
};
use moosub_core::media::playback::{PlaybackTarget, PlayerSession};
use moosub_core::media::preview::Preview;
use moosub_core::media::subtitle_render::{RenderSize, SubtitleRenderer};
use moosub_core::media::video_band::{CACHE_SUFFIX, VideoBand, VideoBandBins};
use moosub_core::media::video_crop::Crop;
use moosub_core::session::{Core, SessionEvent};
use moosub_core::timing::timed;
use moosub_ffmpeg::{
    FfmpegBackend, FfmpegPlayer, FfmpegSource, OpenedSource, PlayerOptions, Waker, audio_devices,
};
use moosub_render::blend::{RgbaTarget, blend_rgba};
use moosub_render::libass::FontSetup;
use moosub_render::renderer::AssRenderer;

use crate::SceneCuts;

/// How often `moosub run --video` says it still waits for a video band.
const BAND_REPORT: Duration = Duration::from_secs(10);
/// The longest it sleeps between looks at the band.
const BAND_POLL: Duration = Duration::from_millis(100);

/// Installs the ffmpeg-backed media and opens the active document's
/// video; says why, as Python does, when it has no frames.
#[derive(Default)]
pub(crate) struct FfmpegVideoLoader {
    /// How the video's scene cuts are found.
    pub(crate) scene_cuts: SceneCuts,
    /// Where the video band's cache is saved, if anywhere.
    pub(crate) cache_dir: Option<PathBuf>,
    /// Wakes the frontend that plays the videos; `None`: nothing plays.
    pub(crate) player: Option<Waker>,
}

impl fmt::Debug for FfmpegVideoLoader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FfmpegVideoLoader")
            .field("scene_cuts", &self.scene_cuts)
            .field("cache_dir", &self.cache_dir)
            .field("player", &self.player.is_some())
            .finish()
    }
}

impl VideoLoader for FfmpegVideoLoader {
    fn load(&mut self, core: &mut Core) -> Result<(), String> {
        match &self.player {
            Some(wake) => {
                let wake = Arc::clone(wake);
                let open = move |path: &Path, _: &Document| PlayingVideo::open(path, &wake);
                core.editor.services.media.install(Box::new(hub(open)));
            }
            None => {
                core.editor
                    .services
                    .media
                    .install(Box::new(hub(|path: &Path, _: &Document| {
                        HeadlessVideo::open(path)
                    })));
            }
        }
        if self.scene_cuts != SceneCuts::Unfound {
            let band = video_band(self.cache_dir.clone());
            core.editor.services.media.install_video_band(band);
        }
        let active = core.documents.active_index();
        core.editor
            .services
            .media
            .follow(SessionEvent::ActiveDocumentChanged(active), &core.documents);
        core.editor.services.cuts = Some(Box::new(CutFinder::new(FfmpegBackend)));
        let media = &core.editor.services.media;
        if media.frame_times().is_empty() || media.host().is_none() {
            let why = media.host().and_then(|host| host.video_error());
            return Err(why.unwrap_or("no video").to_owned());
        }
        if self.scene_cuts == SceneCuts::Wait {
            wait_for_band(&mut core.editor.services.media)?;
        }
        Ok(())
    }
}

/// Drives `media` until its video band is complete, or says why it
/// stopped.
fn wait_for_band(media: &mut Media) -> Result<(), String> {
    let mut report = Instant::now() + BAND_REPORT;
    while let Some(wait) = media.next_wake() {
        thread::sleep(wait.min(BAND_POLL));
        media.drive();
        if Instant::now() >= report {
            let progress = media
                .video_band()
                .and_then(BinManager::active_cache)
                .and_then(|band| {
                    band.cache()
                        .with_store(|store| (store.done(), store.n_bins()))
                });
            match progress {
                Some((done, all)) => {
                    log::info!("still computing the video band: {done}/{all} frames");
                }
                None => log::info!("still opening the video band"),
            }
            report = Instant::now() + BAND_REPORT;
        }
    }
    media.drive();
    let error = media.video_band().and_then(BinManager::error);
    error.map_or(Ok(()), |error| Err(format!("video band: {error}")))
}

/// The video band of each document's video, opened and filled on its
/// worker and saved in `cache_dir`.
fn video_band(cache_dir: Option<PathBuf>) -> BinManager<VideoBand> {
    BinManager::new(video_entry, move |path: &Path, _: &Document| {
        let file = cache_dir
            .as_deref()
            .and_then(|dir| cache_path(dir, path, CACHE_SUFFIX).ok());
        let path = path.to_path_buf();
        VideoBandBins::spawn(move || FfmpegSource::open_preview(&path), file)
            .map(VideoBand::new)
            .map_err(|error| error.to_string())
    })
}

fn hub<V: VideoView + 'static>(
    open_video: impl FnMut(&Path, &Document) -> V + 'static,
) -> Hub<HeadlessAudio, V> {
    let video = VideoManager::new(open_video);
    let audio = AudioManager::new(|path: &Path, document: &Document| {
        HeadlessAudio::new(path, document.audio_track())
    });
    Hub::new(audio, video, |path| {
        FfmpegSource::open(path).map_or_else(|_| Vec::new(), |source| source.info().audio.clone())
    })
    .with_audio_devices(audio_devices)
}

/// `opened` as a video: one with a video stream, or why not, in Python's
/// `VideoSession`'s messages.
fn checked(path: &Path, opened: Result<FfmpegSource, MediaError>) -> Result<FfmpegSource, String> {
    let source = opened.and_then(|source| {
        if source.info().video.is_some() {
            Ok(source)
        } else {
            Err(MediaError::Decode("no video stream".to_owned()))
        }
    });
    source.map_err(|error| match error {
        MediaError::NotFound(_) => format!("Video not found: {}", path.display()),
        MediaError::Unavailable(why) => why,
        MediaError::Decode(why) => format!("Failed to load video metadata: {why}"),
    })
}

/// A video with no player: its frames, and a playhead the commands move.
pub(crate) struct HeadlessVideo {
    source: Result<FfmpegSource, String>,
    /// The worker opening the file, while it is: `source` is an empty
    /// error until it reports.
    opening: Option<mpsc::Receiver<Result<OpenedSource, MediaError>>>,
    position_ms: i64,
    paused: bool,
    /// What to show over the frames, as last given.
    preview: Option<Preview>,
    /// Where the subtitles' fonts are (`PlayerCommand::FontsDir`).
    fonts_dir: Option<Arc<str>>,
}

impl HeadlessVideo {
    fn open(path: &Path) -> Self {
        Self::with(checked(path, FfmpegSource::open(path)), None)
    }

    /// As [`open`](Self::open), but the file opens (and is indexed) on a
    /// worker, which calls `wake` when done; [`poll`](Self::poll) takes
    /// it in.
    fn open_in_background(path: &Path, wake: &Waker) -> Self {
        let (sender, receiver) = mpsc::channel();
        let worker_path = path.to_owned();
        let wake = Arc::clone(wake);
        let spawned = thread::Builder::new()
            .name("video-open".to_owned())
            .spawn(move || {
                let opened = timed(&format!("opening {}", worker_path.display()), || {
                    FfmpegSource::open_parts(&worker_path)
                });
                // gone if the video was closed meanwhile
                let _ = sender.send(opened);
                wake();
            });
        match spawned {
            Ok(_) => Self::with(Err(String::new()), Some(receiver)),
            Err(_) => Self::open(path),
        }
    }

    fn with(
        source: Result<FfmpegSource, String>,
        opening: Option<mpsc::Receiver<Result<OpenedSource, MediaError>>>,
    ) -> Self {
        Self {
            source,
            opening,
            position_ms: 0,
            paused: true,
            preview: None,
            fonts_dir: None,
        }
    }

    /// Takes in what the worker opened, if it is done; whether it just
    /// was.
    fn poll(&mut self, path: &Path) -> bool {
        let Some(opening) = &self.opening else {
            return false;
        };
        let opened = match opening.try_recv() {
            Ok(opened) => opened.map(OpenedSource::finish),
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Err(MediaError::Unavailable(
                "the video's worker stopped".to_owned(),
            )),
        };
        self.source = checked(path, opened);
        self.opening = None;
        true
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
        if self.opening.is_some() {
            return None;
        }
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
            PlayerCommand::FontsDir(dir) => self.fonts_dir = dir,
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

    fn frame_times_shared(&self) -> Arc<[i64]> {
        self.source
            .as_ref()
            .ok()
            .and_then(|source| source.info().video.as_ref())
            .map_or_else(|| Arc::from([]), |video| Arc::clone(&video.timecodes_ms))
    }

    fn keyframes_ms(&self) -> &[i64] {
        self.source
            .as_ref()
            .ok()
            .and_then(|source| source.info().video.as_ref())
            .map_or(&[], |video| &video.keyframes_ms)
    }

    fn position_ms(&self) -> Option<i64> {
        self.source.is_ok().then_some(self.position_ms)
    }

    fn capture(&mut self, with_subs: bool) -> Result<Screenshot, String> {
        let index = self.frame_index();
        let source = self.source.as_mut().map_err(|error| error.clone())?;
        let frame = source
            .frame(index, FrameFormat { size: None })
            .map_err(|error| error.to_string())?;
        let preview = self.preview.as_ref().filter(|_| with_subs);
        let whole = Crop {
            x: 0,
            y: 0,
            width: frame.width,
            height: frame.height,
        };
        let crop = preview
            .and_then(|preview| preview.crop)
            .and_then(|crop| clip_crop(crop, frame.width, frame.height))
            .unwrap_or(whole);
        let (left, row) = (crop.x as usize * 3, crop.width as usize * 3);
        let mut shot = Screenshot {
            width: crop.width,
            height: crop.height,
            rgb: Vec::with_capacity(row * crop.height as usize),
        };
        for y in crop.y..crop.y + crop.height {
            shot.rgb.extend_from_slice(&frame.row(y)[left..left + row]);
        }
        if let Some(preview) = preview {
            let time_ms = self.frame_times_ms().get(index).copied().unwrap_or(0);
            draw_subtitles(
                &mut shot,
                &preview.subtitles,
                time_ms,
                self.fonts_dir.as_deref(),
            )?;
        }
        Ok(shot)
    }

    fn show_preview(&mut self, preview: &Preview) {
        self.preview = Some(preview.clone());
    }

    fn sample_aspect(&self) -> Option<f64> {
        let source = self.source.as_ref().ok()?;
        Some(source.info().video.as_ref()?.sample_aspect)
    }
}

/// `crop` inside a `width` by `height` picture; `None` when nothing of
/// it is.
fn clip_crop(crop: Crop, width: u32, height: u32) -> Option<Crop> {
    let x = crop.x.min(width);
    let y = crop.y.min(height);
    let crop = Crop {
        x,
        y,
        width: crop.width.min(width - x),
        height: crop.height.min(height - y),
    };
    (crop.width > 0 && crop.height > 0).then_some(crop)
}

/// Draws `ass` as at `time_ms` over `shot`, laid out by libass on the
/// picture's own size, with the fonts in `fonts_dir` too.
fn draw_subtitles(
    shot: &mut Screenshot,
    ass: &str,
    time_ms: i64,
    fonts_dir: Option<&str>,
) -> Result<(), String> {
    let (width, height) = (shot.width, shot.height);
    let size = RenderSize {
        frame: (width, height),
        storage: (width, height),
    };
    let fonts = FontSetup::with_dir(fonts_dir.map(Path::new));
    let mut renderer = AssRenderer::new(fonts, size).map_err(|error| error.to_string())?;
    renderer
        .load_track(ass)
        .map_err(|error| format!("Cannot draw the subtitles: {error}"))?;
    let mut rgba: Vec<u8> = shot
        .rgb
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|&[r, g, b]| [r, g, b, u8::MAX])
        .collect();
    let mut target = RgbaTarget {
        data: &mut rgba,
        width,
        height,
        stride: width as usize * 4,
    };
    renderer.render(time_ms, &mut |image| blend_rgba(&mut target, image));
    let pixels = rgba.as_chunks::<4>().0;
    for (out, &[r, g, b, _]) in shot.rgb.as_chunks_mut::<3>().0.iter_mut().zip(pixels) {
        *out = [r, g, b];
    }
    Ok(())
}

/// A video that plays: the headless video's frames and errors, and an
/// ffmpeg player for the playhead, made on the first drive once the
/// video is open (opening the audio device too, as mpv loaded on open).
pub(crate) struct PlayingVideo {
    path: PathBuf,
    still: HeadlessVideo,
    session: PlayerSession<FfmpegPlayer>,
    /// Whether the player has the preview the still has.
    preview_sent: bool,
}

impl PlayingVideo {
    fn open(path: &Path, wake: &Waker) -> Self {
        let still = HeadlessVideo::open_in_background(path, wake);
        let player_path = path.to_owned();
        let wake = Arc::clone(wake);
        // no player until the worker has opened the file
        let session = PlayerSession::new(still.source.is_ok(), move || {
            FfmpegPlayer::spawn_waking(&player_path, PlayerOptions::default(), Arc::clone(&wake))
        });
        Self {
            path: path.to_owned(),
            still,
            session,
            preview_sent: false,
        }
    }

    /// Hands the player the preview, once it has one and a player.
    fn send_preview(&mut self) {
        if self.preview_sent {
            return;
        }
        let (Some(preview), Some(player)) = (&self.still.preview, self.session.player_mut()) else {
            return;
        };
        player.load_subtitles(Arc::clone(&preview.subtitles));
        player.apply(PlayerCommand::VideoCrop(preview.crop));
        self.preview_sent = true;
    }
}

impl DocumentVideo for PlayingVideo {
    fn error(&self) -> Option<&str> {
        self.still.error()
    }

    fn pause(&mut self) {
        // pausing makes no player
        if self.session.has_backend() {
            self.session.apply(PlayerCommand::Paused(true));
        }
    }

    fn stop(&mut self) {
        self.session.stop();
        // the next player starts without it
        self.preview_sent = false;
    }

    fn reload_subtitles(&mut self) {}

    fn set_autobreak(&mut self, _: bool) {}
}

impl PlaybackTarget for PlayingVideo {
    fn is_ready(&self) -> bool {
        self.session.is_ready()
    }

    fn has_backend(&self) -> bool {
        self.session.has_backend()
    }

    fn paused(&self) -> bool {
        self.session.paused()
    }

    fn apply(&mut self, command: PlayerCommand) {
        if let PlayerCommand::FontsDir(dir) = &command {
            self.still.fonts_dir.clone_from(dir);
        }
        self.session.apply(command);
    }

    fn request_pause_at(&mut self, ms: Option<i64>) {
        self.session.request_pause_at(ms);
    }

    fn cancel_pause_at(&mut self) {
        self.session.cancel_pause_at();
    }
}

impl VideoView for PlayingVideo {
    fn frame_times_ms(&self) -> &[i64] {
        self.still.frame_times_ms()
    }

    fn frame_times_shared(&self) -> Arc<[i64]> {
        self.still.frame_times_shared()
    }

    fn keyframes_ms(&self) -> &[i64] {
        self.still.keyframes_ms()
    }

    fn position_ms(&self) -> Option<i64> {
        self.session.position_ms()
    }

    fn capture(&mut self, with_subs: bool) -> Result<Screenshot, String> {
        self.still.position_ms = self.session.position_ms().unwrap_or(0);
        self.still.capture(with_subs)
    }

    fn warm_ranges(&self) -> Arc<[Range<i64>]> {
        self.session
            .player()
            .map_or_else(no_warm_ranges, FfmpegPlayer::warm_ranges)
    }

    fn drive(&mut self, out: &mut Outbox<PlayerEvent>) {
        if self.still.poll(&self.path) {
            self.session.set_ready(self.still.source.is_ok());
            out.push(PlayerEvent::Opened);
        }
        self.session.sync();
        self.send_preview();
        self.session.poll_events(out);
    }

    fn shown(&self) -> Option<Shown<'_>> {
        let player = self.session.player()?;
        Some(Shown {
            frame: player.frame(),
            subtitles: player.subtitles(),
            fonts_dir: player.fonts_dir(),
            crop: player.crop(),
        })
    }

    fn show_preview(&mut self, preview: &Preview) {
        self.still.show_preview(preview);
        self.preview_sent = false;
        self.send_preview();
    }

    fn sample_aspect(&self) -> Option<f64> {
        self.still.sample_aspect()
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
