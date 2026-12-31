//! The video band's decode, exact ([`FfmpegSource::open`]) against
//! rough ([`FfmpegSource::open_preview`]), on a file named by
//! `MOOSUB_BENCH_MEDIA`: frames a second, CPU time a frame, how far the
//! stripes and thumbnails differ and which scene cuts each finds.
//! Ignored: run it by hand with `cargo test --release -p moosub-ffmpeg
//! --test band_bench -- --ignored --nocapture`; `BAND_START` and
//! `BAND_COUNT` pick the frames (15000 and 2000 by default).

use std::path::{Path, PathBuf};
use std::time::Instant;

use moosub_core::media::backend::MediaError;
use moosub_core::media::bin_cache::ComputeBin;
use moosub_core::media::scene_changes::SceneChanges;
use moosub_core::media::video_band::{STRIPE_LEN, THUMB_LEN, VideoBandBins};
use moosub_ffmpeg::FfmpegSource;

fn env(name: &str, default: &str) -> usize {
    std::env::var(name)
        .unwrap_or_else(|_| default.to_owned())
        .parse()
        .unwrap()
}

/// The process's CPU seconds so far, all threads (Linux only).
fn cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    let fields: Vec<&str> = stat[stat.rfind(')').unwrap() + 2..].split(' ').collect();
    let ticks: u32 = fields[11].parse::<u32>().unwrap() + fields[12].parse::<u32>().unwrap();
    // the kernel's USER_HZ
    f64::from(ticks) / 100.0
}

struct Run {
    stripes: Vec<u8>,
    thumbs: Vec<u8>,
    cuts: Vec<usize>,
}

fn run(
    name: &str,
    open: fn(&Path) -> Result<FfmpegSource, MediaError>,
    media: &Path,
    start: usize,
    count: usize,
) -> Run {
    let mut bins = VideoBandBins::new(open(media).unwrap());
    let mut parts = vec![vec![0; STRIPE_LEN], vec![0; THUMB_LEN]];
    let (mut stripes, mut thumbs) = (Vec::new(), Vec::new());
    bins.compute(start, &mut parts); // the seek, untimed
    let (wall, cpu) = (Instant::now(), cpu_seconds());
    for frame in start..start + count {
        for part in &mut parts {
            part.fill(0);
        }
        bins.compute(frame, &mut parts);
        stripes.extend_from_slice(&parts[0]);
        thumbs.extend_from_slice(&parts[1]);
    }
    let (wall, cpu) = (wall.elapsed().as_secs_f64(), cpu_seconds() - cpu);
    let mut cuts = Vec::new();
    SceneChanges::new().find(&thumbs, THUMB_LEN, &vec![true; count], &mut cuts);
    for cut in &mut cuts {
        *cut += start;
    }
    let frames = f64::from(u32::try_from(count).unwrap());
    println!(
        "{name}: {:.1} frames/s, {:.2} ms CPU a frame, {} cuts",
        frames / wall,
        cpu * 1000.0 / frames,
        cuts.len()
    );
    Run {
        stripes,
        thumbs,
        cuts,
    }
}

/// Mean and largest absolute difference of `a` and `b`.
fn difference(a: &[u8], b: &[u8]) -> (f64, u8) {
    let total: u64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| u64::from(x.abs_diff(*y)))
        .sum();
    let largest = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max();
    let len = f64::from(u32::try_from(a.len()).unwrap());
    #[expect(clippy::cast_precision_loss, reason = "a sum of bytes")]
    let mean = total as f64 / len;
    (mean, largest.unwrap_or(0))
}

#[test]
#[ignore = "needs MOOSUB_BENCH_MEDIA; run by hand"]
fn band_decode() {
    let media = PathBuf::from(std::env::var("MOOSUB_BENCH_MEDIA").expect("MOOSUB_BENCH_MEDIA"));
    let (start, count) = (env("BAND_START", "15000"), env("BAND_COUNT", "2000"));
    let exact = run("exact", FfmpegSource::open, &media, start, count);
    let rough = run("preview", FfmpegSource::open_preview, &media, start, count);
    let (mean, largest) = difference(&exact.stripes, &rough.stripes);
    println!("stripes differ by {mean:.2} on average, {largest} at most");
    let (mean, largest) = difference(&exact.thumbs, &rough.thumbs);
    println!("thumbnails differ by {mean:.2} on average, {largest} at most");
    let added: Vec<_> = rough
        .cuts
        .iter()
        .filter(|c| !exact.cuts.contains(c))
        .collect();
    let lost: Vec<_> = exact
        .cuts
        .iter()
        .filter(|c| !rough.cuts.contains(c))
        .collect();
    println!("cuts added {added:?}, lost {lost:?}");
}
