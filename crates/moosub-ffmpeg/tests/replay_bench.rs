//! Figures for replaying a region and for seeking, on a file named by
//! `MOOSUB_BENCH_MEDIA`: how long a seek takes to show its frame, and how
//! late the frames of a replay come. Ignored: run it by hand with
//! `cargo test -p moosub-ffmpeg --test replay_bench -- --ignored --nocapture`.

use std::ops::RangeInclusive;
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
    cache_mib: 1024,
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
    target: Option<&RangeInclusive<i64>>,
    done: impl Fn(&PlayerEvent) -> bool,
) -> (Vec<(Instant, PlayerEvent)>, Landed) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut seen = Vec::new();
    let mut outbox = Outbox::new();
    let mut landed = None;
    loop {
        player.poll_events(&mut outbox);
        let now = Instant::now();
        if let (None, Some(span), Some(frame)) = (landed, target, player.frame()) {
            let new = before.is_none_or(|old| !Arc::ptr_eq(old, &frame));
            if new && span.contains(&frame.pts_ms) {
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

/// Where the boundary seeks of [`boundary_seek_figures`] go.
const BOUNDARIES: [i64; 6] = [25_010, 27_330, 29_500, 31_480, 40_000, 40_900];

/// How long a seek to `ms` takes to show its frame.
fn seek_time(player: &mut FfmpegPlayer, ms: i64) -> Option<Duration> {
    let before = player.frame();
    let sent = Instant::now();
    player.apply(PlayerCommand::Seek(ms));
    let (_, landed) = events_until(player, before.as_ref(), Some(&(ms - 42..=ms)), |e| {
        *e == PlayerEvent::Position(ms)
    });
    landed.map(|at| at.duration_since(sent))
}

/// A boundary seek (`;` and `'`) cold, with no cache, against the same
/// seeks once the frames there are warm.
#[test]
#[ignore = "needs MOOSUB_BENCH_MEDIA"]
fn boundary_seek_figures() {
    let Some(path) = media() else { return };
    let cold_options = PlayerOptions {
        cache_mib: 0,
        ..OPTIONS
    };
    let mut player = FfmpegPlayer::spawn(&path, cold_options).unwrap();
    events_until(&mut player, None, None, |e| {
        matches!(e, PlayerEvent::BackendCreated)
    });
    for ms in BOUNDARIES {
        println!(
            "cold  seek to {ms}: first frame shown after {:?}",
            seek_time(&mut player, ms)
        );
    }
    player.stop();
    drop(player);

    let warm_options = PlayerOptions {
        cache_mib: 2048,
        ..OPTIONS
    };
    let mut player = FfmpegPlayer::spawn(&path, warm_options).unwrap();
    events_until(&mut player, None, None, |e| {
        matches!(e, PlayerEvent::BackendCreated)
    });
    // as the editor hints when a subtitle is selected
    let hinted = Instant::now();
    player.apply(PlayerCommand::Warm(BOUNDARIES.map(Some)));
    let covered = |player: &FfmpegPlayer| {
        let ranges = player.warm_ranges();
        BOUNDARIES
            .iter()
            .all(|ms| ranges.iter().any(|range| range.contains(ms)))
    };
    let mut outbox = Outbox::new();
    while !covered(&player) && hinted.elapsed() < Duration::from_secs(60) {
        player.poll_events(&mut outbox);
        outbox.clear();
        std::thread::sleep(Duration::from_millis(5));
    }
    println!(
        "warm: boundaries covered after {:?}, ranges {:?}",
        hinted.elapsed(),
        player.warm_ranges()
    );
    for ms in BOUNDARIES {
        println!(
            "warm  seek to {ms}: first frame shown after {:?}",
            seek_time(&mut player, ms)
        );
    }
    player.stop();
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
            let (seen, landed) = events_until(
                &mut player,
                before.as_ref(),
                Some(&(start - 42..=start)),
                |e| *e == PlayerEvent::Paused(true),
            );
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
    let (_, landed) = events_until(
        &mut player,
        before.as_ref(),
        Some(&(last - 42..=last)),
        |_| true,
    );
    let reached = landed.map(|at| at.duration_since(sent));
    println!("held key: 15 seeks over {held:?}, last shown after {reached:?}");
    player.stop();
}

/// Plays `[at - 500, at]` as `play_region_around --before` does: how long
/// until its first frame shows, and until it ends.
fn play_before(player: &mut FfmpegPlayer, at: i64) -> (Option<Duration>, Duration) {
    let start = at - 500;
    let sent = Instant::now();
    let before = player.frame();
    player.apply(PlayerCommand::RangeEnd(Some(at)));
    player.apply(PlayerCommand::Seek(start));
    player.apply(PlayerCommand::Paused(false));
    let (_, landed) = events_until(player, before.as_ref(), Some(&(start - 42..=at)), |e| {
        *e == PlayerEvent::Paused(true)
    });
    (landed.map(|t| t.duration_since(sent)), sent.elapsed())
}

/// A long line selected, then Alt+1 and Alt+3 in turns: the half second
/// before its start, then before its end. `MOOSUB_BENCH_LINE` is the
/// line's `start,end` in ms; `MOOSUB_BENCH_REACT` how long after the
/// selection the first key comes (ms, default 300).
#[test]
#[ignore = "needs MOOSUB_BENCH_MEDIA"]
fn alternate_boundaries_figures() {
    let Some(path) = media() else { return };
    let line = std::env::var("MOOSUB_BENCH_LINE").unwrap_or_else(|_| "285327,289414".into());
    let (start, end) = line.split_once(',').unwrap();
    let (start, end): (i64, i64) = (start.parse().unwrap(), end.parse().unwrap());
    let react = std::env::var("MOOSUB_BENCH_REACT").map_or(300, |ms| ms.parse().unwrap());
    let mut player = FfmpegPlayer::spawn(&path, OPTIONS).unwrap();
    events_until(&mut player, None, None, |e| {
        matches!(e, PlayerEvent::BackendCreated)
    });
    // the selection: the follow seek, then the hint
    let selected = Instant::now();
    player.apply(PlayerCommand::Paused(true));
    let shown = seek_time(&mut player, start);
    player.apply(PlayerCommand::Warm([
        Some(start),
        Some(end),
        None,
        None,
        None,
        None,
    ]));
    println!("select: frame at the start shown after {shown:?}");
    let mut outbox = Outbox::new();
    let mut last = Vec::new();
    while selected.elapsed() < Duration::from_millis(react) {
        let now = player.warm_ranges();
        if *now != *last {
            println!("warm after {:?}: {now:?}", selected.elapsed());
            last = now.to_vec();
        }
        player.poll_events(&mut outbox);
        outbox.clear();
        std::thread::sleep(Duration::from_millis(5));
    }
    for round in 0..6 {
        let at = if round % 2 == 0 { start } else { end };
        let (first, done) = play_before(&mut player, at);
        println!("round {round} before {at}: first frame {first:?}, ended after {done:?}");
    }
    player.stop();
}
