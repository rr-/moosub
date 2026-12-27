//! Audio decoding for analysis: one stream's samples by sample frame
//! number, downmixed to mono `f32` the way
//! `Ffms2AudioMetadataLoader._load_mono_f32` does (the mean of the
//! channels).
//!
//! Sample frame 0 is the stream's first, as in ffms2. Samples keep the
//! scale of the decoder's own format, as ffms2 handed them to Python:
//! float codecs (AAC, Opus, MP3) give -1 to 1, integer PCM and FLAC give
//! their integer values (to 32767 for 16 bits). The spectrogram takes
//! `ln_1p` of its magnitudes before it normalises them, which does not
//! ignore scale, so scaling integer PCM to -1..1 would change its image.

use std::ops::Range;
use std::path::Path;

use ff::codec::{self, decoder};
use ff::format::Sample;
use ff::format::context::Input;
use ff::util::error::EAGAIN;
use ff::{Rational, frame};
use ffmpeg_next as ff;

use crate::demux;
use crate::index::{AudioSpan, pts_to_us};

/// A request starting this many sample frames past the decoder's
/// position decodes on to it instead of seeking (two seconds at 48 kHz).
const DECODE_ON: u64 = 96_000;
/// Seek this far before a request, so a codec that needs to warm up
/// (AAC's priming) has decoded its way in by the first sample used.
const PREROLL_SECONDS: f64 = 0.25;

/// A decoder of one audio stream, positioned by sample frame.
pub(crate) struct AudioDecoder {
    input: Input,
    decoder: decoder::Audio,
    span: AudioSpan,
    rate: u32,
    packet: ff::Packet,
    frame: frame::Audio,
    /// The last frame's samples, mono, and the sample frame they start
    /// at; `None` until the first frame after a seek.
    mono: Vec<f32>,
    mono_start: Option<u64>,
    demux_done: bool,
    ended: bool,
}

impl AudioDecoder {
    pub(crate) fn open(path: &Path, span: AudioSpan) -> Result<Self, ff::Error> {
        let input = ff::format::input(path)?;
        let stream = input.stream(span.stream).ok_or(ff::Error::StreamNotFound)?;
        let context = codec::context::Context::from_parameters(stream.parameters())?;
        let decoder = context.decoder().audio()?;
        let rate = decoder.rate();
        Ok(Self {
            input,
            decoder,
            span,
            rate,
            packet: ff::Packet::empty(),
            frame: frame::Audio::empty(),
            mono: Vec::new(),
            mono_start: None,
            demux_done: false,
            ended: false,
        })
    }

    /// Append sample frames `range` as mono to `out`; fewer when the
    /// stream ends first.
    pub(crate) fn read(&mut self, range: Range<u64>, out: &mut Vec<f32>) -> Result<(), ff::Error> {
        if range.is_empty() {
            return Ok(());
        }
        let near = self
            .mono_start
            .is_some_and(|start| start <= range.start && range.start <= start + DECODE_ON);
        if !near || self.ended {
            self.seek(range.start)?;
        }
        loop {
            if let Some(start) = self.mono_start {
                let end = start + self.mono.len() as u64;
                let (from, to) = (range.start.max(start), range.end.min(end));
                if from < to {
                    let at = |sample: u64| usize::try_from(sample - start).unwrap_or(usize::MAX);
                    out.extend_from_slice(&self.mono[at(from)..at(to)]);
                }
                if end >= range.end {
                    return Ok(());
                }
            }
            if !self.decode_frame()? {
                return Ok(());
            }
        }
    }

