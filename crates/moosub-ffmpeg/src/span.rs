//! Spans of raw frames for scripts (`moosub.video_frames`): port of
//! `bubblesub2/media/video_frames.py`'s `_decode`.
//!
//! Python runs the ffmpeg CLI with `-copyts -ss START -to END` and
//! `-vf crop=…,scale=W:H:flags=fast_bilinear:in_color_matrix=M:in_range=tv,format=rgb24`.
//! This decodes in process with the same libraries: the same seek (the
//! keyframe at or before the start), then the same filters through
//! libavfilter, so swscale gets the same flags and the pixels come out
//! byte for byte as Python's.

use std::path::Path;

use ff::codec;
use ff::format::Pixel;
use ff::util::error::EAGAIN;
use ff::{filter, frame, media};
use ffmpeg_next as ff;
use moosub_core::media::span_frames::{Span, SpanDecoder, SpanRequest};

use crate::demux;
use crate::index::READ_ERRORS;
use crate::source::init;

/// Packets this long before the start skip decoding when no other
/// frame refers to them (as `video.rs` does for seeks).
const SKIP_MARGIN_MS: i64 = 1000;

/// Decodes spans with ffmpeg.
#[derive(Debug, Default, Clone, Copy)]
pub struct FfmpegSpans;

impl SpanDecoder for FfmpegSpans {
    fn decode(&self, request: &SpanRequest, stop: &dyn Fn() -> bool) -> Result<Span, String> {
        init().map_err(|e| e.to_string())?;
        let path = &request.video;
        decode(path, request, stop).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// Why a decode ended early.
enum Failure {
    Ffmpeg(ff::Error),
    Stopped,
    NoVideo,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ffmpeg(error) => write!(f, "{error}"),
            Self::Stopped => f.write_str("out of time decoding frames"),
            Self::NoVideo => f.write_str("no video stream"),
        }
    }
}

impl From<ff::Error> for Failure {
    fn from(error: ff::Error) -> Self {
        Self::Ffmpeg(error)
    }
}

/// The frames of the decode so far, and the filters they go through
/// once the first one says what they are.
struct Collected {
    graph: Option<filter::Graph>,
    filtered: frame::Video,
    times: Vec<i64>,
    pixels: Vec<u8>,
    size: Option<(usize, usize)>,
    time_base: ff::Rational,
}

fn decode(path: &Path, request: &SpanRequest, stop: &dyn Fn() -> bool) -> Result<Span, Failure> {
    let mut input = ff::format::input(path)?;
    let (index, time_base, parameters) = {
        let stream = input
            .streams()
            .best(media::Type::Video)
            .ok_or(Failure::NoVideo)?;
        (stream.index(), stream.time_base(), stream.parameters())
    };
    let mut context = codec::context::Context::from_parameters(parameters)?;
    let mut threading = codec::threading::Config::kind(codec::threading::Type::Frame);
    threading.count = 0;
    context.set_threading(threading);
    let mut decoder = context.decoder().video()?;
    // ms to the stream's timestamps and back, as Python reads showinfo's
    // pts_time (seconds) and rounds it to ms
    let (num, den) = (
        i64::from(time_base.numerator()),
        i64::from(time_base.denominator()),
    );
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "timestamps stay far below 2^52"
    )]
    let to_ms = |pts: i64| ((pts * num * 1000) as f64 / den as f64).round() as i64;
    let skip_before = (request.start - SKIP_MARGIN_MS) * den / (num * 1000).max(1);

    let at = request.start * 1000;
    if input.seek(at, ..at).is_err() {
        input.seek(at, ..)?;
    }
    let mut collected = Collected {
        graph: None,
        filtered: frame::Video::empty(),
        times: Vec::new(),
        pixels: Vec::new(),
        size: request.size.map(|[w, h]| (w as usize, h as usize)),
        time_base,
    };
    let mut packet = ff::Packet::empty();
    let mut picture = frame::Video::empty();
    let mut demuxed = false;
    let mut errors = 0;
    'decoding: loop {
        match decoder.receive_frame(&mut picture) {
            Ok(()) => {
                if stop() {
                    return Err(Failure::Stopped);
                }
                let Some(pts) = picture.timestamp() else {
                    continue;
                };
                let ms = to_ms(pts);
                if ms >= request.end {
                    break;
                }
                if ms >= request.start {
                    collected.add(&picture, ms, request)?;
                }
                continue;
            }
            Err(ff::Error::Eof) => break,
            Err(ff::Error::Other { errno: EAGAIN }) => {}
            // a frame that failed to decode: the CLI goes on past it
            Err(_) if !demuxed => {}
            Err(error) => return Err(error.into()),
        }
        loop {
            match demux::next_packet(&mut packet, &mut input) {
                Ok(()) => {}
                Err(ff::Error::Eof) => {
                    demuxed = true;
                    decoder.send_eof()?;
                    continue 'decoding;
                }
                Err(_) if errors < READ_ERRORS => {
                    errors += 1;
                    continue;
                }
                Err(error) => return Err(error.into()),
            }
            if packet.stream() != index {
                continue;
            }
            let skip = packet.pts().is_some_and(|pts| pts < skip_before);
            decoder.skip_frame(if skip {
                ff::Discard::NonReference
            } else {
                ff::Discard::Default
            });
            // a packet the decoder refuses is dropped, as the CLI does
            let _ = decoder.send_packet(&packet);
            continue 'decoding;
        }
    }
    let (width, height) = collected.size.unwrap_or((0, 0));
    Span::new(collected.times, width, height, collected.pixels)
        .ok_or(Failure::Ffmpeg(ff::Error::InvalidData))
}

