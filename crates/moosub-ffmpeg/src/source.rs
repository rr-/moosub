//! [`FfmpegBackend`]: the decoding half of the media backend, ffms2's
//! part in Python (`Ffms2VideoMetadataLoader`,
//! `Ffms2AudioMetadataLoader` and the raw frame capture).
//!
//! Opening a file indexes its packets (frame times, keyframes, how far
//! each audio stream runs) and decodes its first frame for the picture's
//! size, as ffms2 does. Decoders open on first use and keep their
//! position, so reading frames or audio windows in order never seeks.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};

use ff::codec;
use ff::media::Type;
use ffmpeg_next as ff;
use moosub_core::media::audio::frame_range;
use moosub_core::media::backend::{
    AudioFormat, AudioTrackInfo, Frame, FrameFormat, MediaBackend, MediaError, MediaSource,
    StreamInfo, VideoInfo,
};
use moosub_core::media::video_frame::{FramePool, VideoFrame};

use crate::audio::{AudioDecoder, sample_count};
use crate::index::{self, AudioSpan, pts_to_ms};
use crate::video::{Decode, PlaybackConverter, RgbConverter, VideoDecoder};

/// ffmpeg's error as the core's.
pub(crate) fn decode_error(error: ff::Error) -> MediaError {
    MediaError::Decode(error.to_string())
}

/// Start ffmpeg once, quiet but for errors.
pub(crate) fn init() -> Result<(), MediaError> {
    static INIT: Once = Once::new();
    let mut result = Ok(());
    INIT.call_once(|| {
        result = ff::init().map_err(|error| MediaError::Unavailable(error.to_string()));
        ff::util::log::set_level(ff::util::log::Level::Error);
    });
    result
}

/// Opens files with ffmpeg.
#[derive(Debug, Default, Clone, Copy)]
pub struct FfmpegBackend;

impl MediaBackend for FfmpegBackend {
    type Source = FfmpegSource;

    fn open(&self, path: &Path) -> Result<FfmpegSource, MediaError> {
        FfmpegSource::open(path)
    }
}

/// An open media file.
pub struct FfmpegSource {
    path: PathBuf,
    info: StreamInfo,
    spans: Vec<AudioSpan>,
    formats: Vec<AudioFormat>,
    video: Option<VideoDecoder>,
    rgb: RgbConverter,
    playback: PlaybackConverter,
    audio: Vec<Option<AudioDecoder>>,
}

impl std::fmt::Debug for FfmpegSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FfmpegSource")
            .field("path", &self.path)
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

/// A source opened but not yet usable: everything [`FfmpegSource`]
/// holds but its converters, which ffmpeg ties to a thread. It is
/// [`Send`], so the slow part of opening (the index, the decoders) can
/// run on a worker; [`OpenedSource::finish`] makes the source where it
/// will be used.
pub struct OpenedSource {
    path: PathBuf,
    info: StreamInfo,
    spans: Vec<AudioSpan>,
    formats: Vec<AudioFormat>,
    video: Option<VideoDecoder>,
    decode: Decode,
    audio: Vec<Option<AudioDecoder>>,
}

impl std::fmt::Debug for OpenedSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenedSource")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl OpenedSource {
    /// The source, with its converters.
    #[must_use]
    pub fn finish(self) -> FfmpegSource {
        FfmpegSource {
            path: self.path,
            info: self.info,
            spans: self.spans,
            formats: self.formats,
            video: self.video,
            rgb: RgbConverter::new(self.decode.scaling()),
            playback: PlaybackConverter::new(),
            audio: self.audio,
        }
    }
}

impl FfmpegSource {
    pub fn open(path: &Path) -> Result<Self, MediaError> {
        Self::open_parts(path).map(OpenedSource::finish)
    }

