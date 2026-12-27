//! Video go/no-go spike: decode with ffmpeg on a thread, render ASS with
//! libass, show both in egui through a wgpu paint callback (YUV→RGB in a
//! shader, subtitle bitmaps blended in the same pass), with cpal audio
//! as the master clock and frame-accurate seeking and stepping.
//!
//! `moosub-spike-video [VIDEO] [--subs FILE.ass] [--bench] [--bench-secs N]
//! [--no-audio] [--volume V] [--start SECS]`
//!
//! Keys: Space play/pause, Left/Right step a frame, Shift+Left/Right seek
//! 5 s.

mod ass;
mod audio;
mod bench;
mod decode;
mod render;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use eframe::egui;
use eframe::egui_wgpu;

use crate::audio::AudioOut;
use crate::bench::{Bench, Stats};
use crate::decode::{Decoder, VideoFrame};
use crate::render::{AtlasBuilder, SubFrame, VideoCallback};

const DEFAULT_VIDEO: &str = "/home/dash/oc/subs/mako/source/01.mkv";
/// ~150 MB of 1440x1080 10-bit frames.
const CACHE_FRAMES: usize = 32;
const SAMPLE_ASS: &str = include_str!("../sample.ass");

struct Args {
    video: PathBuf,
    subs: Option<PathBuf>,
    bench: bool,
    bench_secs: f64,
    no_audio: bool,
    volume: Option<f32>,
    start: f64,
}

fn parse_args() -> Args {
    let mut args = Args {
        video: PathBuf::from(DEFAULT_VIDEO),
        subs: None,
        bench: false,
        bench_secs: 60.0,
        no_audio: false,
        volume: None,
        start: 0.0,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut num = |name: &str| -> f64 {
            it.next()
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(|| panic!("{name} needs a number"))
        };
        match a.as_str() {
            "--bench" => args.bench = true,
            "--bench-secs" => args.bench_secs = num("--bench-secs"),
            "--no-audio" => args.no_audio = true,
            "--volume" => args.volume = Some(num("--volume") as f32),
            "--start" => args.start = num("--start"),
            "--subs" => args.subs = it.next().map(PathBuf::from),
            _ => args.video = PathBuf::from(a),
        }
    }
    args
}

fn main() -> eframe::Result {
    let args = parse_args();
    let audio = if args.no_audio {
        None
    } else {
        // The bench runs muted on the user's desktop unless asked otherwise.
        let volume = args.volume.unwrap_or(if args.bench { 0.0 } else { 0.2 });
        match AudioOut::open(volume) {
            Ok(a) => Some(a),
            Err(e) => {
                eprintln!("audio unavailable ({e}); using the wall clock");
                None
            }
        }
    };
    let decoder = Decoder::open(&args.video, audio.as_ref().map(|a| Arc::clone(&a.shared)))
        .unwrap_or_else(|e| panic!("open {}: {e}", args.video.display()));
    let script = match &args.subs {
        Some(p) => std::fs::read_to_string(p).expect("read subtitles"),
        None => SAMPLE_ASS.to_owned(),
    };

    let mut wgpu_options = egui_wgpu::WgpuConfiguration::default();
    if let egui_wgpu::WgpuSetup::CreateNew(c) = &mut wgpu_options.wgpu_setup {
        // 10-bit video uploads as R16Unorm when the adapter allows it.
        c.device_descriptor = Arc::new(|adapter| egui_wgpu::wgpu::DeviceDescriptor {
            label: Some("spike device"),
            required_features: adapter.features()
                & egui_wgpu::wgpu::Features::TEXTURE_FORMAT_16BIT_NORM,
            required_limits: egui_wgpu::wgpu::Limits {
                max_texture_dimension_2d: 8192,
                ..Default::default()
            },
            ..Default::default()
        });
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("moosub video spike")
            .with_inner_size([1280.0, 800.0]),
        wgpu_options,
        ..Default::default()
    };
    eframe::run_native(
        "moosub-spike-video",
        options,
        Box::new(move |cc| {
            let rs = cc.wgpu_render_state.as_ref().expect("wgpu backend");
            let has_16bit = render::init(rs);
            let info = rs.adapter.get_info();
            let backend = format!(
                "{} ({:?}), target {:?}",
                info.name, info.backend, rs.target_format
            );
            Ok(Box::new(Spike::new(
                args, decoder, audio, &script, has_16bit, backend,
            )))
        }),
    )
}