    fn seek(&mut self, sample: u64) -> Result<(), ff::Error> {
        #[expect(
            clippy::cast_precision_loss,
            reason = "sample frame numbers are far below 2^52"
        )]
        let seconds = sample as f64 / f64::from(self.rate.max(1)) - PREROLL_SECONDS;
        let tb = self.span.time_base;
        #[expect(clippy::cast_possible_truncation, reason = "a time in ticks fits i64")]
        let offset = (seconds * f64::from(tb.denominator()) / f64::from(tb.numerator().max(1)))
            .floor() as i64;
        let ts = pts_to_us(self.span.first_pts.saturating_add(offset.max(0)), tb);
        if self.input.seek(ts, ..ts).is_err() {
            self.input.seek(ts, ..)?;
        }
        self.decoder.flush();
        self.mono.clear();
        self.mono_start = None;
        self.demux_done = false;
        self.ended = false;
        Ok(())
    }

    /// Decode the next frame into `mono`; `false` at the end.
    fn decode_frame(&mut self) -> Result<bool, ff::Error> {
        loop {
            match self.decoder.receive_frame(&mut self.frame) {
                Ok(()) => {
                    let start = match (self.mono_start, self.frame.timestamp()) {
                        (Some(start), _) => start + self.mono.len() as u64,
                        (None, Some(pts)) => sample_at(pts, self.span, self.rate),
                        (None, None) => 0,
                    };
                    self.mono.clear();
                    self.mono_start = Some(start);
                    self.mix_down()?;
                    return Ok(true);
                }
                Err(ff::Error::Eof) => {
                    self.ended = true;
                    return Ok(false);
                }
                Err(ff::Error::Other { errno: EAGAIN }) => {}
                Err(_) if !self.demux_done => {}
                Err(error) => return Err(error),
            }
            self.feed()?;
        }
    }

    fn feed(&mut self) -> Result<(), ff::Error> {
        loop {
            match demux::next_packet(&mut self.packet, &mut self.input) {
                Ok(()) if self.packet.stream() == self.span.stream => {
                    let _ = self.decoder.send_packet(&self.packet);
                    return Ok(());
                }
                Ok(()) => {}
                Err(_) => break,
            }
        }
        self.demux_done = true;
        self.decoder.send_eof()
    }

    /// `frame`'s samples, each frame the mean of its channels, into `mono`,
    /// at the scale of the codec's sample format (see the module doc).
    fn mix_down(&mut self) -> Result<(), ff::Error> {
        let frame = &self.frame;
        let mono = &mut self.mono;
        match frame.format() {
            Sample::F32(_) => mix(frame, mono, |s: f32| s),
            #[expect(clippy::cast_possible_truncation, reason = "audio in f32")]
            Sample::F64(_) => mix(frame, mono, |s: f64| s as f32),
            Sample::I16(_) => mix(frame, mono, |s: i16| f32::from(s)),
            #[expect(clippy::cast_precision_loss, reason = "audio in f32")]
            Sample::I32(_) => mix(frame, mono, |s: i32| s as f32),
            // unsigned, as numpy took ffms2's u8 samples
            Sample::U8(_) => mix(frame, mono, |s: u8| f32::from(s)),
            // ffmpeg's decoders put out only the formats above
            Sample::I64(_) | Sample::None => return Err(ff::Error::PatchWelcome),
        }
        Ok(())
    }
}

/// Append `frame`'s sample frames to `mono`, each the mean of its
/// channels converted by `convert`.
fn mix<T: frame::audio::Sample + Copy>(
    frame: &frame::Audio,
    mono: &mut Vec<f32>,
    convert: impl Fn(T) -> f32,
) {
    let channels = usize::from(frame.channels().max(1));
    let samples = frame.samples();
    #[expect(clippy::cast_precision_loss, reason = "a channel count")]
    let scale = 1.0 / channels as f32;
    if frame.is_packed() {
        let data = frame.plane::<T>(0);
        let data = &data[..(samples * channels).min(data.len())];
        mono.extend(
            data.chunks_exact(channels)
                .map(|chunk| chunk.iter().map(|&s| convert(s)).sum::<f32>() * scale),
        );
    } else {
        let first = mono.len();
        mono.extend(frame.plane::<T>(0)[..samples].iter().map(|&s| convert(s)));
        for plane in 1..channels.min(frame.planes()) {
            let data = &frame.plane::<T>(plane)[..samples];
            for (sum, &sample) in mono[first..].iter_mut().zip(data) {
                *sum += convert(sample);
            }
        }
        for sample in &mut mono[first..] {
            *sample *= scale;
        }
    }
}

/// The sample frame at `pts` of `span`'s stream, counted from its first.
fn sample_at(pts: i64, span: AudioSpan, rate: u32) -> u64 {
    let ticks = i128::from(pts.saturating_sub(span.first_pts)).max(0);
    let Rational(num, den) = span.time_base;
    let scaled = ticks * i128::from(num) * i128::from(rate);
    let den = i128::from(den).max(1);
    u64::try_from((scaled + den / 2) / den).unwrap_or(u64::MAX)
}

/// How many sample frames `span` holds at `rate`, from its packets.
pub(crate) fn sample_count(span: AudioSpan, rate: u32) -> u64 {
    sample_at(span.end_pts, span, rate)
}
