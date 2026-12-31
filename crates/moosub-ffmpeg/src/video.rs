//! Video decoding with frame-accurate seeks, shared by the analysis
//! source and the player's thread.
//!
//! A seek goes to the keyframe at or before the target (from the packet
//! index) and decodes forward to the target's timestamp, as ffms2 does;
//! a target just ahead of the decoder, with no keyframe in between, is
//! decoded on to without seeking. A seek that lands past its target
//! (open-GOP leading frames that need an earlier keyframe) backs off one
//! more keyframe and tries again.

use std::path::Path;
use std::sync::Arc;

use ff::codec::{self, decoder};
use ff::format::Pixel;
use ff::format::context::Input;
use ff::software::scaling;
use ff::util::error::EAGAIN;
use ff::{color, frame};
use ffmpeg_next as ff;
use moosub_core::media::backend::Frame;
use moosub_core::media::video_frame::{ColorInfo, FrameLayout, FramePool, Matrix, VideoFrame};

use crate::demux;
use crate::index::{READ_ERRORS, VideoIndex, ms_to_pts, pts_to_us};

/// How often a seek that landed past its target backs off a keyframe.
const RETRIES: usize = 3;
/// Packets this long before a seek's target may skip decoding when no
/// other frame refers to them. Kept well clear of the target, since
/// frame threads pick the setting up late.
const SKIP_MARGIN_MS: i64 = 1000;

/// How a [`VideoDecoder`] decodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decode {
    /// Exact pictures on the calling thread, one frame at a time: frames
    /// asked for out of order (screenshots, the analysis source).
    Exact,
    /// Exact pictures on as many frame threads as the codec likes:
    /// playback.
    Playback,
    /// Rough pictures for something drawn a few pixels small (the video
    /// band): the loop filter (deblocking, and SAO in HEVC) is skipped,
    /// which saves a tenth of an HEVC decode and changes a thumbnail by
    /// well under one level, and two frame threads decode ahead.
    Preview,
}

impl Decode {
    /// Frame threads to decode on (0 for as many as the codec likes),
    /// or `None` to decode on the calling thread.
    const fn frame_threads(self) -> Option<usize> {
        match self {
            Self::Exact => None,
            Self::Playback => Some(0),
            Self::Preview => Some(PREVIEW_THREADS),
        }
    }

    /// The scaler [`RgbConverter`] resizes with.
    pub(crate) const fn scaling(self) -> scaling::Flags {
        match self {
            // bicubic, as ffms2 is asked to
            Self::Exact | Self::Playback => scaling::Flags::BICUBIC,
            // averaging whole areas: at a band's size as smooth as
            // bicubic (a level or two from it) and cheaper
            Self::Preview => scaling::Flags::AREA,
        }
    }
}

/// Frame threads of a [`Decode::Preview`] decoder: about 1.6 times the
/// frames a second of one thread for the same CPU time a frame; more
/// threads cost more CPU time than they save in waiting.
const PREVIEW_THREADS: usize = 2;

/// A decoder of one file's video stream, positioned by frame timestamps.
pub(crate) struct VideoDecoder {
    input: Input,
    decoder: decoder::Video,
    index: Arc<VideoIndex>,
    packet: ff::Packet,
    decoded: frame::Video,
    /// The timestamp of the frame in `decoded`, if it holds one.
    last_pts: Option<i64>,
    /// Packets before this skip decoding when unreferenced.
    skip_before: Option<i64>,
    demux_done: bool,
    ended: bool,
}

impl VideoDecoder {
    /// Open `path`'s video stream for `index`, decoding as `decode` says.
    pub(crate) fn open(
        path: &Path,
        index: Arc<VideoIndex>,
        decode: Decode,
    ) -> Result<Self, ff::Error> {
        let input = ff::format::input(path)?;
        let stream = input
            .stream(index.stream)
            .ok_or(ff::Error::StreamNotFound)?;
        let mut context = codec::context::Context::from_parameters(stream.parameters())?;
        if let Some(count) = decode.frame_threads() {
            let mut threading = codec::threading::Config::kind(codec::threading::Type::Frame);
            threading.count = count;
            context.set_threading(threading);
        }
        let mut decoder = context.decoder().video()?;
        if decode == Decode::Preview {
            decoder.skip_loop_filter(ff::Discard::All);
        }
        Ok(Self {
            input,
            decoder,
            index,
            packet: ff::Packet::empty(),
            decoded: frame::Video::empty(),
            last_pts: None,
            skip_before: None,
            demux_done: false,
            ended: false,
        })
    }

    pub(crate) fn index(&self) -> &VideoIndex {
        &self.index
    }

    /// The frame last decoded.
    pub(crate) fn frame(&self) -> &frame::Video {
        &self.decoded
    }

    pub(crate) fn last_pts(&self) -> Option<i64> {
        self.last_pts
    }