pub struct Spike {
    dec: Decoder,
    audio: Option<AudioOut>,
    subs: Option<ass::Subtitles>,
    sub_frame: Arc<SubFrame>,
    sub_generation: u64,
    sub_rendered_ms: Option<i64>,
    generation: u64,
    seek_target: f64,
    want_play: bool,
    /// Wall-clock fallback when there is no audio: (instant, pts).
    wall: (Instant, f64),
    current: Option<Arc<VideoFrame>>,
    /// Generation `current` was shown in (a cached frame can be older).
    shown_generation: u64,
    /// Recently shown and prefetched frames, for stepping without seeks.
    cache: VecDeque<Arc<VideoFrame>>,
    /// Frames stepped while paused; audio needs a seek before resuming.
    stepped: bool,
    pending_step: bool,
    pub stats: Stats,
    bench: Option<Bench>,
    pub has_16bit: bool,
    pub backend: String,
}

impl Spike {
    fn new(
        args: Args,
        dec: Decoder,
        audio: Option<AudioOut>,
        script: &str,
        has_16bit: bool,
        backend: String,
    ) -> Self {
        let subs = ass::Subtitles::new(script, (dec.info.width, dec.info.height));
        if subs.is_none() {
            eprintln!("libass failed to load the script");
        }
        let mut s = Self {
            dec,
            audio,
            subs,
            sub_frame: Arc::new(SubFrame::empty()),
            sub_generation: 0,
            sub_rendered_ms: None,
            generation: 0,
            seek_target: 0.0,
            want_play: false,
            wall: (Instant::now(), 0.0),
            current: None,
            shown_generation: 0,
            cache: VecDeque::new(),
            stepped: false,
            pending_step: false,
            stats: Stats::default(),
            bench: args.bench.then(|| Bench::new(args.bench_secs)),
            has_16bit,
            backend,
        };
        s.seek(args.start);
        s
    }

    pub fn info(&self) -> &decode::Info {
        &self.dec.info
    }

    pub fn current_frame(&self) -> Option<&VideoFrame> {
        self.current
            .as_deref()
            .filter(|_| self.shown_generation == self.generation)
    }

    pub fn current_pts(&self) -> Option<f64> {
        self.current_frame().map(|f| f.pts)
    }

    pub fn landed(&self) -> bool {
        self.current_pts().is_some()
    }

    pub fn step_pending(&self) -> bool {
        self.pending_step
    }

    pub fn index(&self) -> Option<&decode::Index> {
        self.dec.index.get()
    }

    pub fn audio_shared(&self) -> Option<&audio::AudioShared> {
        self.audio.as_ref().map(|a| &*a.shared)
    }

    pub fn seek(&mut self, pts: f64) {
        self.generation += 1;
        self.seek_target = pts.clamp(0.0, self.dec.info.duration.max(0.0));
        self.stepped = false;
        self.pending_step = false;
        if let Some(a) = self.audio_shared() {
            a.playing.store(false, Ordering::Relaxed);
        }
        self.dec.seek(self.seek_target, self.generation);
    }

    pub fn set_playing(&mut self, play: bool) {
        if play && self.stepped {
            let pts = self.current_pts().unwrap_or(self.seek_target);
            self.seek(pts);
        }
        if !play {
            let pts = self.current_pts().unwrap_or(self.seek_target);
            self.wall = (Instant::now(), pts);
            if let Some(a) = self.audio_shared() {
                a.playing.store(false, Ordering::Relaxed);
            }
        }
        self.want_play = play;
    }

