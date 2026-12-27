//! Playback statistics and the self-driving `--bench` run: N seconds of
//! playback, then exact seeks, then frame steps back and forward, then a
//! printed report.

use std::collections::BTreeMap;
use std::time::Instant;

use eframe::egui;

use crate::Spike;
use crate::decode::SeekTiming;

#[derive(Default)]
pub struct Stats {
    pub presented: u64,
    /// Frames that became due but were superseded before a paint.
    pub dropped: u64,
    /// Frames shown more than one frame duration after their pts.
    pub late: u64,
    pub starved_paints: u64,
    /// frame pts - clock at presentation, seconds.
    pub present_err: Vec<f64>,
    pub ass_changed_ms: Vec<f64>,
    pub ass_unchanged_ms: Vec<f64>,
    pub ass_images: Vec<usize>,
    pub last_seek: Option<SeekTiming>,
    pub cache_hits: u64,
}

impl Stats {
    pub fn on_present(&mut self, pts: f64, clock: f64, dropped: u64, frame_dur: f64) {
        self.presented += 1;
        self.dropped += dropped;
        if clock - pts > frame_dur {
            self.late += 1;
        }
        self.present_err.push(pts - clock);
    }
}

fn cpu_secs() -> f64 {
    // utime + stime in clock ticks (USER_HZ, 100 on Linux).
    std::fs::read_to_string("/proc/self/stat")
        .ok()
        .and_then(|s| {
            let rest = &s[s.rfind(')')? + 2..];
            let f: Vec<&str> = rest.split(' ').collect();
            Some((f[11].parse::<f64>().ok()? + f[12].parse::<f64>().ok()?) / 100.0)
        })
        .unwrap_or(0.0)
}

/// CPU seconds per thread group (thread name with trailing digits cut).
fn thread_cpu() -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    let Ok(dir) = std::fs::read_dir("/proc/self/task") else {
        return out;
    };
    for e in dir.flatten() {
        let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else {
            continue;
        };
        let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else {
            continue;
        };
        let name = stat[open + 1..close].trim_end_matches(|c: char| c.is_ascii_digit());
        let f: Vec<&str> = stat[close + 2..].split(' ').collect();
        let secs =
            (f[11].parse::<f64>().unwrap_or(0.0) + f[12].parse::<f64>().unwrap_or(0.0)) / 100.0;
        *out.entry(name.to_owned()).or_insert(0.0) += secs;
    }
    out
}

fn gpu_busy_path() -> Option<std::path::PathBuf> {
    std::fs::read_dir("/sys/class/drm")
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path().join("device/gpu_busy_percent"))
        .find(|p| p.exists())
}

