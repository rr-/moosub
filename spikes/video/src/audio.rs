//! Audio output through cpal, and the master clock derived from it.
//!
//! The decoder thread pushes interleaved f32 samples (already resampled
//! to the device rate and channel count) into `AudioRing`; the cpal
//! callback pops them and anchors the clock: "the first sample of this
//! buffer plays at callback time + output latency".

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};

#[derive(Default)]
pub struct AudioRing {
    pub samples: VecDeque<f32>,
    /// Pts in seconds of `samples[0]`; None until the first push after a flush.
    pub front_pts: Option<f64>,
    pub generation: u64,
}

#[derive(Clone, Copy)]
struct Anchor {
    at: Instant,
    pts: f64,
    /// How far past `pts` the clock may run before the ring underran.
    budget: f64,
    generation: u64,
}

pub struct AudioShared {
    pub ring: Mutex<AudioRing>,
    anchor: Mutex<Option<Anchor>>,
    pub playing: AtomicBool,
    /// f32 bits of the output gain.
    volume: AtomicU32,
    pub rate: u32,
    pub channels: u16,
    pub underruns: AtomicU32,
    /// Last reported output latency, microseconds.
    pub latency_us: AtomicU32,
    pub host: String,
}

impl AudioShared {
    pub fn buffered_secs(&self) -> f64 {
        let ring = self.ring.lock().unwrap();
        ring.samples.len() as f64 / (self.rate as f64 * self.channels as f64)
    }

    /// Drops queued audio and starts a new generation (after a seek).
    pub fn flush(&self, generation: u64) {
        let mut ring = self.ring.lock().unwrap();
        ring.samples.clear();
        ring.front_pts = None;
        ring.generation = generation;
        *self.anchor.lock().unwrap() = None;
    }

    /// Starts a new generation at `pts` without a demuxer seek: keeps the
    /// queued audio from `pts` on, so decoding forward stays gapless.
    pub fn skip_to(&self, pts: f64, generation: u64) {
        let mut ring = self.ring.lock().unwrap();
        let per_sec = self.rate as f64 * self.channels as f64;
        match ring.front_pts {
            Some(front) if pts >= front => {
                let skip = ((pts - front) * self.rate as f64) as usize * self.channels as usize;
                if skip < ring.samples.len() {
                    ring.samples.drain(..skip);
                    ring.front_pts = Some(front + skip as f64 / per_sec);
                } else {
                    ring.samples.clear();
                    ring.front_pts = None;
                }
            }
            _ => {
                ring.samples.clear();
                ring.front_pts = None;
            }
        }
        ring.generation = generation;
        *self.anchor.lock().unwrap() = None;
    }

    /// The audio clock in seconds, or None until audio of `generation`
    /// has started playing.
    pub fn clock(&self, generation: u64) -> Option<f64> {
        let anchor = (*self.anchor.lock().unwrap())?;
        if anchor.generation != generation {
            return None;
        }
        let elapsed = Instant::now()
            .saturating_duration_since(anchor.at)
            .as_secs_f64();
        let behind = anchor
            .at
            .saturating_duration_since(Instant::now())
            .as_secs_f64();
        Some(anchor.pts + elapsed.min(anchor.budget) - behind)
    }

    pub fn set_volume(&self, v: f32) {
        self.volume.store(v.to_bits(), Ordering::Relaxed);
    }

    fn fill<T: SizedSample + FromSample<f32>>(&self, out: &mut [T], latency: Duration) {
        let now = Instant::now();
        self.latency_us
            .store(latency.as_micros() as u32, Ordering::Relaxed);
        let gain = f32::from_bits(self.volume.load(Ordering::Relaxed));
        let mut ring = self.ring.lock().unwrap();
        if !self.playing.load(Ordering::Relaxed) || ring.front_pts.is_none() {
            out.fill(T::from_sample(0.0));
            return;
        }
        let pts = ring.front_pts.unwrap_or_default();
        let available = ring.samples.len().min(out.len());
        for (dst, src) in out.iter_mut().zip(ring.samples.drain(..available)) {
            *dst = T::from_sample(src * gain);
        }
        out[available..].fill(T::from_sample(0.0));
        if available < out.len() {
            self.underruns.fetch_add(1, Ordering::Relaxed);
        }
        let played = (available / self.channels as usize) as f64 / self.rate as f64;
        ring.front_pts = Some(pts + played);
        *self.anchor.lock().unwrap() = Some(Anchor {
            at: now + latency,
            pts,
            budget: played,
            generation: ring.generation,
        });
    }
}

pub struct AudioOut {
    pub shared: Arc<AudioShared>,
    _stream: cpal::Stream,
}

impl AudioOut {
    pub fn open(volume: f32) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or("no default audio output device")?;
        let supported = device.default_output_config().map_err(|e| e.to_string())?;
        let mut config: cpal::StreamConfig = supported.config();
        // Ask for ~20 ms periods: the default PulseAudio target length is
        // about 2 s, which makes play start (and the clock) lag that much.
        config.buffer_size = cpal::BufferSize::Fixed(config.sample_rate / 50);
        let shared = Arc::new(AudioShared {
            ring: Mutex::new(AudioRing::default()),
            anchor: Mutex::new(None),
            playing: AtomicBool::new(false),
            volume: AtomicU32::new(volume.to_bits()),
            rate: config.sample_rate,
            channels: config.channels,
            underruns: AtomicU32::new(0),
            latency_us: AtomicU32::new(0),
            host: format!("{:?}", host.id()),
        });
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => build::<f32>(&device, config, &shared),
            cpal::SampleFormat::I16 => build::<i16>(&device, config, &shared),
            cpal::SampleFormat::I32 => build::<i32>(&device, config, &shared),
            other => return Err(format!("unsupported sample format {other}")),
        }?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Self {
            shared,
            _stream: stream,
        })
    }
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    shared: &Arc<AudioShared>,
) -> Result<cpal::Stream, String> {
    let shared = Arc::clone(shared);
    device
        .build_output_stream(
            config,
            move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
                let ts = info.timestamp();
                let latency = ts.playback.duration_since(ts.callback);
                shared.fill(out, latency);
            },
            |err| log_err(&err.to_string()),
            None,
        )
        .map_err(|e| e.to_string())
}

fn log_err(msg: &str) {
    eprintln!("audio: {msg}");
}
