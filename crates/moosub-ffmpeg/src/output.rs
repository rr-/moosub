//! Audio out through cpal, and the playback clock it keeps (from
//! `spikes/video`'s audio module).
//!
//! The player's thread pushes interleaved `f32` samples, already at the
//! device's rate and channel count, into [`AudioShared`]'s ring; cpal's
//! callback takes them and anchors the clock: "the first sample of this
//! buffer plays at callback time plus output latency". The clock is in
//! media time, so at a speed other than 1 (the samples were stretched to
//! it) it runs that much faster than the wall.
//!
//! While samples are queued the clock stops where the data does, so an
//! underrun holds the picture rather than running ahead of the sound.
//! It hands over to the wall, carrying on from the last time heard, once
//! the sound is over (the stream is decoded to its end and the ring is
//! empty) or the device stops calling back.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};

/// Samples waiting to be played.
#[derive(Debug, Default)]
struct Ring {
    samples: VecDeque<f32>,
    /// The media time in seconds of `samples[0]`; `None` until the first
    /// push after a flush.
    front_pts: Option<f64>,
    generation: u64,
    /// The media time in seconds where the sound stops (a range's end):
    /// no sample from there on is played.
    stop: Option<f64>,
}

#[derive(Debug, Clone, Copy)]
struct Anchor {
    at: Instant,
    pts: f64,
    /// How far past `at` the clock may run before the ring ran dry.
    budget: f64,
    speed: f64,
    generation: u64,
    /// The sound is over: the clock runs on past `budget`.
    drained: bool,
}

/// A device silent this long has stopped: the clock runs on without it.
/// Several of the ~20 ms periods [`AudioOut::open`] asks for.
const STALL: Duration = Duration::from_millis(100);

