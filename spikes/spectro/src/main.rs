//! Spectrogram go/no-go spike: can egui on wgpu draw bubblesub2's
//! spectrogram with smooth scroll and zoom on hours of audio?
//!
//! The FFT runs on worker threads (rustfft) and produces 5-second bins of
//! byte magnitudes; each bin becomes one layer of an R8 texture array and
//! a shader colours it through a palette in uniforms. Scrolling and
//! zooming only move quads. Overlays (playhead, selection, fake subtitle
//! boundaries) are painted with the egui painter on top.
//!
//! Usage: moosub-spike-spectro [--bench SECS] [--vsync] [--view START SPAN] FILE
//!        moosub-spike-spectro --load FILE | --fft
//! Wheel pans, Ctrl+wheel zooms, click sets the playhead, drag selects.

mod gpu;
mod spectro;

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, pos2};
use eframe::egui_wgpu;

use crate::gpu::{Callback, Instance, PAGE_LAYERS, Uniforms};
use crate::spectro::{
    ATLAS_WIDTH, BIN_MS, Bin, COLUMNS, DB_RANGE, Event, HEIGHT, LEVEL_FACTOR, LEVEL_OFFSETS,
    LEVEL_WIDTHS, Stats,
};

const MIN_SPAN_MS: f64 = 100.0;

const USAGE: &str = "usage: moosub-spike-spectro [--bench SECS] [--vsync] [--view START SPAN] [--load] [--fft] FILE";

struct Args {
    path: String,
    bench_secs: Option<f64>,
    vsync: bool,
    fft_only: bool,
    load_only: bool,
    /// Initial view start and span, in seconds.
    view: Option<(f64, f64)>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        path: String::new(),
        bench_secs: None,
        vsync: false,
        fft_only: false,
        load_only: false,
        view: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--bench" => {
                let secs = it.next().ok_or("--bench needs seconds")?;
                args.bench_secs = Some(secs.parse().map_err(|_| "bad --bench value")?);
            }
            "--vsync" => args.vsync = true,
            "--fft" => args.fft_only = true,
            "--load" => args.load_only = true,
            "--view" => {
                let mut num = || -> Result<f64, String> {
                    let v = it.next().ok_or("--view needs START SPAN")?;
                    v.parse().map_err(|_| format!("bad --view value {v}"))
                };
                args.view = Some((num()?, num()?));
            }
            _ => args.path = arg,
        }
    }
    if args.path.is_empty() && !args.fft_only {
        return Err(USAGE.into());
    }
    Ok(args)
}

fn main() -> Result<(), String> {
    let start = Instant::now();
    let args = parse_args()?;
    if args.fft_only {
        let rate = spectro::bench_fft(40);
        println!(
            "fft: {rate:.1} bins/s on one core = {:.0}x realtime, {:.0} columns/s",
            rate * BIN_MS as f64 / 1000.0,
            rate * COLUMNS as f64
        );
        return Ok(());
    }
    let duration_ms = spectro::probe_duration_ms(&args.path)?;
    if args.load_only {
        return load_only(&args, start);
    }
    // Interactive runs keep vsync; the bench measures the frame cost itself.
    let vsync = args.vsync || args.bench_secs.is_none();
    let mut wgpu_options = egui_wgpu::WgpuConfiguration::default();
    wgpu_options.surface.present_mode = if vsync {
        eframe::wgpu::PresentMode::AutoVsync
    } else {
        eframe::wgpu::PresentMode::AutoNoVsync
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("moosub spectrogram spike")
            .with_inner_size([1600.0, 520.0]),
        wgpu_options,
        ..Default::default()
    };
    eframe::run_native(
        "moosub-spike-spectro",
        options,
        Box::new(move |cc| {
            let state = cc
                .wgpu_render_state
                .as_ref()
                .ok_or("needs the wgpu renderer")?;
            gpu::Resources::install(state);
            let info = state.adapter.get_info();
            println!(
                "adapter: {} ({:?}, {:?})",
                info.name, info.device_type, info.backend
            );
            Ok(Box::new(Spike::new(cc, args, duration_ms, start)))
        }),
    )
    .map_err(|e| e.to_string())
}

