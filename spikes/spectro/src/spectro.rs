//! Audio decoding and FFT for the spectrogram, after
//! bubblesub2/media/spectrogram.py: 5-second bins, 200 columns a second,
//! 256 log-spaced frequency rows, a 4096-sample Hann window.
//!
//! Unlike bubblesub2, which normalises each bin on its own (log1p, then a
//! median floor), a bin here stores absolute levels in dBFS, quantised to
//! a byte. Contrast is left to the shader, so it is the same in every bin
//! (no seams) and changing it never recomputes anything.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

pub const SAMPLE_RATE: usize = 44_100;
pub const BIN_MS: u64 = 5_000;
pub const BIN_SAMPLES: usize = SAMPLE_RATE * BIN_MS as usize / 1000;
/// Audio read on each side of a bin so the edge windows see real signal.
pub const OVERLAP_SAMPLES: usize = SAMPLE_RATE / 4;
pub const HEIGHT: u32 = 256;
pub const COLUMNS: u32 = 1000;
pub const WINDOW: usize = 4096;
/// Horizontal-only reduction levels: the full 1000 columns, then 1/16 and
/// 1/256 of them. Packed side by side in one atlas row per bin.
pub const LEVEL_FACTOR: u32 = 16;
pub const LEVEL_WIDTHS: [u32; 3] = [1000, 63, 4];
pub const LEVEL_OFFSETS: [u32; 3] = [0, 1000, 1063];
pub const ATLAS_WIDTH: u32 = 1067;
/// The dB range a byte spans: 0 is -120 dBFS, 255 is 0 dBFS.
pub const DB_RANGE: f32 = 120.0;

/// One bin's texels: `ATLAS_WIDTH * HEIGHT` bytes, row 0 the highest band.
pub struct Bin {
    pub index: usize,
    pub texels: Vec<u8>,
}

pub enum Event {
    Bin(Bin),
    Done,
    Error(String),
}

#[derive(Default)]
pub struct Stats {
    /// CPU time spent in FFT and banding, summed over workers.
    pub fft_nanos: AtomicU64,
    pub bins_done: AtomicU64,
    pub first_samples_nanos: AtomicU64,
}