/// What the player's thread and the audio callback share.
#[derive(Debug)]
pub(crate) struct AudioShared {
    ring: Mutex<Ring>,
    anchor: Mutex<Option<Anchor>>,
    pub(crate) playing: AtomicBool,
    /// `f32` bits of the output gain.
    gain: AtomicU32,
    /// `f64` bits of the media seconds a second of output plays.
    speed: AtomicU64,
    pub(crate) rate: u32,
    pub(crate) channels: u16,
    /// The stream of this generation is decoded to its end: once the
    /// ring is empty, nothing more comes.
    finished: AtomicBool,
    /// When the device last called back, in ns since `epoch`.
    last_callback: AtomicU64,
    epoch: Instant,
    /// The device's last error, for the player to report.
    error: Mutex<Option<String>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl AudioShared {
    pub(crate) fn new(rate: u32, channels: u16) -> Self {
        let mut ring = Ring::default();
        // two seconds, more than the player keeps queued
        ring.samples
            .reserve(rate as usize * usize::from(channels) * 2);
        Self {
            ring: Mutex::new(ring),
            anchor: Mutex::new(None),
            playing: AtomicBool::new(false),
            gain: AtomicU32::new(1.0_f32.to_bits()),
            speed: AtomicU64::new(1.0_f64.to_bits()),
            rate,
            channels,
            finished: AtomicBool::new(false),
            last_callback: AtomicU64::new(0),
            epoch: Instant::now(),
            error: Mutex::new(None),
        }
    }

    fn since_epoch(&self, at: Instant) -> u64 {
        u64::try_from(at.saturating_duration_since(self.epoch).as_nanos()).unwrap_or(u64::MAX)
    }

    /// Seconds of output queued.
    pub(crate) fn buffered_secs(&self) -> f64 {
        let queued = lock(&self.ring).samples.len();
        #[expect(
            clippy::cast_precision_loss,
            reason = "a ring holds seconds of samples"
        )]
        let queued = queued as f64;
        queued / (f64::from(self.rate) * f64::from(self.channels))
    }

    /// Drop what is queued and start `generation` (after a seek), at
    /// `speed`.
    pub(crate) fn flush(&self, generation: u64, speed: f64) {
        let mut ring = lock(&self.ring);
        ring.samples.clear();
        ring.front_pts = None;
        ring.generation = generation;
        self.speed.store(speed.to_bits(), Ordering::Relaxed);
        self.finished.store(false, Ordering::Relaxed);
        *lock(&self.anchor) = None;
    }

    /// Play nothing from media time `stop` (in seconds) on, until it is
    /// changed: what is queued past it stays queued, unheard, and the
    /// clock runs on from there as at the end of the sound.
    pub(crate) fn set_stop(&self, stop: Option<f64>) {
        lock(&self.ring).stop = stop;
    }

    /// Say that nothing more will be pushed until the next flush.
    pub(crate) fn finish(&self) {
        self.finished.store(true, Ordering::Relaxed);
    }

    /// The device's error since the last call, if it reported one.
    pub(crate) fn take_error(&self) -> Option<String> {
        lock(&self.error).take()
    }

    /// Queue `samples` (interleaved), the first at media time `pts`.
    pub(crate) fn push(&self, samples: &[f32], pts: f64) {
        let mut ring = lock(&self.ring);
        if ring.front_pts.is_none() {
            ring.front_pts = Some(pts);
        }
        ring.samples.extend(samples);
    }

    /// Forget the anchor, as when playback pauses: the clock restarts
    /// from the next callback that plays.
    pub(crate) fn unanchor(&self) {
        *lock(&self.anchor) = None;
    }

    /// The media time heard now, in seconds; `None` until audio of
    /// `generation` has started playing.
    pub(crate) fn clock(&self, generation: u64) -> Option<f64> {
        let anchor = (*lock(&self.anchor))?;
        if anchor.generation != generation {
            return None;
        }
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(anchor.at).as_secs_f64();
        let ahead = anchor.at.saturating_duration_since(now).as_secs_f64();
        let run = if anchor.drained {
            elapsed
        } else {
            // a stalled device: the wall takes over from where the clock
            // stopped, so it does not jump
            let silent = Duration::from_nanos(
                self.since_epoch(now)
                    .saturating_sub(self.last_callback.load(Ordering::Relaxed)),
            );
            elapsed.min(anchor.budget) + silent.saturating_sub(STALL).as_secs_f64()
        };
        Some(anchor.pts + (run - ahead) * anchor.speed)
    }

    pub(crate) fn set_gain(&self, gain: f32) {
        self.gain.store(gain.to_bits(), Ordering::Relaxed);
    }

    fn fill<T: SizedSample + FromSample<f32>>(&self, out: &mut [T], latency: Duration) {
        let now = Instant::now();
        self.last_callback
            .store(self.since_epoch(now), Ordering::Relaxed);
        let gain = f32::from_bits(self.gain.load(Ordering::Relaxed));
        let mut ring = lock(&self.ring);
        let front = ring
            .front_pts
            .filter(|_| self.playing.load(Ordering::Relaxed));
        let Some(pts) = front else {
            out.fill(T::from_sample(0.0));
            return;
        };
        let speed = f64::from_bits(self.speed.load(Ordering::Relaxed));
        let channels = usize::from(self.channels);
        let mut available = ring.samples.len().min(out.len());
        // the samples before the stop, rounded to the nearest frame
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "a non-negative count of frames, at most a callback's"
        )]
        let before_stop = ring.stop.map(|stop| {
            let frames = ((stop - pts) / speed * f64::from(self.rate)).round();
            frames.clamp(0.0, (out.len() / channels) as f64) as usize * channels
        });
        let stopped = before_stop.is_some_and(|left| left <= available);
        if let Some(left) = before_stop {
            available = available.min(left);
        }
        for (dst, src) in out.iter_mut().zip(ring.samples.drain(..available)) {
            *dst = T::from_sample(src * gain);
        }
        out[available..].fill(T::from_sample(0.0));
        let drained = stopped || ring.samples.is_empty() && self.finished.load(Ordering::Relaxed);
        if available == 0 {
            // keep the anchor of the last samples played: it holds the
            // clock at their end, or runs it on once the sound is over
            if let Some(anchor) = lock(&self.anchor)
                .as_mut()
                .filter(|anchor| anchor.generation == ring.generation)
            {
                anchor.drained |= drained;
            }
            return;
        }
        #[expect(
            clippy::cast_precision_loss,
            reason = "a callback's frame count is small"
        )]
        let played = (available / channels) as f64 / f64::from(self.rate);
        ring.front_pts = Some(pts + played * speed);
        *lock(&self.anchor) = Some(Anchor {
            at: now + latency,
            pts,
            budget: played,
            speed,
            generation: ring.generation,
            drained,
        });
    }

    fn fail(&self, error: String) {
        *lock(&self.error) = Some(error);
    }
}

/// An open output stream. cpal's stream stays on the thread that made it.
pub(crate) struct AudioOut {
    pub(crate) shared: Arc<AudioShared>,
    _device: Device,
}