    /// Decode the next frame in presentation order; `false` at the end.
    pub(crate) fn next_frame(&mut self) -> Result<bool, ff::Error> {
        loop {
            match self.decoder.receive_frame(&mut self.decoded) {
                Ok(()) => {
                    self.last_pts = self.decoded.timestamp();
                    return Ok(true);
                }
                Err(ff::Error::Eof) => {
                    self.ended = true;
                    self.last_pts = None;
                    return Ok(false);
                }
                Err(ff::Error::Other { errno: EAGAIN }) => {}
                // a frame that failed to decode: ffms2 goes on past it
                Err(_) if !self.demux_done => {}
                Err(error) => return Err(error),
            }
            self.feed()?;
        }
    }

    /// Send the decoder the next packet of the stream, or the end.
    fn feed(&mut self) -> Result<(), ff::Error> {
        let mut errors = 0;
        loop {
            match demux::next_packet(&mut self.packet, &mut self.input) {
                Ok(()) => {}
                Err(ff::Error::Eof) => break,
                Err(_) if errors < READ_ERRORS => {
                    errors += 1;
                    continue;
                }
                Err(_) => break,
            }
            if self.packet.stream() != self.index.stream {
                continue;
            }
            let skip = self
                .skip_before
                .zip(self.packet.pts())
                .is_some_and(|(before, pts)| pts < before);
            self.decoder.skip_frame(if skip {
                ff::Discard::NonReference
            } else {
                ff::Discard::Default
            });
            // a packet the decoder refuses is dropped, as ffms2 does
            let _ = self.decoder.send_packet(&self.packet);
            return Ok(());
        }
        self.demux_done = true;
        self.decoder.send_eof()
    }

    /// Decode the frame whose timestamp is `target`, or the first after
    /// it when there is none; `false` when the stream ends first.
    pub(crate) fn seek(&mut self, target: i64) -> Result<bool, ff::Error> {
        self.seek_until(target, &|| false)
    }

    /// As [`seek`](Self::seek), giving up with [`ff::Error::Exit`] (as
    /// an interrupted ffmpeg call does) once `cancelled` says so, checked
    /// between frames.
    pub(crate) fn seek_until(
        &mut self,
        target: i64,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<bool, ff::Error> {
        if self.last_pts == Some(target) {
            return Ok(true);
        }
        let key = self.index.keyframe_at_or_before(target, 0);
        let forward = !self.ended
            && self
                .last_pts
                .is_some_and(|last| last < target && key.is_none_or(|key| key <= last));
        let margin = ms_to_pts(SKIP_MARGIN_MS, self.index.time_base);
        self.skip_before = Some(target.saturating_sub(margin));
        let found = self.decode_to(target, forward, cancelled);
        self.skip_before = None;
        found
    }

    fn decode_to(
        &mut self,
        target: i64,
        forward: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<bool, ff::Error> {
        let mut back = 0;
        let mut jumped = !forward;
        if jumped {
            self.seek_demuxer(self.index.keyframe_at_or_before(target, 0), target)?;
        }
        loop {
            let mut first = jumped;
            loop {
                if cancelled() {
                    return Err(ff::Error::Exit);
                }
                if !self.next_frame()? {
                    return Ok(false);
                }
                let Some(pts) = self.last_pts else {
                    first = false;
                    continue;
                };
                if pts < target {
                    first = false;
                    continue;
                }
                let earlier = self.index.keyframe_at_or_before(target, back + 1);
                let can_back_off = earlier < self.index.keyframe_at_or_before(target, back);
                if pts > target && first && back < RETRIES && can_back_off {
                    back += 1;
                    break;
                }
                return Ok(true);
            }
            self.seek_demuxer(self.index.keyframe_at_or_before(target, back), target)?;
            jumped = true;
        }
    }

    /// Seek the demuxer to the keyframe `key` (or `target` without one)
    /// and drop what the decoder holds.
    fn seek_demuxer(&mut self, key: Option<i64>, target: i64) -> Result<(), ff::Error> {
        let ts = pts_to_us(key.unwrap_or(target), self.index.time_base);
        if self.input.seek(ts, ..ts).is_err() {
            self.input.seek(ts, ..)?;
        }
        self.decoder.flush();
        self.last_pts = None;
        self.demux_done = false;
        self.ended = false;
        Ok(())
    }
}

/// Turns decoded frames into packed RGB24 for analysis, keeping its
/// scaler and picture between frames.
pub(crate) struct RgbConverter {
    flags: scaling::Flags,
    /// The scaler and the source format and size it was made for.
    scaler: Option<(Pixel, u32, u32, scaling::Context)>,
    out: frame::Video,
}

impl RgbConverter {
    /// A converter that resizes with `flags`.
    pub(crate) fn new(flags: scaling::Flags) -> Self {
        Self {
            flags,
            scaler: None,
            out: frame::Video::empty(),
        }
    }

    /// `src` as RGB24 at `size` (its own size for `None`).
    pub(crate) fn convert(
        &mut self,
        src: &frame::Video,
        size: Option<(u32, u32)>,
    ) -> Result<Frame<'_>, ff::Error> {
        let (width, height) = size.unwrap_or((src.width(), src.height()));
        let fits = |scaler: &(Pixel, u32, u32, scaling::Context)| {
            let (format, w, h, context) = scaler;
            (*format, *w, *h) == (src.format(), src.width(), src.height())
                && (context.output().width, context.output().height) == (width, height)
        };
        let scaler = match &mut self.scaler {
            Some(scaler) if fits(scaler) => scaler,
            slot => {
                let context = scaling::Context::get(
                    src.format(),
                    src.width(),
                    src.height(),
                    Pixel::RGB24,
                    width,
                    height,
                    self.flags,
                )?;
                self.out = frame::Video::empty();
                slot.insert((src.format(), src.width(), src.height(), context))
            }
        };
        scaler.3.run(src, &mut self.out)?;
        Ok(Frame {
            width,
            height,
            stride: self.out.stride(0),
            data: self.out.data(0),
        })
    }
}

/// Bits per sample of a planar YUV format the shader takes as decoded.
fn planar_bits(format: Pixel) -> Option<u8> {
    match format {
        Pixel::YUV420P
        | Pixel::YUVJ420P
        | Pixel::YUV422P
        | Pixel::YUVJ422P
        | Pixel::YUV444P
        | Pixel::YUVJ444P => Some(8),
        Pixel::YUV420P10LE | Pixel::YUV422P10LE | Pixel::YUV444P10LE => Some(10),
        Pixel::YUV420P12LE | Pixel::YUV422P12LE | Pixel::YUV444P12LE => Some(12),
        _ => None,
    }
}

/// How to turn `frame`'s samples into colour; untagged video gets mpv's
/// guess (HD sizes BT.709, SD BT.601).
fn color_info(frame: &frame::Video) -> ColorInfo {
    let full_range = match frame.color_range() {
        color::Range::JPEG => true,
        color::Range::MPEG => false,
        color::Range::Unspecified => matches!(
            frame.format(),
            Pixel::YUVJ420P | Pixel::YUVJ422P | Pixel::YUVJ444P
        ),
    };
    let (matrix, guessed_matrix) = match frame.color_space() {
        color::Space::BT709 => (Matrix::Bt709, false),
        color::Space::BT470BG | color::Space::SMPTE170M => (Matrix::Bt601, false),
        color::Space::BT2020NCL | color::Space::BT2020CL => (Matrix::Bt2020, false),
        _ if frame.width() >= 1280 || frame.height() > 576 => (Matrix::Bt709, true),
        _ => (Matrix::Bt601, true),
    };
    ColorInfo {
        matrix,
        full_range,
        guessed_matrix,
    }
}

/// Copies decoded frames into a [`FramePool`]'s buffers for playback,
/// converting formats the shader does not take to 8-bit 4:2:0 first.
pub(crate) struct PlaybackConverter {
    scaler: Option<(Pixel, u32, u32, scaling::Context)>,
    converted: frame::Video,
}

impl PlaybackConverter {
    pub(crate) fn new() -> Self {
        Self {
            scaler: None,
            converted: frame::Video::empty(),
        }
    }