    /// Opens `path` for pictures drawn a few pixels small (the video
    /// band), which [`frame`](MediaSource::frame) decodes and scales
    /// faster but not exactly: within a level or two of [`Self::open`]'s
    /// at that size. [`video_frame`](Self::video_frame) comes from the
    /// rougher decode too: anything shown at full size wants
    /// [`Self::open`].
    pub fn open_preview(path: &Path) -> Result<Self, MediaError> {
        Self::open_with(path, Decode::Preview).map(OpenedSource::finish)
    }

    /// Opens `path` as far as a thread can carry it: see [`OpenedSource`].
    pub fn open_parts(path: &Path) -> Result<OpenedSource, MediaError> {
        Self::open_with(path, Decode::Exact)
    }

    fn open_with(path: &Path, decode: Decode) -> Result<OpenedSource, MediaError> {
        if !path.exists() {
            return Err(MediaError::NotFound(path.display().to_string()));
        }
        init()?;
        let mut input = ff::format::input(path).map_err(decode_error)?;
        let tracks = audio_tracks(&input);
        let mut formats = Vec::new();
        for stream in input
            .streams()
            .filter(|s| s.parameters().medium() == Type::Audio)
        {
            let decoder = codec::context::Context::from_parameters(stream.parameters())
                .and_then(|context| context.decoder().audio())
                .map_err(decode_error)?;
            formats.push(AudioFormat {
                sample_rate: decoder.rate(),
                channel_count: u32::from(decoder.channels()),
                ..AudioFormat::default()
            });
        }
        let duration_ms = (input.duration() > 0).then(|| input.duration() / 1000);
        let index = index::shared(path, || false, || index::build(&mut input, || false))
            .map_err(decode_error)?;
        drop(input);
        for (format, span) in formats.iter_mut().zip(&index.audio) {
            format.sample_count = sample_count(*span, format.sample_rate);
            format.min_time_ms = pts_to_ms(span.first_pts, span.time_base);
            format.max_time_ms = pts_to_ms(span.end_pts, span.time_base);
        }
        let video_index = index.video;
        let mut video = None;
        let mut video_info = None;
        if let Some(video_index) = &video_index {
            let mut decoder =
                VideoDecoder::open(path, Arc::clone(video_index), decode).map_err(decode_error)?;
            video_info = Some(video_info_of(&mut decoder, path)?);
            video = Some(decoder);
        }
        let duration_ms = duration_ms.unwrap_or_else(|| {
            let video_end = video_index
                .as_ref()
                .and_then(|v| v.timecodes_ms.last().copied());
            let audio_end = formats.iter().map(|f| f.max_time_ms).max();
            video_end.max(audio_end).unwrap_or(0)
        });
        let audio = formats.iter().map(|_| None).collect();
        Ok(OpenedSource {
            path: path.to_owned(),
            info: StreamInfo {
                video: video_info,
                audio: tracks,
                duration_ms,
            },
            spans: index.audio,
            formats,
            video,
            decode,
            audio,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Video frame `index` as a pooled playback picture (its planes as
    /// decoded), for a raw screenshot or a back-step cache.
    pub fn video_frame(
        &mut self,
        index: usize,
        pool: &FramePool,
    ) -> Result<Arc<VideoFrame>, MediaError> {
        let video = seek_frame(&mut self.video, index)?;
        let pts_ms = video
            .last_pts()
            .map_or(0, |pts| pts_to_ms(pts, video.index().time_base));
        self.playback
            .convert(video.frame(), pool, pts_ms, 0)
            .map_err(decode_error)
    }

    fn audio_decoder(&mut self, track: u32) -> Result<&mut AudioDecoder, MediaError> {
        let at = self.track_at(track)?;
        let slot = &mut self.audio[at];
        if slot.is_none() {
            *slot = Some(AudioDecoder::open(&self.path, self.spans[at]).map_err(decode_error)?);
        }
        slot.as_mut()
            .ok_or_else(|| MediaError::Decode("audio decoder".to_owned()))
    }

    fn track_at(&self, track: u32) -> Result<usize, MediaError> {
        let count = self.formats.len();
        usize::try_from(track)
            .ok()
            .and_then(|track| track.checked_sub(1))
            .filter(|&at| at < count)
            .ok_or_else(|| {
                MediaError::Unavailable(format!("No audio track {track} (the file has {count})"))
            })
    }
}

/// `video` decoded to frame `index`.
fn seek_frame(
    video: &mut Option<VideoDecoder>,
    index: usize,
) -> Result<&mut VideoDecoder, MediaError> {
    let video = video
        .as_mut()
        .ok_or_else(|| MediaError::Unavailable("The file has no video".to_owned()))?;
    let pts = *video
        .index()
        .pts
        .get(index)
        .ok_or_else(|| MediaError::Decode(format!("No video frame {index}")))?;
    if !video.seek(pts).map_err(decode_error)? {
        return Err(MediaError::Decode(format!(
            "Video frame {index} could not be decoded"
        )));
    }
    Ok(video)
}

/// The picture's shape from its first decoded frame (after any container
/// crop the decoder applies), at the stream's sample aspect ratio.
fn video_info_of(decoder: &mut VideoDecoder, path: &Path) -> Result<VideoInfo, MediaError> {
    let index = decoder.index();
    let (timecodes_ms, keyframes_ms) = (
        Arc::clone(&index.timecodes_ms),
        Arc::clone(&index.keyframes_ms),
    );
    let first = index.pts.first().copied();
    let (mut width, mut height) = (0, 0);
    if let Some(first) = first
        && decoder.seek(first).map_err(decode_error)?
    {
        (width, height) = (decoder.frame().width(), decoder.frame().height());
    }
    let input = ff::format::input(path).map_err(decode_error)?;
    let sample = input
        .streams()
        .best(Type::Video)
        .and_then(|stream| codec::context::Context::from_parameters(stream.parameters()).ok())
        .and_then(|context| context.decoder().video().ok())
        .map_or(1.0, |video| {
            let sar = video.aspect_ratio();
            if sar.numerator() > 0 && sar.denominator() > 0 {
                f64::from(sar)
            } else {
                1.0
            }
        });
    Ok(VideoInfo {
        timecodes_ms,
        keyframes_ms,
        width,
        height,
        sample_aspect: sample,
    })
}

/// The audio streams, numbered from 1, with codec, language and title.
fn audio_tracks(input: &ff::format::context::Input) -> Vec<AudioTrackInfo> {
    input
        .streams()
        .filter(|s| s.parameters().medium() == Type::Audio)
        .zip(1..)
        .map(|(stream, number)| {
            let metadata = stream.metadata();
            let tag = |key| metadata.get(key).unwrap_or_default().to_owned();
            AudioTrackInfo {
                number,
                codec: stream.parameters().id().name().to_owned(),
                language: tag("language"),
                title: tag("title"),
            }
        })
        .collect()
}

impl MediaSource for FfmpegSource {
    fn info(&self) -> &StreamInfo {
        &self.info
    }

    fn audio_format(&self, track: u32) -> Result<AudioFormat, MediaError> {
        Ok(self.formats[self.track_at(track)?])
    }

    fn decode_audio(
        &mut self,
        track: u32,
        range_ms: Range<i64>,
        out: &mut Vec<f32>,
    ) -> Result<(), MediaError> {
        let format = self.audio_format(track)?;
        let frames = frame_range(&format, range_ms.start, range_ms.end);
        if frames.is_empty() {
            return Ok(());
        }
        self.audio_decoder(track)?
            .read(frames, out)
            .map_err(decode_error)
    }

    fn frame(&mut self, index: usize, format: FrameFormat) -> Result<Frame<'_>, MediaError> {
        let video = seek_frame(&mut self.video, index)?;
        self.rgb
            .convert(video.frame(), format.size)
            .map_err(decode_error)
    }
}

#[cfg(test)]
const _: fn() = || {
    fn send<T: Send>() {}
    send::<OpenedSource>();
};