    /// Master clock: audio when present, else the wall clock.
    pub fn clock(&self) -> f64 {
        let fallback = self.current_pts().unwrap_or(self.seek_target);
        if !self.want_play || !self.landed() {
            return fallback;
        }
        match self.audio_shared() {
            Some(a) => a.clock(self.generation).unwrap_or(fallback),
            None => self.wall.1 + self.wall.0.elapsed().as_secs_f64(),
        }
    }

    fn cache_push(&mut self, f: &Arc<VideoFrame>) {
        if !self.cache.iter().any(|c| c.id == f.id) {
            if self.cache.len() >= CACHE_FRAMES {
                self.cache.pop_front();
            }
            self.cache.push_back(Arc::clone(f));
        }
    }

    fn show(&mut self, f: Arc<VideoFrame>) {
        self.cache_push(&f);
        self.current = Some(f);
        self.shown_generation = self.generation;
    }

    /// Shows the cached frame at `pts` if there is one.
    fn show_cached(&mut self, pts: f64) -> bool {
        let Some(f) = self.cache.iter().find(|f| (f.pts - pts).abs() < 1e-4) else {
            return false;
        };
        let f = Arc::clone(f);
        self.show(f);
        self.stepped = true;
        self.stats.cache_hits += 1;
        true
    }

    /// The pts `delta` frames away from the current one, from the index.
    fn neighbour(&self, delta: isize) -> Option<f64> {
        let pts = self.current_pts()?;
        let i = self.index()?;
        let n = i.frame_at_or_before(pts)?.checked_add_signed(delta)?;
        i.frames.get(n).copied()
    }

    /// Next frame: from the cache, else the decoder queue. Returns the
    /// target pts when the index knows it.
    pub fn step_forward(&mut self) -> Option<f64> {
        self.set_playing(false);
        let target = self.neighbour(1);
        if !target.is_some_and(|t| self.show_cached(t)) {
            self.pending_step = true;
        }
        target
    }

    /// Previous frame: from the cache, else an exact seek.
    pub fn step_back(&mut self) -> Option<f64> {
        self.set_playing(false);
        let target = self.neighbour(-1)?;
        if !self.show_cached(target) {
            self.seek(target);
        }
        Some(target)
    }

    /// Picks the frame to show from the decoder queue.
    fn pump(&mut self) {
        let queue = Arc::clone(&self.dec.queue);
        let mut q = queue.lock().unwrap();
        // Frames of an older generation wait for the decoder to drop or
        // re-tag them when it takes the seek.
        if q.front().is_some_and(|f| f.generation != self.generation) {
            return;
        }
        if !self.landed() {
            while let Some(f) = q.pop_front() {
                let f = Arc::new(f);
                if f.prefetch {
                    self.cache_push(&f);
                    continue;
                }
                if let Some(t) = f.seek {
                    self.stats.last_seek = Some(t);
                }
                self.show(f);
                self.wall = (Instant::now(), self.seek_target);
                return;
            }
            return;
        }
        if self.want_play {
            if let Some(a) = self.audio_shared() {
                a.playing.store(true, Ordering::Relaxed);
            }
            let clock = self.clock();
            let mut shown = None;
            let mut popped = 0u64;
            while q.front().is_some_and(|f| f.pts <= clock + 0.002) {
                shown = q.pop_front();
                popped += 1;
            }
            if let Some(f) = shown {
                self.stats
                    .on_present(f.pts, clock, popped - 1, self.dec.info.frame_dur);
                self.show(Arc::new(f));
            } else if q.is_empty()
                && self
                    .current_pts()
                    .is_some_and(|p| clock > p + 2.0 * self.dec.info.frame_dur)
            {
                self.stats.starved_paints += 1;
            }
        } else if self.pending_step {
            let pts = self.current_pts().unwrap_or(f64::MIN);
            while q.front().is_some_and(|f| f.pts <= pts + 1e-4) {
                q.pop_front();
            }
            if let Some(f) = q.pop_front() {
                self.pending_step = false;
                self.show(Arc::new(f));
                self.stepped = true;
            }
        }
    }