    /// `src` as a pooled frame at `pts_ms` of `generation`.
    pub(crate) fn convert(
        &mut self,
        src: &frame::Video,
        pool: &FramePool,
        pts_ms: i64,
        generation: u64,
    ) -> Result<Arc<VideoFrame>, ff::Error> {
        let color = color_info(src);
        let (src, bits) = match planar_bits(src.format()) {
            Some(bits) => (src, bits),
            None => (self.scale_to_yuv420(src)?, 8),
        };
        let descriptor = src.format().descriptor();
        let chroma_shift = descriptor.map_or((1, 1), |d| (d.log2_chroma_w(), d.log2_chroma_h()));
        let layout = FrameLayout {
            width: src.width(),
            height: src.height(),
            bits,
            chroma_shift,
        };
        let mut frame = pool.frame(layout, color, pts_ms, generation);
        for (index, plane) in frame.planes.iter_mut().enumerate() {
            let row = plane.stride;
            let (from, stride) = (src.data(index), src.stride(index));
            for (y, dst) in plane.data.chunks_exact_mut(row).enumerate() {
                dst.copy_from_slice(&from[y * stride..y * stride + row]);
            }
        }
        Ok(Arc::new(frame))
    }

    fn scale_to_yuv420(&mut self, src: &frame::Video) -> Result<&frame::Video, ff::Error> {
        let key = (src.format(), src.width(), src.height());
        let scaler = match &mut self.scaler {
            Some(scaler) if (scaler.0, scaler.1, scaler.2) == key => scaler,
            slot => {
                let context = scaling::Context::get(
                    src.format(),
                    src.width(),
                    src.height(),
                    Pixel::YUV420P,
                    src.width(),
                    src.height(),
                    scaling::Flags::BILINEAR,
                )?;
                self.converted = frame::Video::empty();
                slot.insert((key.0, key.1, key.2, context))
            }
        };
        scaler.3.run(src, &mut self.converted)?;
        Ok(&self.converted)
    }
}