fn read_gpu_busy(path: &std::path::Path) -> Option<f64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn summary(v: &[f64]) -> String {
    if v.is_empty() {
        return "n/a".into();
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let mean = s.iter().sum::<f64>() / s.len() as f64;
    let p = |q: f64| s[((s.len() - 1) as f64 * q).round() as usize];
    format!(
        "mean {mean:.2} p50 {:.2} p95 {:.2} max {:.2} (n={})",
        p(0.5),
        p(0.95),
        p(1.0),
        s.len()
    )
}

#[derive(Default)]
struct Measure {
    ui_ms: Vec<f64>,
    keyframe_ms: Vec<f64>,
    exact_ms: Vec<f64>,
    dropped: Vec<f64>,
    exact_hits: usize,
    total: usize,
    paths: BTreeMap<String, usize>,
}

impl Measure {
    fn record(&mut self, issued: Instant, timing: Option<SeekTiming>, hit: bool) {
        self.ui_ms.push(issued.elapsed().as_secs_f64() * 1e3);
        let path = timing.map_or("cache/queue".to_owned(), |t| format!("{:?}", t.path));
        *self.paths.entry(path).or_default() += 1;
        if let Some(t) = timing {
            self.keyframe_ms.push(t.keyframe_ms);
            self.exact_ms.push(t.exact_ms);
            self.dropped.push(f64::from(t.dropped));
        }
        self.total += 1;
        self.exact_hits += usize::from(hit);
    }
}

enum Phase {
    WaitFirst,
    Play {
        start: Instant,
        cpu0: f64,
        threads0: BTreeMap<String, f64>,
        drift_ref: Option<(Instant, f64)>,
    },
    WaitIndex,
    Seeks {
        targets: Vec<f64>,
        pending: Option<(Instant, f64)>,
    },
    StepBack {
        left: usize,
        pending: Option<(Instant, f64)>,
    },
    StepFwd {
        left: usize,
        pending: Option<(Instant, f64)>,
    },
    NearSeeks {
        left: usize,
        pending: Option<(Instant, f64)>,
    },
}

pub struct Bench {
    secs: f64,
    phase: Phase,
    gpu_path: Option<std::path::PathBuf>,
    gpu_samples: Vec<f64>,
    last_gpu_sample: Instant,
    report: Vec<String>,
    seeks: Measure,
    back: Measure,
    fwd: Measure,
    near: Measure,
}

impl Bench {
    pub fn new(secs: f64) -> Self {
        Self {
            secs,
            phase: Phase::WaitFirst,
            gpu_path: gpu_busy_path(),
            gpu_samples: Vec::new(),
            last_gpu_sample: Instant::now(),
            report: Vec::new(),
            seeks: Measure::default(),
            back: Measure::default(),
            fwd: Measure::default(),
            near: Measure::default(),
        }
    }

    /// Advances the run; returns true when it is finished and reported.
    pub fn drive(&mut self, s: &mut Spike) -> bool {
        match &mut self.phase {
            Phase::WaitFirst => {
                if s.landed() {
                    s.stats = Stats::default();
                    s.set_playing(true);
                    self.phase = Phase::Play {
                        start: Instant::now(),
                        cpu0: cpu_secs(),
                        threads0: thread_cpu(),
                        drift_ref: None,
                    };
                }
            }
            Phase::Play {
                start,
                cpu0,
                threads0,
                drift_ref,
            } => {
                let elapsed = start.elapsed().as_secs_f64();
                if let Some(p) = &self.gpu_path
                    && self.last_gpu_sample.elapsed().as_millis() >= 250
                {
                    self.last_gpu_sample = Instant::now();
                    self.gpu_samples.extend(read_gpu_busy(p));
                }
                if drift_ref.is_none() && elapsed >= 2.0 {
                    *drift_ref = Some((Instant::now(), s.clock()));
                }
                if elapsed >= self.secs {
                    let cpu = (cpu_secs() - *cpu0) / elapsed * 100.0;
                    let drift =
                        drift_ref.map(|(at, c0)| (s.clock() - c0) - at.elapsed().as_secs_f64());
                    let threads0 = std::mem::take(threads0);
                    self.report_playback(s, elapsed, cpu, drift);
                    let mut per: Vec<(String, f64)> = thread_cpu()
                        .into_iter()
                        .map(|(k, v)| {
                            let d = v - threads0.get(&k).copied().unwrap_or(0.0);
                            (k, d / elapsed * 100.0)
                        })
                        .filter(|(_, pct)| *pct >= 0.5)
                        .collect();
                    per.sort_by(|a, b| b.1.total_cmp(&a.1));
                    let per: Vec<String> =
                        per.iter().map(|(k, v)| format!("{k} {v:.0}%")).collect();
                    self.report
                        .push(format!("  cpu by thread: {}", per.join(", ")));
                    s.set_playing(false);
                    self.phase = Phase::WaitIndex;
                }
            }
            Phase::WaitIndex => {
                if let Some(index) = s.index() {
                    self.report.push(format!(
                        "index: {} frames, {} keyframes, built in {:.0} ms (demux-only pass, own thread)",
                        index.frames.len(),
                        index.keyframes.len(),
                        index.build_ms
                    ));
                    // Spread targets over the file, deliberately off keyframes.
                    let n = index.frames.len();
                    let targets = (0..20)
                        .map(|i| index.frames[(n / 23 * (i + 1) + 7 * i + 5).min(n - 1)])
                        .collect();
                    self.phase = Phase::Seeks {
                        targets,
                        pending: None,
                    };
                }
            }
            Phase::Seeks { targets, pending } => {
                if let Some((issued, target)) = *pending {
                    if !s.landed() {
                        return false;
                    }
                    let hit = s.current_pts().is_some_and(|p| (p - target).abs() < 1e-3);
                    self.seeks.record(issued, s.stats.last_seek.take(), hit);
                    *pending = None;
                }
                match targets.pop() {
                    Some(t) => {
                        s.seek(t);
                        *pending = Some((Instant::now(), t));
                    }
                    None => {
                        self.phase = Phase::StepBack {
                            left: 10,
                            pending: None,
                        }
                    }
                }
            }
            Phase::StepBack { left, pending } => {
                if let Some((issued, target)) = *pending {
                    if !s.landed() {
                        return false;
                    }
                    let hit = s.current_pts().is_some_and(|p| (p - target).abs() < 1e-3);
                    self.back.record(issued, s.stats.last_seek.take(), hit);
                    *pending = None;
                }
                if *left == 0 {
                    self.phase = Phase::StepFwd {
                        left: 10,
                        pending: None,
                    };
                } else {
                    *left -= 1;
                    let issued = Instant::now();
                    if let Some(t) = s.step_back() {
                        *pending = Some((issued, t));
                    }
                }
            }
            Phase::StepFwd { left, pending } => {
                if let Some((issued, target)) = *pending {
                    if s.step_pending() {
                        return false;
                    }
                    let hit = s.current_pts().is_some_and(|p| (p - target).abs() < 1e-3);
                    self.fwd.record(issued, None, hit);
                    *pending = None;
                }
                if *left == 0 {
                    self.phase = Phase::NearSeeks {
                        left: 10,
                        pending: None,
                    };
                    return false;
                }
                *left -= 1;
                let issued = Instant::now();
                if let Some(t) = s.step_forward() {
                    *pending = Some((issued, t));
                }
            }
            Phase::NearSeeks { left, pending } => {
                if let Some((issued, target)) = *pending {
                    if !s.landed() {
                        return false;
                    }
                    let hit = s.current_pts().is_some_and(|p| (p - target).abs() < 1e-3);
                    self.near.record(issued, s.stats.last_seek.take(), hit);
                    *pending = None;
                }
                if *left == 0 {
                    self.finish(s);
                    return true;
                }
                *left -= 1;
                // Half a second ahead, snapped to a frame: jumping to the
                // next line's start while timing.
                let target = s.current_pts().and_then(|p| {
                    let i = s.index()?;
                    i.frames.get(i.frame_at_or_before(p + 0.5)?).copied()
                });
                if let Some(t) = target {
                    s.stats.last_seek = None;
                    s.seek(t);
                    *pending = Some((Instant::now(), t));
                }
            }
        }
        false
    }

    fn report_playback(&mut self, s: &Spike, elapsed: f64, cpu: f64, drift: Option<f64>) {
        let info = s.info();
        let st = &s.stats;
        let r = &mut self.report;
        r.push(format!(
            "video: {} {} {}x{} @ {:.3} fps, {:.0} s",
            info.codec,
            info.pix_fmt,
            info.width,
            info.height,
            1.0 / info.frame_dur,
            info.duration
        ));
        if let Some(f) = s.current_frame() {
            r.push(format!(
                "colour: {} ({}), {} range, uploaded as {}",
                f.color.matrix_name,
                if f.color.guessed_matrix {
                    "untagged, guessed from size"
                } else {
                    "from stream"
                },
                if f.color.full_range {
                    "full"
                } else {
                    "limited"
                },
                if f.bits > 8 && s.has_16bit {
                    "R16Unorm"
                } else {
                    "R8Unorm"
                }
            ));
        }
        r.push(format!("gpu: {}", s.backend));
        r.push(format!(
            "playback {elapsed:.1} s: cpu {cpu:.0}% of one core ({:.1}% of {} threads)",
            cpu / std::thread::available_parallelism().map_or(1.0, |n| n.get() as f64),
            std::thread::available_parallelism().map_or(1, |n| n.get())
        ));
        r.push(format!(
            "frames: presented {}, expected {:.0}, dropped {}, late {}, starved paints {}",
            st.presented,
            elapsed / info.frame_dur,
            st.dropped,
            st.late,
            st.starved_paints
        ));
        let err_ms: Vec<f64> = st.present_err.iter().map(|e| e * 1e3).collect();
        r.push(format!(
            "present error (pts - audio clock), ms: {}",
            summary(&err_ms)
        ));
        match drift {
            Some(d) => r.push(format!(
                "audio clock vs wall clock over the run: {:+.1} ms",
                d * 1e3
            )),
            None => r.push("audio clock drift: n/a".into()),
        }
        if let Some(a) = s.audio_shared() {
            r.push(format!(
                "audio: {} {} Hz x{}, output latency {:.1} ms, underruns {}",
                a.host,
                a.rate,
                a.channels,
                f64::from(a.latency_us.load(std::sync::atomic::Ordering::Relaxed)) / 1e3,
                a.underruns.load(std::sync::atomic::Ordering::Relaxed)
            ));
        } else {
            r.push("audio: none (wall clock master)".into());
        }
        r.push(format!(
            "gpu busy % (whole GPU, sampled 4 Hz): {}",
            summary(&self.gpu_samples)
        ));
        r.push(format!(
            "libass changed frames, render+pack ms: {}",
            summary(&st.ass_changed_ms)
        ));
        r.push(format!(
            "libass unchanged calls, ms: {}",
            summary(&st.ass_unchanged_ms)
        ));
        let imgs: Vec<f64> = st.ass_images.iter().map(|&n| n as f64).collect();
        r.push(format!(
            "libass images per changed frame: {}",
            summary(&imgs)
        ));
    }

    fn finish(&mut self, _s: &Spike) {
        let mut out = std::mem::take(&mut self.report);
        for (name, m) in [
            ("exact seek", &self.seeks),
            ("step back", &self.back),
            ("step forward", &self.fwd),
            ("seek +0.5 s", &self.near),
        ] {
            out.push(format!(
                "{name}: {}/{} exact, paths {:?}; ui latency ms: {}",
                m.exact_hits,
                m.total,
                m.paths,
                summary(&m.ui_ms)
            ));
            if !m.keyframe_ms.is_empty() {
                out.push(format!(
                    "  decoder: keyframe landing ms: {}",
                    summary(&m.keyframe_ms)
                ));
                out.push(format!(
                    "  decoder: exact frame ms: {}",
                    summary(&m.exact_ms)
                ));
                out.push(format!(
                    "  frames decoded and dropped: {}",
                    summary(&m.dropped)
                ));
            }
        }
        println!("=== moosub video spike bench ===");
        for line in out {
            println!("{line}");
        }
    }
}

pub fn stats_panel(ui: &mut egui::Ui, s: &Spike) {
    let info = s.info();
    ui.heading("moosub video spike");
    ui.monospace(format!(
        "{} {} {}x{}",
        info.codec, info.pix_fmt, info.width, info.height
    ));
    ui.monospace(&s.backend);
    if let Some(f) = s.current_frame() {
        ui.monospace(format!(
            "{} {}{} {}-bit",
            f.color.matrix_name,
            if f.color.full_range {
                "full"
            } else {
                "limited"
            },
            if f.color.guessed_matrix {
                " (guessed)"
            } else {
                ""
            },
            f.bits
        ));
        ui.monospace(format!("pts {:.3}  clock {:.3}", f.pts, s.clock()));
    }
    let st = &s.stats;
    ui.monospace(format!(
        "presented {} dropped {} late {}",
        st.presented, st.dropped, st.late
    ));
    if let Some(e) = st.present_err.last() {
        ui.monospace(format!("present err {:+.1} ms", e * 1e3));
    }
    if let Some(ms) = st.ass_changed_ms.last() {
        ui.monospace(format!("libass {ms:.2} ms"));
    }
    if let Some(t) = st.last_seek {
        ui.monospace(format!(
            "seek kf {:.1} ms exact {:.1} ms (-{} frames)",
            t.keyframe_ms, t.exact_ms, t.dropped
        ));
    }
    match s.index() {
        Some(i) => ui.monospace(format!(
            "index {} frames, {:.0} ms",
            i.frames.len(),
            i.build_ms
        )),
        None => ui.monospace("indexing..."),
    };
}
