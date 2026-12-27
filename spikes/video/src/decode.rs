//! Demux and decode on a thread. Video frames go to a shared queue as
//! raw YUV planes; audio is resampled to the device format and pushed to
//! the audio ring. Seeks are frame-accurate: seek to the keyframe at or
//! before the target (from the packet index), then decode forward and
//! drop frames until the target pts.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ff::format::Pixel;
use ff::{ChannelLayout, codec, color, frame, media, software};
use ffmpeg_next as ff;

use crate::audio::AudioShared;

/// Colour handling read from the stream (or guessed when unspecified).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorInfo {
    /// (Kr, Kb) luma coefficients.
    pub kr_kb: (f32, f32),
    pub matrix_name: &'static str,
    pub full_range: bool,
    pub guessed_matrix: bool,
}

pub struct Plane {
    pub data: Vec<u8>,
    pub stride: usize,
    pub width: usize,
    pub height: usize,
}

pub struct VideoFrame {
    pub id: u64,
    pub generation: u64,
    pub pts: f64,
    pub width: u32,
    pub height: u32,
    /// Significant bits per sample (8, 10, 12); 2 bytes/sample above 8.
    pub bits: u8,
    pub planes: [Plane; 3],
    pub color: ColorInfo,
    /// Set on the first frame delivered after a seek.
    pub seek: Option<SeekTiming>,
    /// Decoded just before a seek target, for the back-step cache only.
    pub prefetch: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct SeekTiming {
    /// Command received to the first frame out of the decoder (the
    /// keyframe-accurate landing).
    pub keyframe_ms: f64,
    /// Command received to the exact target frame.
    pub exact_ms: f64,
    /// Frames decoded and dropped between keyframe and target.
    pub dropped: u32,
    pub path: SeekPath,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SeekPath {
    /// The target was already decoded and waiting in the queue.
    Queued,
    /// Decoded forward from the current position, no demuxer seek.
    Forward,
    /// Demuxer seek to a keyframe, then decode to the target.
    Keyframe,
}

pub enum Command {
    Seek { pts: f64, generation: u64 },
}

/// Pts list built by a demux-only pass, used for frame stepping and to
/// pick the keyframe to seek to.
pub struct Index {
    pub frames: Vec<f64>,
    pub keyframes: Vec<f64>,
    pub build_ms: f64,
}

impl Index {
    pub fn frame_at_or_before(&self, pts: f64) -> Option<usize> {
        let i = self.frames.partition_point(|&p| p <= pts + 1e-4);
        i.checked_sub(1)
    }

    fn keyframe_at_or_before(&self, pts: f64, back: usize) -> Option<f64> {
        let i = self.keyframes.partition_point(|&p| p <= pts + 1e-4);
        i.checked_sub(1 + back).map(|i| self.keyframes[i])
    }
}

pub struct Info {
    pub width: u32,
    pub height: u32,
    pub frame_dur: f64,
    pub duration: f64,
    pub codec: String,
    pub pix_fmt: String,
    pub has_audio: bool,
}

pub struct Decoder {
    pub queue: Arc<Mutex<VecDeque<VideoFrame>>>,
    pub index: Arc<OnceLock<Index>>,
    pub info: Info,
    cmds: Sender<Command>,
    _thread: JoinHandle<()>,
}

const QUEUE_FRAMES: usize = 8;
/// Frames before an exact-seek target handed to the UI for stepping back.
pub const PREFETCH: usize = 12;
const AUDIO_AHEAD_SECS: f64 = 1.0;

impl Decoder {
    pub fn open(path: &Path, audio: Option<Arc<AudioShared>>) -> Result<Self, ff::Error> {
        ff::init()?;
        let ictx = ff::format::input(path)?;
        let vstream = ictx
            .streams()
            .best(media::Type::Video)
            .ok_or(ff::Error::StreamNotFound)?;
        let rate = vstream.avg_frame_rate();
        let frame_dur = if rate.numerator() > 0 {
            rate.denominator() as f64 / rate.numerator() as f64
        } else {
            1.0 / 24.0
        };
        let vctx = codec::context::Context::from_parameters(vstream.parameters())?;
        let vdec = vctx.decoder().video()?;
        let info = Info {
            width: vdec.width(),
            height: vdec.height(),
            frame_dur,
            duration: ictx.duration() as f64 / f64::from(ff::ffi::AV_TIME_BASE),
            codec: vdec
                .codec()
                .map(|c| c.name().to_owned())
                .unwrap_or_default(),
            pix_fmt: format!("{:?}", vdec.format()),
            has_audio: ictx.streams().best(media::Type::Audio).is_some(),
        };
        drop(vdec);
        drop(ictx);

        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let index = Arc::new(OnceLock::new());
        let (tx, rx) = channel();
        {
            let path = path.to_owned();
            let index = Arc::clone(&index);
            std::thread::Builder::new()
                .name("index".into())
                .spawn(move || {
                    if let Ok(i) = build_index(&path) {
                        let _ = index.set(i);
                    }
                })
                .expect("spawn index thread");
        }
        let thread = {
            let path = path.to_owned();
            let queue = Arc::clone(&queue);
            let index = Arc::clone(&index);
            std::thread::Builder::new()
                .name("decode".into())
                .spawn(move || {
                    if let Err(e) = run(&path, &queue, &index, audio, &rx, frame_dur) {
                        eprintln!("decode: {e}");
                    }
                })
                .expect("spawn decode thread")
        };
        Ok(Self {
            queue,
            index,
            info,
            cmds: tx,
            _thread: thread,
        })
    }

    pub fn seek(&self, pts: f64, generation: u64) {
        let _ = self.cmds.send(Command::Seek { pts, generation });
    }
}

fn build_index(path: &PathBuf) -> Result<Index, ff::Error> {
    let start = Instant::now();
    let mut ictx = ff::format::input(path)?;
    let stream = ictx
        .streams()
        .best(media::Type::Video)
        .ok_or(ff::Error::StreamNotFound)?;
    let si = stream.index();
    let tb = f64::from(stream.time_base());
    let mut frames = Vec::new();
    let mut keyframes = Vec::new();
    loop {
        // a fresh packet each time: read doesn't unref the old one's buffer
        let mut packet = ff::Packet::empty();
        #[expect(clippy::disallowed_methods, reason = "a spike, without demux")]
        match packet.read(&mut ictx) {
            Ok(()) => {}
            Err(ff::Error::Eof) => break,
            Err(_) => continue,
        }
        if packet.stream() != si {
            continue;
        }
        let Some(pts) = packet.pts().or(packet.dts()) else {
            continue;
        };
        let t = pts as f64 * tb;
        frames.push(t);
        if packet.is_key() {
            keyframes.push(t);
        }
    }
    frames.sort_by(f64::total_cmp);
    keyframes.sort_by(f64::total_cmp);
    Ok(Index {
        frames,
        keyframes,
        build_ms: start.elapsed().as_secs_f64() * 1e3,
    })
}

struct SeekState {
    target: f64,
    started: Instant,
    keyframe_ms: Option<f64>,
    dropped: u32,
    retries: usize,
    path: SeekPath,
}

struct Audio {
    stream: usize,
    tb: f64,
    dec: codec::decoder::Audio,
    resampler: Option<software::resampling::Context>,
    shared: Arc<AudioShared>,
    skip_before: f64,
}

fn run(
    path: &Path,
    queue: &Mutex<VecDeque<VideoFrame>>,
    index: &OnceLock<Index>,
    audio_shared: Option<Arc<AudioShared>>,
    cmds: &Receiver<Command>,
    frame_dur: f64,
) -> Result<(), ff::Error> {
    let mut ictx = ff::format::input(path)?;
    let (vsi, vtb, mut vdec) = {
        let s = ictx
            .streams()
            .best(media::Type::Video)
            .ok_or(ff::Error::StreamNotFound)?;
        let mut ctx = codec::context::Context::from_parameters(s.parameters())?;
        let mut threading = codec::threading::Config::default();
        threading.kind = codec::threading::Type::Frame;
        // MOOSUB_THREADS / MOOSUB_SLICE are for comparing threading setups.
        threading.count = std::env::var("MOOSUB_THREADS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if std::env::var_os("MOOSUB_SLICE").is_some() {
            threading.kind = codec::threading::Type::Slice;
        }
        ctx.set_threading(threading);
        (s.index(), f64::from(s.time_base()), ctx.decoder().video()?)
    };
    let mut audio = match (audio_shared, ictx.streams().best(media::Type::Audio)) {
        (Some(shared), Some(s)) => {
            let ctx = codec::context::Context::from_parameters(s.parameters())?;
            Some(Audio {
                stream: s.index(),
                tb: f64::from(s.time_base()),
                dec: ctx.decoder().audio()?,
                resampler: None,
                shared,
                skip_before: 0.0,
            })
        }
        _ => None,
    };

    let mut generation = 0u64;
    let mut next_id = 0u64;
    let mut seek: Option<SeekState> = None;
    let mut last_pts: Option<f64> = None;
    let mut eof = false;
    let mut decoded = frame::Video::empty();
    let mut converted = frame::Video::empty();
    let mut scaler: Option<software::scaling::Context> = None;
    let mut aframe = frame::Audio::empty();
    let mut aout = frame::Audio::empty();

    loop {
        // Commands first; the newest seek wins.
        let mut cmd = None;
        while let Ok(c) = cmds.try_recv() {
            cmd = Some(c);
        }
        let full = queue.lock().unwrap().len() >= QUEUE_FRAMES;
        let audio_ok = audio
            .as_ref()
            .is_none_or(|a| a.shared.buffered_secs() >= AUDIO_AHEAD_SECS);
        if cmd.is_none() && (eof || (full && audio_ok)) {
            match cmds.recv_timeout(Duration::from_millis(4)) {
                Ok(c) => cmd = Some(c),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
        if let Some(Command::Seek { pts, generation: g }) = cmd {
            generation = g;
            let started = Instant::now();
            let half = frame_dur / 2.0;
            if let Some(a) = audio.as_mut() {
                a.skip_before = pts;
                a.shared.skip_to(pts, g);
            }
            // Already decoded: keep the queued frames from the target on.
            let in_queue = {
                let mut q = queue.lock().unwrap();
                q.retain(|f| f.pts >= pts - half);
                let hit = q.front().is_some_and(|f| f.pts <= pts + half);
                if hit {
                    for f in q.iter_mut() {
                        f.generation = g;
                    }
                    let ms = started.elapsed().as_secs_f64() * 1e3;
                    q[0].seek = Some(SeekTiming {
                        keyframe_ms: ms,
                        exact_ms: ms,
                        dropped: 0,
                        path: SeekPath::Queued,
                    });
                } else {
                    q.clear();
                }
                hit
            };
            if !in_queue {
                // Ahead of the decoder within reach of its keyframe:
                // decoding on is cheaper than seeking back to it.
                let forward = last_pts.is_some_and(|last| {
                    last < pts - half
                        && index
                            .get()
                            .and_then(|i| i.keyframe_at_or_before(pts, 0))
                            .is_some_and(|kf| kf <= last + 1e-4)
                });
                let state = SeekState {
                    target: pts,
                    started,
                    keyframe_ms: None,
                    dropped: 0,
                    retries: 0,
                    path: if forward {
                        SeekPath::Forward
                    } else {
                        SeekPath::Keyframe
                    },
                };
                if !forward {
                    start_seek(&mut ictx, index, &state, &mut vdec, audio.as_mut(), g)?;
                }
                seek = Some(state);
                eof = false;
            }
        }

        let mut packet = ff::Packet::empty();
        #[expect(clippy::disallowed_methods, reason = "a spike, without demux")]
        match packet.read(&mut ictx) {
            Ok(()) => {}
            Err(ff::Error::Eof) => {
                vdec.send_eof().ok();
                eof = true;
            }
            Err(_) => continue,
        }
        if !eof && packet.stream() == vsi {
            // While seeking, frames before the target are thrown away, so
            // skip decoding the ones nothing else references.
            let before_target = seek.as_ref().is_some_and(|s| {
                packet.pts().is_some_and(|p| {
                    (p as f64 * vtb) < s.target - (PREFETCH as f64 + 0.5) * frame_dur
                })
            });
            vdec.skip_frame(if before_target {
                ff::Discard::NonReference
            } else {
                ff::Discard::Default
            });
            vdec.send_packet(&packet).ok();
        } else if let Some(a) = audio
            .as_mut()
            .filter(|a| !eof && packet.stream() == a.stream)
        {
            a.dec.send_packet(&packet).ok();
            while a.dec.receive_frame(&mut aframe).is_ok() {
                push_audio(a, &aframe, &mut aout);
            }
            continue;
        }

        while vdec.receive_frame(&mut decoded).is_ok() {
            let pts = decoded.timestamp().unwrap_or(0) as f64 * vtb;
            last_pts = Some(pts);
            let mut prefetch = false;
            if let Some(s) = seek.as_mut() {
                let since = s.started.elapsed().as_secs_f64() * 1e3;
                s.keyframe_ms.get_or_insert(since);
                if pts < s.target - frame_dur / 2.0 {
                    if pts < s.target - (PREFETCH as f64 + 0.5) * frame_dur {
                        s.dropped += 1;
                        continue;
                    }
                    // The frames just before the target go to the UI's
                    // back-step cache.
                    prefetch = true;
                }
                if pts > s.target + frame_dur / 2.0 && s.dropped == 0 && s.retries < 3 {
                    // Landed past the target (open-GOP leading frames):
                    // back off one more keyframe and try again.
                    s.retries += 1;
                    start_seek(&mut ictx, index, s, &mut vdec, audio.as_mut(), generation)?;
                    break;
                }
            }
            let timing = if prefetch {
                None
            } else {
                seek.take().map(|s| SeekTiming {
                    keyframe_ms: s.keyframe_ms.unwrap_or_default(),
                    exact_ms: s.started.elapsed().as_secs_f64() * 1e3,
                    dropped: s.dropped,
                    path: s.path,
                })
            };
            let src = match to_planar(&decoded) {
                Some(_) => &decoded,
                None => {
                    let sc = scaler.get_or_insert_with(|| {
                        software::scaling::Context::get(
                            decoded.format(),
                            decoded.width(),
                            decoded.height(),
                            Pixel::YUV420P,
                            decoded.width(),
                            decoded.height(),
                            software::scaling::Flags::BILINEAR,
                        )
                        .expect("swscale context")
                    });
                    sc.run(&decoded, &mut converted).ok();
                    converted.set_color_space(decoded.color_space());
                    converted.set_color_range(decoded.color_range());
                    &converted
                }
            };
            next_id += 1;
            let mut vf = make_frame(src, next_id, generation, pts, timing);
            vf.prefetch = prefetch;
            queue.lock().unwrap().push_back(vf);
        }
    }
}

fn start_seek(
    ictx: &mut ff::format::context::Input,
    index: &OnceLock<Index>,
    s: &SeekState,
    vdec: &mut codec::decoder::Video,
    audio: Option<&mut Audio>,
    generation: u64,
) -> Result<(), ff::Error> {
    // Without the index yet, fall back to libavformat's own keyframe search.
    let kf = index
        .get()
        .and_then(|i| i.keyframe_at_or_before(s.target, s.retries))
        .unwrap_or((s.target - s.retries as f64).max(0.0));
    let ts = (kf * 1e6).round() as i64;
    // ffmpeg-next passes the range end as max_ts (inclusive).
    ictx.seek(ts, ..ts)?;
    vdec.flush();
    if let Some(a) = audio {
        a.dec.flush();
        a.resampler = None;
        a.skip_before = s.target;
        a.shared.flush(generation);
        let _ = s.path;
    }
    Ok(())
}

fn push_audio(a: &mut Audio, src: &frame::Audio, out: &mut frame::Audio) {
    let rate = a.shared.rate;
    let channels = a.shared.channels;
    let rs = a.resampler.get_or_insert_with(|| {
        software::resampling::Context::get(
            src.format(),
            src.channel_layout(),
            src.rate(),
            ff::format::Sample::F32(ff::format::sample::Type::Packed),
            ChannelLayout::default(i32::from(channels)),
            rate,
        )
        .expect("swresample context")
    });
    if rs.run(src, out).is_err() {
        return;
    }
    let pts = src.timestamp().unwrap_or(0) as f64 * a.tb;
    let n = out.samples() * channels as usize;
    let data: &[f32] = &bytemuck_f32(out.data(0))[..n];
    let skip = (((a.skip_before - pts) * rate as f64).max(0.0) as usize * channels as usize).min(n);
    let mut ring = a.shared.ring.lock().unwrap();
    if skip == n {
        return;
    }
    if ring.front_pts.is_none() {
        ring.front_pts = Some(pts.max(a.skip_before));
    }
    ring.samples.extend(&data[skip..]);
}

fn bytemuck_f32(bytes: &[u8]) -> &[f32] {
    bytemuck::cast_slice(&bytes[..bytes.len() / 4 * 4])
}

/// Bit depth if the frame is planar YUV the shader takes as-is.
fn to_planar(f: &frame::Video) -> Option<u8> {
    match f.format() {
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

fn color_info(f: &frame::Video) -> ColorInfo {
    let full_range = match f.color_range() {
        color::Range::JPEG => true,
        color::Range::MPEG => false,
        color::Range::Unspecified => matches!(
            f.format(),
            Pixel::YUVJ420P | Pixel::YUVJ422P | Pixel::YUVJ444P
        ),
    };
    let (kr_kb, name, guessed) = match f.color_space() {
        color::Space::BT709 => ((0.2126, 0.0722), "BT.709", false),
        color::Space::BT470BG | color::Space::SMPTE170M => ((0.299, 0.114), "BT.601", false),
        color::Space::BT2020NCL => ((0.2627, 0.0593), "BT.2020", false),
        // mpv's guess for untagged video: HD sizes are BT.709, SD is BT.601.
        _ if f.width() >= 1280 || f.height() > 576 => ((0.2126, 0.0722), "BT.709", true),
        _ => ((0.299, 0.114), "BT.601", true),
    };
    ColorInfo {
        kr_kb,
        matrix_name: name,
        full_range,
        guessed_matrix: guessed,
    }
}

fn make_frame(
    f: &frame::Video,
    id: u64,
    generation: u64,
    pts: f64,
    seek: Option<SeekTiming>,
) -> VideoFrame {
    let bits = to_planar(f).unwrap_or(8);
    let bps = if bits > 8 { 2 } else { 1 };
    let plane = |i: usize| {
        let stride = f.stride(i);
        let height = f.plane_height(i) as usize;
        let width = f.plane_width(i) as usize;
        let len = stride * (height - 1) + width * bps;
        Plane {
            data: f.data(i)[..len].to_vec(),
            stride,
            width,
            height,
        }
    };
    VideoFrame {
        id,
        generation,
        pts,
        width: f.width(),
        height: f.height(),
        bits,
        planes: [plane(0), plane(1), plane(2)],
        color: color_info(f),
        seek,
        prefetch: false,
    }
}