impl Collected {
    /// Runs `decoded` (shown at `ms`) through the filters and keeps what
    /// comes out.
    fn add(
        &mut self,
        decoded: &frame::Video,
        ms: i64,
        request: &SpanRequest,
    ) -> Result<(), Failure> {
        if self.graph.is_none() {
            self.graph = Some(graph(decoded, self.time_base, request)?);
        }
        let graph = self.graph.as_mut().expect("made above");
        graph
            .get("in")
            .ok_or(ff::Error::FilterNotFound)?
            .source()
            .add(decoded)?;
        let mut sink = graph.get("out").ok_or(ff::Error::FilterNotFound)?;
        while sink.sink().frame(&mut self.filtered).is_ok() {
            let (width, height) = (
                self.filtered.width() as usize,
                self.filtered.height() as usize,
            );
            let size = *self.size.get_or_insert((width, height));
            if size != (width, height) {
                return Err(ff::Error::InvalidData.into());
            }
            let stride = self.filtered.stride(0);
            let data = self.filtered.data(0);
            self.pixels.reserve(width * height * 3);
            for row in data.chunks(stride).take(height) {
                self.pixels.extend_from_slice(&row[..width * 3]);
            }
            self.times.push(ms);
        }
        Ok(())
    }
}

/// `buffer` → Python's `-vf` chain → `buffersink`, for frames like
/// `first` timed in `time_base`.
fn graph(
    first: &frame::Video,
    time_base: ff::Rational,
    request: &SpanRequest,
) -> Result<filter::Graph, ff::Error> {
    let format = first.format();
    let name = format
        .descriptor()
        .map(ff::util::format::pixel::Descriptor::name)
        .ok_or(ff::Error::InvalidData)?;
    let aspect = first.aspect_ratio();
    let args = format!(
        "video_size={}x{}:pix_fmt={name}:time_base={}/{}:pixel_aspect={}/{}",
        first.width(),
        first.height(),
        time_base.numerator(),
        time_base.denominator(),
        aspect.numerator().max(0),
        aspect.denominator().max(1),
    );
    let mut graph = filter::Graph::new();
    graph.add(
        &filter::find("buffer").ok_or(ff::Error::FilterNotFound)?,
        "in",
        &args,
    )?;
    graph.add(
        &filter::find("buffersink").ok_or(ff::Error::FilterNotFound)?,
        "out",
        "",
    )?;
    graph
        .output("in", 0)?
        .input("out", 0)?
        .parse(&filters(request))?;
    graph.validate()?;
    Ok(graph)
}

/// Python's `-vf`, less its `showinfo`.
fn filters(request: &SpanRequest) -> String {
    let mut chain = String::new();
    if let Some([x, y, width, height]) = request.crop {
        chain = format!("crop={width}:{height}:{x}:{y},");
    }
    // without a size, the CLI's own default flags
    let scale = request.size.map_or_else(
        || "scale=flags=bicubic:".to_owned(),
        |[width, height]| format!("scale={width}:{height}:flags=fast_bilinear:"),
    );
    format!(
        "{chain}{scale}in_color_matrix={}:in_range=tv,format={}",
        request.matrix,
        Pixel::RGB24.descriptor().map_or("rgb24", |d| d.name()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filters_are_pythons() {
        let mut request = SpanRequest {
            video: "v.mkv".into(),
            start: 0,
            end: 1000,
            crop: Some([10, 20, 300, 200]),
            size: Some([480, 270]),
            matrix: "bt709",
        };
        assert_eq!(
            filters(&request),
            "crop=300:200:10:20,scale=480:270:flags=fast_bilinear:\
             in_color_matrix=bt709:in_range=tv,format=rgb24"
        );
        request.crop = None;
        request.size = None;
        assert_eq!(
            filters(&request),
            "scale=flags=bicubic:in_color_matrix=bt709:in_range=tv,format=rgb24"
        );
    }
}