#[derive(Clone, Copy, PartialEq)]
enum Palette {
    Theme,
    Magma,
}

impl Palette {
    fn stops(self) -> &'static [[f32; 3]] {
        match self {
            // bubblesub2's dark theme: window_bg to window_fg.
            Palette::Theme => &[[0.118, 0.118, 0.118], [0.863, 0.863, 0.863]],
            Palette::Magma => &[
                [0.0, 0.0, 0.016],
                [0.231, 0.059, 0.439],
                [0.549, 0.161, 0.506],
                [0.871, 0.286, 0.408],
                [0.996, 0.624, 0.427],
                [0.988, 0.992, 0.749],
            ],
        }
    }
}

struct Bench {
    secs: f64,
    began: Option<Instant>,
    frames: [Vec<f32>; 3],
    /// eframe's CPU time per frame: ui, tessellation and paint submission.
    cpu: [Vec<f32>; 3],
    reported: bool,
}

const PHASES: [&str; 3] = ["pan 12 s view", "zoom 1 s..30 min", "zoom 30 min..all"];

struct Spike {
    args: Args,
    start: Instant,
    duration_ms: f64,
    n_bins: usize,
    events: Receiver<Event>,
    stats: Arc<Stats>,
    loaded: Vec<bool>,
    loaded_count: usize,
    pending: Vec<Bin>,
    first_bin_visible: Option<Duration>,
    all_loaded: Option<Duration>,
    error: Option<String>,
    view_start_ms: f64,
    span_ms: f64,
    playhead_ms: f64,
    selection: Option<(f64, f64)>,
    subs: Vec<(f64, f64)>,
    floor_db: f32,
    ceiling_db: f32,
    palette: Palette,
    last_frame: Option<Instant>,
    frame_times: VecDeque<f32>,
    bench: Option<Bench>,
}

impl Spike {
    fn new(cc: &eframe::CreationContext, args: Args, duration_ms: u64, start: Instant) -> Self {
        let n_bins = duration_ms.div_ceil(BIN_MS).max(1) as usize;
        let stats = Arc::new(Stats::default());
        let ctx = cc.egui_ctx.clone();
        let workers = std::thread::available_parallelism()
            .map(|n| n.get().saturating_sub(1).max(1))
            .unwrap_or(1);
        println!(
            "file: {:.1} min, {n_bins} bins, {workers} FFT workers",
            duration_ms as f64 / 60_000.0
        );
        let events = spectro::spawn(
            args.path.clone(),
            workers,
            start,
            Arc::clone(&stats),
            move || ctx.request_repaint(),
        );
        let (view_start, span) = args.view.unwrap_or((0.0, 12.0));
        let bench = args.bench_secs.map(|secs| Bench {
            secs,
            began: None,
            frames: Default::default(),
            cpu: Default::default(),
            reported: false,
        });
        Self {
            args,
            start,
            duration_ms: duration_ms as f64,
            n_bins,
            events,
            stats,
            loaded: vec![false; n_bins],
            loaded_count: 0,
            pending: Vec::new(),
            first_bin_visible: None,
            all_loaded: None,
            error: None,
            view_start_ms: view_start * 1000.0,
            span_ms: span * 1000.0,
            playhead_ms: 3_000.0,
            selection: Some((4_200.0, 7_900.0)),
            subs: fake_subtitles(duration_ms as f64),
            floor_db: -90.0,
            ceiling_db: -20.0,
            palette: Palette::Theme,
            last_frame: None,
            frame_times: VecDeque::new(),
            bench,
        }
    }