pub fn probe_duration_ms(path: &str) -> Result<u64, String> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration"])
        .args(["-of", "csv=p=0", path])
        .output()
        .map_err(|e| format!("ffprobe: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let secs: f64 = text
        .trim()
        .parse()
        .map_err(|_| format!("ffprobe gave no duration for {path}"))?;
    Ok((secs * 1000.0) as u64)
}

/// Starts decoding and the FFT workers; bins arrive on the returned
/// receiver in roughly file order, `wake` is called after each.
pub fn spawn(
    path: String,
    workers: usize,
    start: Instant,
    stats: Arc<Stats>,
    wake: impl Fn() + Send + Sync + 'static,
) -> Receiver<Event> {
    let (events_tx, events_rx) = std::sync::mpsc::channel();
    let wake = Arc::new(wake);
    let (jobs_tx, jobs_rx) = sync_channel::<(usize, Vec<f32>)>(workers * 2);
    let jobs_rx = Arc::new(Mutex::new(jobs_rx));
    let fft = FftPlanner::<f32>::new().plan_fft_forward(WINDOW);
    let bands = Arc::new(Bands::new());
    let mut handles = Vec::new();
    for _ in 0..workers {
        let jobs_rx = Arc::clone(&jobs_rx);
        let events_tx = events_tx.clone();
        let fft = Arc::clone(&fft);
        let bands = Arc::clone(&bands);
        let stats = Arc::clone(&stats);
        let wake = Arc::clone(&wake);
        handles.push(thread::spawn(move || {
            loop {
                let job = jobs_rx.lock().unwrap().recv();
                let Ok((index, samples)) = job else { break };
                let began = Instant::now();
                let texels = compute_bin(&samples, fft.as_ref(), &bands);
                stats
                    .fft_nanos
                    .fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
                stats.bins_done.fetch_add(1, Ordering::Relaxed);
                if events_tx.send(Event::Bin(Bin { index, texels })).is_err() {
                    break;
                }
                wake();
            }
        }));
    }
    thread::spawn(move || {
        let result = decode(&path, &jobs_tx, start, &stats);
        drop(jobs_tx);
        for handle in handles {
            let _ = handle.join();
        }
        let _ = events_tx.send(match result {
            Ok(()) => Event::Done,
            Err(e) => Event::Error(e),
        });
        wake();
    });
    events_rx
}

/// Streams ffmpeg's output and cuts it into padded bins, so memory stays
/// at a few bins however long the file is.
fn decode(
    path: &str,
    jobs: &SyncSender<(usize, Vec<f32>)>,
    start: Instant,
    stats: &Stats,
) -> Result<(), String> {
    let mut child = Command::new("ffmpeg")
        .args(["-v", "error", "-i", path, "-vn", "-f", "f32le", "-ac", "1"])
        .args(["-ar", &SAMPLE_RATE.to_string(), "-"])
        .stdout(Stdio::piped())
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| format!("ffmpeg: {e}"))?;
    let mut stdout = child.stdout.take().unwrap();
    // buf[0] is absolute sample `origin`; leading silence pads bin 0.
    let mut buf: Vec<f32> = vec![0.0; OVERLAP_SAMPLES];
    let mut origin: i64 = -(OVERLAP_SAMPLES as i64);
    let mut next_bin = 0usize;
    let mut raw = vec![0u8; 1 << 16];
    let mut carry: Vec<u8> = Vec::new();
    let mut eof = false;
    let padded = BIN_SAMPLES + 2 * OVERLAP_SAMPLES;
    loop {
        if !eof {
            let n = stdout.read(&mut raw).map_err(|e| e.to_string())?;
            if n == 0 {
                eof = true;
            } else {
                if stats.first_samples_nanos.load(Ordering::Relaxed) == 0 {
                    let nanos = start.elapsed().as_nanos() as u64;
                    stats.first_samples_nanos.store(nanos, Ordering::Relaxed);
                }
                carry.extend_from_slice(&raw[..n]);
                let (words, rest) = carry.as_chunks::<4>();
                buf.extend(words.iter().map(|&b| f32::from_le_bytes(b)));
                let whole = carry.len() - rest.len();
                carry.drain(..whole);
            }
        }
        loop {
            let bin_start = (next_bin * BIN_SAMPLES) as i64 - OVERLAP_SAMPLES as i64;
            let have_end = origin + buf.len() as i64;
            if eof && bin_start + OVERLAP_SAMPLES as i64 >= have_end {
                let _ = child.wait();
                return Ok(());
            }
            if !eof && have_end < bin_start + padded as i64 {
                break;
            }
            let from = (bin_start - origin) as usize;
            let mut samples = buf[from..buf.len().min(from + padded)].to_vec();
            samples.resize(padded, 0.0);
            if jobs.send((next_bin, samples)).is_err() {
                let _ = child.kill();
                return Ok(());
            }
            next_bin += 1;
            let keep_from = (next_bin * BIN_SAMPLES) as i64 - OVERLAP_SAMPLES as i64;
            let drop = ((keep_from - origin).max(0) as usize).min(buf.len());
            buf.drain(..drop);
            origin += drop as i64;
        }
    }
}

/// Log-spaced band edges over FFT bins 1..=2048, as bubblesub2 has them.
struct Bands {
    lo: Vec<usize>,
    hi: Vec<usize>,
    window: Vec<f32>,
}

impl Bands {
    fn new() -> Self {
        let n_bins = WINDOW / 2;
        let edges: Vec<usize> = (0..=HEIGHT)
            .map(|i| {
                let e = (n_bins as f64).powf(i as f64 / HEIGHT as f64).round() as usize;
                e.clamp(1, n_bins)
            })
            .collect();
        let lo: Vec<usize> = edges[..HEIGHT as usize].to_vec();
        let hi = edges[1..]
            .iter()
            .zip(&lo)
            .map(|(&h, &l)| h.max(l + 1).min(n_bins))
            .collect();
        let window = (0..WINDOW)
            .map(|i| {
                let x = std::f32::consts::TAU * i as f32 / (WINDOW - 1) as f32;
                0.5 - 0.5 * x.cos()
            })
            .collect();
        Self { lo, hi, window }
    }
}