/// What calls [`AudioShared::fill`], kept alive with the output.
enum Device {
    Cpal { _stream: cpal::Stream },
    Simulated { _thread: Simulated },
}

/// A device without sound: a thread that takes a period's samples every
/// period, as a sound card would, until dropped.
struct Simulated {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Simulated {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            // the thread only sleeps and fills, so it ends within a period
            let _ = thread.join();
        }
    }
}

/// The names of the output devices, as the `audio_device` setting takes them;
/// none when the host cannot list them.
pub fn audio_devices() -> Vec<String> {
    let Ok(devices) = cpal::default_host().output_devices() else {
        return Vec::new();
    };
    let mut names: Vec<String> = devices.filter_map(|device| device_name(&device)).collect();
    names.dedup();
    names
}

fn device_name(device: &cpal::Device) -> Option<String> {
    let description = device.description().ok()?;
    Some(description.name().to_owned())
}

impl AudioOut {
    /// The output device called `name` (the default one with `None`, or
    /// when no device has that name) at its default format.
    pub(crate) fn open(name: Option<&str>) -> Result<Self, String> {
        let host = cpal::default_host();
        let named = name.and_then(|name| {
            let mut devices = host.output_devices().ok()?;
            devices.find(|device| device_name(device).as_deref() == Some(name))
        });
        let device = named
            .or_else(|| host.default_output_device())
            .ok_or("No audio output device")?;
        let supported = device
            .default_output_config()
            .map_err(|error| error.to_string())?;
        let mut config: cpal::StreamConfig = supported.config();
        // ~20 ms periods: PulseAudio's default of about two seconds would
        // make starting (and the clock) lag that much
        config.buffer_size = cpal::BufferSize::Fixed(config.sample_rate / 50);
        let shared = Arc::new(AudioShared::new(config.sample_rate, config.channels));
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => build::<f32>(&device, config, &shared),
            cpal::SampleFormat::I16 => build::<i16>(&device, config, &shared),
            cpal::SampleFormat::I32 => build::<i32>(&device, config, &shared),
            cpal::SampleFormat::U16 => build::<u16>(&device, config, &shared),
            other => Err(format!("Unsupported audio output format {other}")),
        }?;
        stream.play().map_err(|error| error.to_string())?;
        Ok(Self {
            shared,
            _device: Device::Cpal { _stream: stream },
        })
    }

    /// A simulated device of 48 kHz stereo with 10 ms periods, which
    /// plays the samples to nowhere at the wall's pace.
    pub(crate) fn simulated() -> Result<Self, String> {
        const RATE: u32 = 48_000;
        const PERIOD: Duration = Duration::from_millis(10);
        let shared = Arc::new(AudioShared::new(RATE, 2));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let shared = Arc::clone(&shared);
            let stop = Arc::clone(&stop);
            thread::Builder::new()
                .name("moosub-audio-sim".to_owned())
                .spawn(move || {
                    let mut out = vec![0.0_f32; RATE as usize / 100 * 2];
                    let mut next = Instant::now();
                    while !stop.load(Ordering::Relaxed) {
                        shared.fill(&mut out, Duration::ZERO);
                        next += PERIOD;
                        thread::sleep(next.saturating_duration_since(Instant::now()));
                    }
                })
                .map_err(|error| error.to_string())?
        };
        Ok(Self {
            shared,
            _device: Device::Simulated {
                _thread: Simulated {
                    stop,
                    thread: Some(thread),
                },
            },
        })
    }
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    shared: &Arc<AudioShared>,
) -> Result<cpal::Stream, String> {
    let filling = Arc::clone(shared);
    let failing = Arc::clone(shared);
    device
        .build_output_stream(
            config,
            move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
                let stamp = info.timestamp();
                filling.fill(out, stamp.playback.duration_since(stamp.callback));
            },
            // the player reports it; a device that went away also stops
            // calling back, and the clock carries on from the wall
            move |error| failing.fail(error.to_string()),
            None,
        )
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_runs_from_what_the_callback_played() {
        let shared = AudioShared::new(1000, 2);
        shared.flush(3, 2.0);
        shared.push(&[0.5; 400], 10.0);
        assert_eq!(shared.clock(3), None, "nothing played yet");
        shared.playing.store(true, Ordering::Relaxed);
        shared.set_gain(0.5);
        let mut out = [0.0_f32; 100];
        shared.fill(&mut out, Duration::ZERO);
        assert!(out.iter().all(|&s| (s - 0.25).abs() < f32::EPSILON));
        let clock = shared.clock(3).unwrap();
        // 50 frames at 1 kHz: up to 0.05 s of wall, 0.1 s of media
        assert!((10.0..=10.1).contains(&clock), "{clock}");
        assert_eq!(shared.clock(4), None, "another generation");
        assert!((shared.buffered_secs() - 0.15).abs() < 1e-9);
        let mut more = [1.0_f32; 400];
        shared.fill(&mut more, Duration::ZERO);
        assert!(
            more[300..].iter().all(|&s| s == 0.0),
            "an underrun is silence"
        );
    }

    /// `shared` after a callback that played `frames` of 1 kHz mono from
    /// 5 s at speed 1, its anchor moved a second into the past.
    fn played_a_second_ago(frames: usize, finish: bool) -> AudioShared {
        let shared = AudioShared::new(1000, 1);
        shared.flush(1, 1.0);
        shared.push(&vec![0.0; frames], 5.0);
        if finish {
            shared.finish();
        }
        shared.playing.store(true, Ordering::Relaxed);
        shared.fill(&mut [0.0_f32; 100], Duration::ZERO);
        let mut anchor = lock(&shared.anchor);
        anchor.as_mut().unwrap().at -= Duration::from_secs(1);
        drop(anchor);
        shared
    }

    #[test]
    fn an_underrun_holds_the_clock_where_the_data_ends() {
        let shared = played_a_second_ago(50, false);
        let clock = shared.clock(1).unwrap();
        assert!((clock - 5.05).abs() < 1e-9, "{clock}");
        shared.fill(&mut [0.0_f32; 100], Duration::ZERO);
        assert!(
            (shared.clock(1).unwrap() - 5.05).abs() < 1e-9,
            "an empty callback keeps the anchor"
        );
    }

    #[test]
    fn the_clock_runs_on_once_the_sound_is_over() {
        let shared = played_a_second_ago(50, true);
        let clock = shared.clock(1).unwrap();
        assert!((6.0..6.1).contains(&clock), "{clock}");
        // the end found by a callback that had nothing left to play
        let shared = played_a_second_ago(100, false);
        shared.finish();
        shared.fill(&mut [0.0_f32; 100], Duration::ZERO);
        let clock = shared.clock(1).unwrap();
        assert!((6.0..6.1).contains(&clock), "{clock}");
    }

    #[test]
    fn the_clock_runs_on_when_the_device_stops_calling_back() {
        let mut shared = played_a_second_ago(50, false);
        // half a second since the last callback, as the clock sees it
        shared.epoch -= Duration::from_millis(500);
        let clock = shared.clock(1).unwrap();
        assert!((5.45..5.5).contains(&clock), "{clock}");
    }

    #[test]
    fn nothing_past_the_stop_is_played() {
        // 1 kHz stereo at speed 2: a frame is 2 ms of media
        let shared = AudioShared::new(1000, 2);
        shared.flush(1, 2.0);
        shared.push(&[1.0; 2000], 10.0);
        shared.set_stop(Some(10.5));
        shared.playing.store(true, Ordering::Relaxed);
        let mut heard = Vec::new();
        for _ in 0..8 {
            let mut out = [0.0_f32; 100];
            shared.fill(&mut out, Duration::from_millis(30));
            heard.extend(out);
        }
        // 0.5 s of media is 250 frames, 500 samples
        assert!(heard[..500].iter().all(|&s| (s - 1.0).abs() < f32::EPSILON));
        assert!(
            heard[500..].iter().all(|&s| s == 0.0),
            "played past the stop"
        );
        assert!(shared.buffered_secs() > 0.0, "the rest stays queued");
        // the clock runs on from the stop, so the picture gets there
        let mut anchor = lock(&shared.anchor);
        anchor.as_mut().unwrap().at -= Duration::from_secs(1);
        drop(anchor);
        let clock = shared.clock(1).unwrap();
        assert!(clock > 10.5, "{clock}");
        shared.set_stop(None);
        let mut out = [0.0_f32; 100];
        shared.fill(&mut out, Duration::ZERO);
        assert!(
            out.iter().all(|&s| (s - 1.0).abs() < f32::EPSILON),
            "plays on without a stop"
        );
    }

    #[test]
    fn a_device_error_is_kept_for_the_player() {
        let shared = AudioShared::new(1000, 1);
        assert_eq!(shared.take_error(), None);
        shared.fail("gone".to_owned());
        assert_eq!(shared.take_error().as_deref(), Some("gone"));
        assert_eq!(shared.take_error(), None);
    }
}
