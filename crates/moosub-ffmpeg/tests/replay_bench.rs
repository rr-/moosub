//! Figures for replaying a region and for seeking, on a file named by
//! `MOOSUB_BENCH_MEDIA`: how long a seek takes to show its frame, and how
//! late the frames of a replay come. Ignored: run it by hand with
//! `cargo test -p moosub-ffmpeg --test replay_bench -- --ignored --nocapture`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use moosub_core::event_hook::Outbox;
use moosub_core::media::backend::{Player, PlayerCommand, PlayerEvent};
use moosub_core::media::video_frame::VideoFrame;
use moosub_ffmpeg::{AudioOutput, FfmpegPlayer, PlayerOptions};

const OPTIONS: PlayerOptions = PlayerOptions {
    audio: AudioOutput::Simulated,
    queue: 8,
    held: 4,
};

fn media() -> Option<PathBuf> {
    std::env::var_os("MOOSUB_BENCH_MEDIA").map(PathBuf::from)
}

/// When the frame shown last changed to one within a frame before `ms`.
type Landed = Option<Instant>;

/// Poll until `done`, at most 30 s; each event with when it came, and
/// when a frame at `target` other than `before` was first shown.
fn events_until(
    player: &mut FfmpegPlayer,
    before: Option<&Arc<VideoFrame>>,
    target: Option<i64>,
    done: impl Fn(&PlayerEvent) -> bool,
) -> (Vec<(Instant, PlayerEvent)>, Landed) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut seen = Vec::new();
    let mut outbox = Outbox::new();
    let mut landed = None;
    loop {
        player.poll_events(&mut outbox);
        let now = Instant::now();
        if let (None, Some(ms), Some(frame)) = (landed, target, player.frame()) {
            let new = before.is_none_or(|old| !Arc::ptr_eq(old, &frame));
            if new && (ms - 42..=ms).contains(&frame.pts_ms) {
                landed = Some(now);
            }
        }
        let mut found = false;
        for event in outbox.as_slice() {
            found |= done(event);
            seen.push((now, event.clone()));
        }
        outbox.clear();
        if (found && (target.is_none() || landed.is_some())) || now > deadline {
            return (seen, landed);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore = "needs MOOSUB_BENCH_MEDIA"]
fn replay_figures() {
    let Some(path) = media() else { return };
    let mut player = FfmpegPlayer::spawn(&path, OPTIONS).unwrap();
    events_until(&mut player, None, None, |e| {
        matches!(e, PlayerEvent::BackendCreated)
    });
    for start in [25_000, 29_500] {
        let end = start + 2000;
        for round in 0..4 {
            let sent = Instant::now();
            let before = player.frame();
            player.apply(PlayerCommand::RangeEnd(Some(end)));
            player.apply(PlayerCommand::Seek(start));
            player.apply(PlayerCommand::Paused(false));
            let ui = sent.elapsed();
            let (seen, landed) = events_until(&mut player, before.as_ref(), Some(start), |e| {
                *e == PlayerEvent::Paused(true)
            });
            let positions: Vec<(Instant, i64)> = seen
                .iter()
                .filter_map(|(at, e)| match e {
                    PlayerEvent::Position(ms) => Some((*at, *ms)),
                    _ => None,
                })
                .collect();
            let first = landed.map(|at| at.duration_since(sent));
            // lateness of each frame against the first frame after the
            // seek, as the clock would have it
            let mut late = 0;
            let mut worst = 0.0_f64;
            if let Some(&(t0, ms0)) = positions.iter().find(|(_, ms)| *ms > start) {
                for &(at, ms) in positions.iter().filter(|(_, ms)| *ms > start) {
                    #[expect(clippy::cast_precision_loss, reason = "ms")]
                    let due = (ms - ms0) as f64;
                    let came = at.duration_since(t0).as_secs_f64() * 1000.0;
                    let behind = came - due;
                    worst = worst.max(behind);
                    if behind > 42.0 {
                        late += 1;
                    }
                }
            }
            let frames = positions.iter().filter(|(_, ms)| *ms > start).count();
            println!(
                "start {start} round {round}: apply {ui:?}, first frame {first:?}, \
                 {frames} frames, {late} over a frame late, worst {worst:.0} ms"
            );
        }
    }
    // a held key: seeks every 33 ms, each to a new place
    let before = player.frame();
    let sent = Instant::now();
    let mut last = 0;
    for step in 0..15 {
        last = 31_000 + step * 700;
        player.apply(PlayerCommand::Paused(true));
        player.apply(PlayerCommand::Seek(last));
        std::thread::sleep(Duration::from_millis(33));
    }
    let held = sent.elapsed();
    let (_, landed) = events_until(&mut player, before.as_ref(), Some(last), |_| true);
    let reached = landed.map(|at| at.duration_since(sent));
    println!("held key: 15 seeks over {held:?}, last shown after {reached:?}");
    player.stop();
}