/// FFT one padded bin into its atlas texels (all three levels).
fn compute_bin(samples: &[f32], fft: &dyn Fft<f32>, bands: &Bands) -> Vec<u8> {
    const BATCH: usize = 50;
    let width = ATLAS_WIDTH as usize;
    let mut texels = vec![0u8; width * HEIGHT as usize];
    let mut buffer = vec![Complex32::default(); WINDOW * BATCH];
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let mut prefix = vec![0f32; WINDOW / 2 + 1];
    let step = BIN_SAMPLES as f64 / COLUMNS as f64;
    let norm = 4.0 / WINDOW as f32;
    for batch in 0..(COLUMNS as usize / BATCH) {
        for k in 0..BATCH {
            let col = batch * BATCH + k;
            let centre = OVERLAP_SAMPLES as f64 + (col as f64 + 0.5) * step;
            let first = centre as usize - WINDOW / 2;
            let seg = &samples[first..first + WINDOW];
            let out = &mut buffer[k * WINDOW..(k + 1) * WINDOW];
            for ((o, &s), &w) in out.iter_mut().zip(seg).zip(&bands.window) {
                *o = Complex32::new(s * w, 0.0);
            }
        }
        fft.process_with_scratch(&mut buffer, &mut scratch);
        for k in 0..BATCH {
            let col = batch * BATCH + k;
            let spectrum = &buffer[k * WINDOW..(k + 1) * WINDOW];
            // prefix[j] = sum of |X| over FFT bins 1..=j
            for j in 1..=WINDOW / 2 {
                prefix[j] = prefix[j - 1] + spectrum[j].norm();
            }
            for row in 0..HEIGHT as usize {
                let (lo, hi) = (bands.lo[row], bands.hi[row]);
                let mean = (prefix[hi] - prefix[lo]) / (hi - lo) as f32;
                let db = 20.0 * (mean * norm + 1e-9).log10();
                let v = ((db + DB_RANGE) / DB_RANGE).clamp(0.0, 1.0) * 255.0;
                let y = HEIGHT as usize - 1 - row;
                texels[y * width + col] = v.round() as u8;
            }
        }
    }
    for level in 1..LEVEL_WIDTHS.len() {
        let (src_off, src_w) = (LEVEL_OFFSETS[level - 1], LEVEL_WIDTHS[level - 1]);
        let (dst_off, dst_w) = (LEVEL_OFFSETS[level], LEVEL_WIDTHS[level]);
        for y in 0..HEIGHT as usize {
            let row = &mut texels[y * width..(y + 1) * width];
            for x in 0..dst_w {
                let a = x * LEVEL_FACTOR;
                let b = (a + LEVEL_FACTOR).min(src_w);
                let sum: u32 = (a..b).map(|i| row[(src_off + i) as usize] as u32).sum();
                row[(dst_off + x) as usize] = (sum / (b - a)) as u8;
            }
        }
    }
    texels
}

/// A single-threaded FFT throughput check on synthetic audio, in bins/s.
pub fn bench_fft(bins: usize) -> f64 {
    let fft = FftPlanner::<f32>::new().plan_fft_forward(WINDOW);
    let bands = Bands::new();
    let samples: Vec<f32> = (0..BIN_SAMPLES + 2 * OVERLAP_SAMPLES)
        .map(|i| (i as f32 * 0.05).sin() * 0.3 + ((i * 7919) % 101) as f32 * 1e-3)
        .collect();
    let began = Instant::now();
    for _ in 0..bins {
        std::hint::black_box(compute_bin(&samples, fft.as_ref(), &bands));
    }
    bins as f64 / began.elapsed().as_secs_f64()
}