    fn drain_events(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Bin(bin) => {
                    let done = self.stats.bins_done.load(Ordering::Relaxed);
                    if done.is_multiple_of(200) {
                        eprintln!("{done} bins at {:.2} s", self.start.elapsed().as_secs_f64());
                    }
                    self.pending.push(bin)
                }
                Event::Done => {
                    if self.all_loaded.is_none() {
                        self.all_loaded = Some(self.start.elapsed());
                        println!(
                            "all bins computed: {:.2} s",
                            self.start.elapsed().as_secs_f64()
                        );
                    }
                }
                Event::Error(e) => self.error = Some(e),
            }
        }
    }

    fn clamp_view(&mut self) {
        self.span_ms = self
            .span_ms
            .clamp(MIN_SPAN_MS, self.duration_ms.max(MIN_SPAN_MS) * 1.05);
        let max_start = (self.duration_ms - self.span_ms).max(0.0);
        self.view_start_ms = self.view_start_ms.clamp(0.0, max_start);
    }

    fn drive_bench(&mut self, ctx: &egui::Context, dt: Option<f32>, cpu: Option<f32>) {
        let Some(bench) = &mut self.bench else { return };
        if self.all_loaded.is_none() {
            return;
        }
        let now = Instant::now();
        let began = *bench.began.get_or_insert(now);
        let t = now.duration_since(began).as_secs_f64();
        let phase_len = bench.secs / 3.0;
        let phase = (t / phase_len) as usize;
        if phase >= 3 {
            if !std::mem::replace(&mut bench.reported, true) {
                self.report_bench();
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if let Some(dt) = dt
            && t > 0.0
        {
            bench.frames[phase].push(dt);
            bench.cpu[phase].extend(cpu);
        }
        let p = (t - phase as f64 * phase_len) / phase_len;
        let dur = self.duration_ms;
        let wave = |cycles: f64| 0.5 - 0.5 * (std::f64::consts::TAU * cycles * p).cos();
        let lerp_log = |a: f64, b: f64, w: f64| (a.ln() + (b.ln() - a.ln()) * w).exp();
        let (span, centre) = match phase {
            0 => (12_000.0, 6_000.0 + p * (dur - 12_000.0)),
            1 => (
                lerp_log(1_000.0, 1_800_000.0, wave(3.0)),
                dur * (0.2 + 0.6 * p),
            ),
            _ => (lerp_log(1_800_000.0, dur * 1.05, wave(3.0)), dur * 0.5),
        };
        self.span_ms = span;
        self.view_start_ms = centre - span / 2.0;
        self.playhead_ms = centre;
        self.selection = Some((centre - span * 0.1, centre + span * 0.05));
        self.clamp_view();
        ctx.request_repaint();
    }

    fn report_bench(&self) {
        let Some(bench) = &self.bench else { return };
        println!("frame interval (ms), vsync={}:", self.args.vsync);
        let series = PHASES
            .iter()
            .zip(&bench.frames)
            .chain(PHASES.iter().zip(&bench.cpu));
        for (i, (name, frames)) in series.enumerate() {
            if i == 3 {
                println!("eframe cpu time per frame (ms):");
            }
            let mut sorted = frames.clone();
            sorted.sort_by(f32::total_cmp);
            let pct = |q: f64| sorted[((sorted.len() - 1) as f64 * q) as usize] * 1000.0;
            if sorted.is_empty() {
                continue;
            }
            println!(
                "  {name:<18} frames {:>6}  p50 {:>6.2}  p99 {:>6.2}  max {:>6.2}",
                sorted.len(),
                pct(0.5),
                pct(0.99),
                pct(1.0)
            );
        }
        self.report_load();
    }

    fn report_load(&self) {
        let ms = |d: Option<Duration>| d.map_or(f64::NAN, |d| d.as_secs_f64() * 1000.0);
        let first_samples = self.stats.first_samples_nanos.load(Ordering::Relaxed) as f64 / 1e6;
        println!("first decoded samples: {first_samples:.0} ms after start");
        println!(
            "first bin visible: {:.0} ms after start",
            ms(self.first_bin_visible)
        );
        println!(
            "all bins visible: {:.0} ms after start",
            ms(self.all_loaded)
        );
        let bins = self.stats.bins_done.load(Ordering::Relaxed) as f64;
        let cpu = self.stats.fft_nanos.load(Ordering::Relaxed) as f64 / 1e9;
        println!(
            "fft: {bins:.0} bins in {cpu:.1} core-s = {:.1} bins/core-s ({:.0}x realtime per core)",
            bins / cpu,
            bins / cpu * BIN_MS as f64 / 1000.0
        );
        let bytes = self.texture_bytes();
        println!(
            "textures: {} pages x {PAGE_LAYERS} layers x {ATLAS_WIDTH}x{HEIGHT} R8 = {:.1} MiB \
             ({:.1} MiB for the bins alone, {:.1} KiB per bin)",
            self.n_bins.div_ceil(PAGE_LAYERS as usize),
            bytes as f64 / 1048576.0,
            (self.n_bins as u64 * ATLAS_WIDTH as u64 * HEIGHT as u64) as f64 / 1048576.0,
            (ATLAS_WIDTH * HEIGHT) as f64 / 1024.0
        );
    }

    fn texture_bytes(&self) -> u64 {
        let pages = self.n_bins.div_ceil(PAGE_LAYERS as usize) as u64;
        pages * PAGE_LAYERS as u64 * ATLAS_WIDTH as u64 * HEIGHT as u64
    }

    fn handle_input(&mut self, response: &egui::Response, rect: Rect) {
        let ms_per_point = self.span_ms / rect.width() as f64;
        let ms_at = |x: f32, start: f64| start + (x - rect.left()) as f64 * ms_per_point;
        if response.hovered() {
            let (scroll, zoom, pointer) = response
                .ctx
                .input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos()));
            if zoom != 1.0
                && let Some(pos) = pointer
            {
                let anchor = ms_at(pos.x, self.view_start_ms);
                let fraction = (anchor - self.view_start_ms) / self.span_ms;
                self.span_ms /= zoom as f64;
                self.clamp_view();
                self.view_start_ms = anchor - fraction * self.span_ms;
            } else {
                let delta = if scroll.x != 0.0 { scroll.x } else { scroll.y };
                self.view_start_ms -= delta as f64 * ms_per_point;
            }
        }
        if response.clicked()
            && let Some(pos) = response.interact_pointer_pos()
        {
            self.playhead_ms = ms_at(pos.x, self.view_start_ms);
        }
        if response.dragged()
            && let (Some(origin), Some(pos)) = (
                response.ctx.input(|i| i.pointer.press_origin()),
                response.interact_pointer_pos(),
            )
        {
            let a = ms_at(origin.x, self.view_start_ms);
            let b = ms_at(pos.x, self.view_start_ms);
            self.selection = Some((a.min(b), a.max(b)));
        }
        self.clamp_view();
    }

    /// The quads for the visible, loaded bins, and the level uniforms.
    fn frame_geometry(&self, rect: Rect, pixels_per_point: f32) -> (Vec<Instance>, [f32; 4]) {
        let width_px = rect.width() as f64 * pixels_per_point as f64;
        let bin_px = BIN_MS as f64 / self.span_ms * width_px;
        let mut level = 0;
        while level + 1 < LEVEL_WIDTHS.len()
            && LEVEL_WIDTHS[level] as f64 / bin_px > LEVEL_FACTOR as f64
        {
            level += 1;
        }
        let texels_per_px = LEVEL_WIDTHS[level] as f64 / bin_px;
        let level_uniform = [
            LEVEL_OFFSETS[level] as f32,
            LEVEL_WIDTHS[level] as f32,
            ATLAS_WIDTH as f32,
            texels_per_px as f32,
        ];
        let first = (self.view_start_ms / BIN_MS as f64).floor().max(0.0) as usize;
        let last = (((self.view_start_ms + self.span_ms) / BIN_MS as f64).ceil() as usize)
            .min(self.n_bins);
        let instances = (first..last)
            .filter(|&b| self.loaded[b])
            .map(|b| {
                let x0 = (b as f64 * BIN_MS as f64 - self.view_start_ms) / self.span_ms;
                let x1 = x0 + BIN_MS as f64 / self.span_ms;
                Instance {
                    span: [x0 as f32, x1 as f32],
                    bin: b as u32,
                    _pad: 0,
                }
            })
            .collect();
        (instances, level_uniform)
    }

    fn paint_overlays(&self, painter: &egui::Painter, rect: Rect) {
        let x_at = |ms: f64| {
            rect.left() + ((ms - self.view_start_ms) / self.span_ms) as f32 * rect.width()
        };
        let view_end = self.view_start_ms + self.span_ms;
        let first = self
            .subs
            .partition_point(|&(_, end)| end < self.view_start_ms);
        let lane = Rect::from_x_y_ranges(rect.x_range(), (rect.bottom() - 18.0)..=rect.bottom());
        // Zoomed out, hundreds of lines share a pixel: merge what lands
        // within a pixel of the last thing drawn instead of stacking it.
        let mut last_edge = f32::NEG_INFINITY;
        let mut run: Option<(f32, f32)> = None;
        let fill = |(x0, x1): (f32, f32)| {
            painter.rect_filled(
                Rect::from_x_y_ranges(x0..=x1.max(x0 + 1.0), lane.y_range()),
                0.0,
                Color32::from_rgba_unmultiplied(120, 200, 120, 60),
            );
        };
        for &(start, end) in self.subs[first..]
            .iter()
            .take_while(|&&(s, _)| s <= view_end)
        {
            let (x0, x1) = (x_at(start), x_at(end));
            run = match run {
                Some((a, b)) if x0 - b < 1.0 => Some((a, x1)),
                Some(done) => {
                    fill(done);
                    Some((x0, x1))
                }
                None => Some((x0, x1)),
            };
            for (x, color) in [
                (x0, Color32::from_rgb(90, 200, 90)),
                (x1, Color32::from_rgb(220, 90, 90)),
            ] {
                // Full-height edges only where a line is wide enough to
                // read; zoomed out, the lane fill alone marks it.
                if x1 - x0 >= 3.0 && x - last_edge >= 1.0 {
                    painter.line_segment(
                        [pos2(x, rect.top()), pos2(x, rect.bottom())],
                        Stroke::new(1.0, color),
                    );
                    last_edge = x;
                }
            }
        }
        if let Some(done) = run {
            fill(done);
        }
        if let Some((a, b)) = self.selection {
            let sel = Rect::from_x_y_ranges(x_at(a)..=x_at(b), rect.y_range()).intersect(rect);
            if sel.width() > 0.0 {
                painter.rect_filled(
                    sel,
                    0.0,
                    Color32::from_rgba_unmultiplied(0x4a, 0xa0, 0xff, 0x38),
                );
                let stroke =
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(0x4a, 0xa0, 0xff, 0xc8));
                for x in [x_at(a), x_at(b)] {
                    painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], stroke);
                }
            }
        }
        let x = x_at(self.playhead_ms);
        painter.line_segment(
            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
            Stroke::new(2.0, Color32::from_rgb(255, 80, 60)),
        );
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("spectrogram spike");
        ui.label(format!("bins {}/{}", self.loaded_count, self.n_bins));
        let secs = |d: Option<Duration>| {
            d.map_or("-".into(), |d| format!("{:.0} ms", d.as_secs_f64() * 1e3))
        };
        ui.label(format!(
            "first bin visible: {}",
            secs(self.first_bin_visible)
        ));
        ui.label(format!("all bins: {}", secs(self.all_loaded)));
        ui.label(format!(
            "textures: {:.0} MiB",
            self.texture_bytes() as f64 / 1048576.0
        ));
        let mut sorted: Vec<f32> = self.frame_times.iter().copied().collect();
        sorted.sort_by(f32::total_cmp);
        if !sorted.is_empty() {
            let p = |q: f64| sorted[((sorted.len() - 1) as f64 * q) as usize] * 1000.0;
            ui.label(format!("frame p50 {:.2} ms, p99 {:.2} ms", p(0.5), p(0.99)));
        }
        ui.label(format!("span {:.1} s", self.span_ms / 1000.0));
        if let Some(e) = &self.error {
            ui.colored_label(Color32::RED, e);
        }
        ui.separator();
        ui.add(egui::Slider::new(&mut self.floor_db, -DB_RANGE..=0.0).text("floor dB"));
        ui.add(egui::Slider::new(&mut self.ceiling_db, -DB_RANGE..=0.0).text("ceiling dB"));
        ui.radio_value(&mut self.palette, Palette::Theme, "theme (bg to fg)");
        ui.radio_value(&mut self.palette, Palette::Magma, "magma");
    }
}