    /// Re-renders subtitles for the current frame when libass says
    /// something changed (or the output size did).
    fn update_subs(&mut self, frame_px: (u32, u32)) {
        let pts = self.current_pts();
        let (Some(subs), Some(pts)) = (self.subs.as_mut(), pts) else {
            return;
        };
        let ms = (pts * 1000.0).round() as i64;
        let resized = subs.set_frame_size(frame_px.0 as i32, frame_px.1 as i32);
        if !resized && self.sub_rendered_ms == Some(ms) {
            return;
        }
        self.sub_rendered_ms = Some(ms);
        let start = Instant::now();
        let mut builder = None;
        let mut images = 0;
        let generation = self.sub_generation + 1;
        let changed = subs.render(ms, resized, |img| {
            images += 1;
            builder
                .get_or_insert_with(|| AtlasBuilder::new(generation, frame_px))
                .add(&img);
        });
        if changed {
            let frame = builder
                .map(AtlasBuilder::finish)
                .unwrap_or_else(|| SubFrame::empty_at(generation, frame_px));
            self.sub_generation = generation;
            self.sub_frame = Arc::new(frame);
            self.stats
                .ass_changed_ms
                .push(start.elapsed().as_secs_f64() * 1e3);
            self.stats.ass_images.push(images);
        } else {
            self.stats
                .ass_unchanged_ms
                .push(start.elapsed().as_secs_f64() * 1e3);
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        let (space, left, right, shift) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Space),
                i.key_pressed(egui::Key::ArrowLeft),
                i.key_pressed(egui::Key::ArrowRight),
                i.modifiers.shift,
            )
        });
        if space {
            self.set_playing(!self.want_play);
        }
        let pts = self.current_pts().unwrap_or(self.seek_target);
        match (left, right, shift) {
            (true, _, true) => self.seek(pts - 5.0),
            (_, true, true) => self.seek(pts + 5.0),
            (true, _, false) => {
                self.step_back();
            }
            (_, true, false) => {
                self.step_forward();
            }
            _ => {}
        }
        ui.horizontal(|ui| {
            if ui
                .button(if self.want_play { "Pause" } else { "Play" })
                .clicked()
            {
                self.set_playing(!self.want_play);
            }
            if ui.button("<|").clicked() {
                self.step_back();
            }
            if ui.button("|>").clicked() {
                let _ = self.step_forward();
            }
            let mut pos = pts;
            ui.spacing_mut().slider_width = (ui.available_width() - 120.0).max(100.0);
            let slider =
                egui::Slider::new(&mut pos, 0.0..=self.dec.info.duration).show_value(false);
            if ui.add(slider).changed() {
                self.seek(pos);
            }
            ui.monospace(format!("{pts:8.3}s"));
        });
    }
}

impl eframe::App for Spike {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.pump();
        if let Some(mut b) = self.bench.take() {
            if b.drive(self) {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                self.bench = Some(b);
            }
        }
        egui::Panel::right("stats").min_size(300.0).show(ui, |ui| {
            bench::stats_panel(ui, self);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            self.controls(ui);
            let avail = ui.available_size();
            let aspect = self.dec.info.width as f32 / self.dec.info.height.max(1) as f32;
            let size = if avail.x / avail.y > aspect {
                egui::vec2(avail.y * aspect, avail.y)
            } else {
                egui::vec2(avail.x, avail.x / aspect)
            };
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            let ppp = ui.ctx().pixels_per_point();
            let px = (
                (rect.width() * ppp).round() as u32,
                (rect.height() * ppp).round() as u32,
            );
            self.update_subs(px);
            ui.painter().add(egui_wgpu::Callback::new_paint_callback(
                rect,
                VideoCallback {
                    frame: self.current.clone(),
                    subs: Arc::clone(&self.sub_frame),
                },
            ));
        });
        if self.want_play || self.bench.is_some() || !self.landed() || self.pending_step {
            ui.ctx().request_repaint();
        }
    }
}