impl eframe::App for Spike {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let now = Instant::now();
        let dt = self.last_frame.map(|t| now.duration_since(t).as_secs_f32());
        self.last_frame = Some(now);
        if let Some(dt) = dt {
            self.frame_times.push_back(dt);
            if self.frame_times.len() > 240 {
                self.frame_times.pop_front();
            }
        }
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.drain_events();
        self.drive_bench(&ctx, dt, frame.info().cpu_usage);
        egui::Panel::right("stats")
            .default_size(260.0)
            .show(ui, |ui| self.side_panel(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            let rect = ui.available_rect_before_wrap();
            let response = ui.allocate_rect(rect, Sense::click_and_drag());
            if self.bench.is_none() {
                self.handle_input(&response, rect);
            }
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 0.0, Color32::from_rgb(0x1e, 0x1e, 0x1e));
            let uploads: Vec<Bin> = std::mem::take(&mut self.pending);
            for bin in &uploads {
                if !self.loaded[bin.index] {
                    self.loaded[bin.index] = true;
                    self.loaded_count += 1;
                }
            }
            let (instances, level) = self.frame_geometry(rect, ctx.pixels_per_point());
            if self.first_bin_visible.is_none() && !instances.is_empty() {
                self.first_bin_visible = Some(self.start.elapsed());
                println!(
                    "first bin visible: {:.0} ms",
                    self.start.elapsed().as_secs_f64() * 1e3
                );
            }
            let to_unit = |db: f32| (db + DB_RANGE) / DB_RANGE;
            let uniforms = Uniforms::new(
                level,
                to_unit(self.floor_db),
                to_unit(self.ceiling_db),
                self.palette.stops(),
            );
            painter.add(egui_wgpu::Callback::new_paint_callback(
                rect,
                Callback {
                    uploads: std::sync::Mutex::new(uploads),
                    instances,
                    uniforms,
                },
            ));
            self.paint_overlays(&painter, rect);
        });
    }
}

/// Deterministic fake subtitle lines: 1-6 s long with 0.2-3 s gaps.
fn fake_subtitles(duration_ms: f64) -> Vec<(f64, f64)> {
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as f64 / (1u64 << 31) as f64
    };
    let mut subs = Vec::new();
    let mut t = 500.0;
    while t < duration_ms {
        let len = 1000.0 + next() * 5000.0;
        subs.push((t, (t + len).min(duration_ms)));
        t += len + 200.0 + next() * 2800.0;
    }
    subs
}

/// Decode and FFT the whole file without a window, timing each stage.
fn load_only(args: &Args, start: Instant) -> Result<(), String> {
    let stats = Arc::new(Stats::default());
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    let events = spectro::spawn(args.path.clone(), workers, start, Arc::clone(&stats), || {});
    let mut bins = 0;
    let mut first = None;
    for event in events {
        match event {
            Event::Bin(_) => {
                bins += 1;
                first.get_or_insert_with(|| start.elapsed());
            }
            Event::Done => break,
            Event::Error(e) => return Err(e),
        }
    }
    let wall = start.elapsed().as_secs_f64();
    let cpu = stats.fft_nanos.load(Ordering::Relaxed) as f64 / 1e9;
    println!(
        "{bins} bins, {workers} workers: first {:.0} ms, all {wall:.2} s ({:.0} bins/s), \
         fft {cpu:.1} core-s ({:.1} bins/core-s)",
        first.map_or(f64::NAN, |d| d.as_secs_f64() * 1e3),
        bins as f64 / wall,
        bins as f64 / cpu
    );
    Ok(())
}
