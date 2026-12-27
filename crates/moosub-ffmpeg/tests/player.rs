//! The playback player, run without audio output so the wall clock
//! drives it (as on a machine without a sound device), or with a
//! simulated device for the audio clock. Ported in spirit
//! from bubblesub2's mpv-backed playback tests: start-up is asynchronous,
//! seeks are exact, playing reaches the end and pauses there.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use moosub_core::event_hook::Outbox;
use moosub_core::media::backend::{MediaError, Player, PlayerCommand, PlayerEvent};
use moosub_ffmpeg::{AudioOutput, FfmpegPlayer, PlayerOptions, Waker};

const QUIET: PlayerOptions = PlayerOptions {
    audio: AudioOutput::None,
    queue: 8,
    held: 4,
    cache_mib: 64,
};

/// Poll `player` until `done` says so of an event, or fail after 10 s;
/// returns every event seen.
fn wait_for(player: &mut FfmpegPlayer, done: impl Fn(&PlayerEvent) -> bool) -> Vec<PlayerEvent> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seen = Vec::new();
    let mut outbox = Outbox::new();
    loop {
        player.poll_events(&mut outbox);
        let mut found = false;
        for event in outbox.as_slice() {
            found |= done(event);
            seen.push(event.clone());
        }
        outbox.clear();
        if found {
            return seen;
        }
        assert!(Instant::now() < deadline, "timed out; saw {seen:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn started(path: &Path) -> FfmpegPlayer {
    started_with(path, QUIET)
}

fn started_with(path: &Path, options: PlayerOptions) -> FfmpegPlayer {
    let begun = Instant::now();
    let mut player = FfmpegPlayer::spawn(path, options).unwrap();
    assert!(
        begun.elapsed() < Duration::from_millis(100),
        "spawn blocked"
    );
    let seen = wait_for(&mut player, |e| matches!(e, PlayerEvent::BackendCreated));
    assert!(
        !seen.iter().any(|e| matches!(e, PlayerEvent::Error(_))),
        "{seen:?}"
    );
    wait_for(&mut player, |e| matches!(e, PlayerEvent::Position(0)));
    player
}

#[test]
fn a_player_starts_paused_on_the_first_frame() {
    let Some(path) = common::clip() else { return };
    let player = started(&path);
    assert!(player.paused());
    assert_eq!(player.position_ms(), Some(0));
    assert_eq!(player.frame().unwrap().pts_ms, 0);
}

#[test]
fn a_seek_shows_the_frame_at_or_before_the_target() {
    let Some(path) = common::clip() else { return };
    let mut player = started(&path);
    for (target, shown) in [(1000, 1000), (1010, 1000), (958, 958), (300, 292)] {
        player.apply(PlayerCommand::Seek(target));
        wait_for(&mut player, |e| *e == PlayerEvent::Position(target));
        assert_eq!(player.frame().unwrap().pts_ms, shown, "seek to {target}");
    }
}

#[test]
fn playing_reaches_the_end_and_holds_the_last_frame() {
    let Some(path) = common::clip() else { return };
    let mut player = started(&path);
    player.apply(PlayerCommand::Seek(1500));
    player.apply(PlayerCommand::Speed(4.0));
    player.apply(PlayerCommand::Paused(false));
    let seen = wait_for(&mut player, |e| *e == PlayerEvent::EndOfFile);
    assert!(seen.contains(&PlayerEvent::Speed(4.0)));
    assert!(seen.contains(&PlayerEvent::Paused(true)));
    let positions = positions(&seen);
    assert!(positions.is_sorted(), "{positions:?}");
    assert_eq!(positions.last(), Some(&1958));
    assert!(player.paused());
    assert_eq!(player.frame().unwrap().pts_ms, 1958);
}

fn positions(seen: &[PlayerEvent]) -> Vec<i64> {
    seen.iter()
        .filter_map(|e| match e {
            PlayerEvent::Position(ms) => Some(*ms),
            _ => None,
        })
        .collect()
}

#[test]
fn the_audio_clock_hands_over_when_the_sound_ends_first() {
    let Some(path) = common::short_audio() else {
        return;
    };
    let options = PlayerOptions {
        audio: AudioOutput::Simulated,
        ..QUIET
    };
    let mut player = started_with(&path, options);
    player.apply(PlayerCommand::Seek(600));
    player.apply(PlayerCommand::Paused(false));
    let seen = wait_for(&mut player, |e| *e == PlayerEvent::EndOfFile);
    assert!(
        !seen.iter().any(|e| matches!(e, PlayerEvent::Error(_))),
        "{seen:?}"
    );
    assert!(seen.contains(&PlayerEvent::Paused(true)));
    let positions = positions(&seen);
    assert!(positions.is_sorted(), "{positions:?}");
    assert!(
        positions.iter().any(|&ms| (1100..1900).contains(&ms)),
        "frames after the sound are shown: {positions:?}"
    );
    assert_eq!(positions.last(), Some(&1958));
    assert_eq!(player.frame().unwrap().pts_ms, 1958);
}

#[test]
fn a_range_end_pauses_there() {
    let Some(path) = common::clip() else { return };
    let mut player = started(&path);
    player.apply(PlayerCommand::Seek(500));
    player.apply(PlayerCommand::RangeEnd(Some(700)));
    player.apply(PlayerCommand::Speed(2.0));
    player.apply(PlayerCommand::Paused(false));
    wait_for(&mut player, |e| *e == PlayerEvent::Paused(true));
    let shown = player.frame().unwrap().pts_ms;
    assert!((708..=750).contains(&shown), "{shown}");
}

#[test]
fn a_range_end_pauses_there_with_sound() {
    let Some(path) = common::clip() else { return };
    let options = PlayerOptions {
        audio: AudioOutput::Simulated,
        ..QUIET
    };
    let mut player = started_with(&path, options);
    player.apply(PlayerCommand::RangeEnd(Some(700)));
    player.apply(PlayerCommand::Seek(500));
    player.apply(PlayerCommand::Paused(false));
    // the sound stops at 700, before the frame there is due: the clock
    // runs on to it all the same
    wait_for(&mut player, |e| *e == PlayerEvent::Paused(true));
    let shown = player.frame().unwrap().pts_ms;
    assert!((708..=750).contains(&shown), "{shown}");
}

#[test]
fn a_seek_moves_the_playhead_at_once_and_drops_older_positions() {
    let Some(path) = common::clip() else { return };
    let mut player = started(&path);
    player.apply(PlayerCommand::Paused(false));
    wait_for(
        &mut player,
        |e| matches!(e, PlayerEvent::Position(ms) if *ms > 200),
    );
    let begun = Instant::now();
    player.apply(PlayerCommand::Seek(1500));
    assert!(
        begun.elapsed() < Duration::from_millis(20),
        "the seek waited"
    );
    assert_eq!(player.position_ms(), Some(1500));
    player.apply(PlayerCommand::Paused(true));
    let seen = wait_for(&mut player, |e| *e == PlayerEvent::Paused(true));
    let positions = positions(&seen);
    assert_eq!(positions.first(), Some(&1500), "{positions:?}");
    assert!(positions.iter().all(|&ms| ms >= 1500), "{positions:?}");
}

#[test]
fn a_burst_of_seeks_lands_on_the_last() {
    let Some(path) = common::clip() else { return };
    let mut player = started(&path);
    let targets: Vec<i64> = (0..10).map(|step| 1900 - step * 150).collect();
    for &ms in &targets {
        player.apply(PlayerCommand::Seek(ms));
    }
    let last = *targets.last().unwrap();
    assert_eq!(player.position_ms(), Some(last));
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut outbox = Outbox::new();
    let mut seen = Vec::new();
    let there = |player: &FfmpegPlayer| {
        player
            .frame()
            .is_some_and(|frame| (last - 42..=last).contains(&frame.pts_ms))
    };
    while !there(&player) {
        assert!(Instant::now() < deadline, "never got there: {seen:?}");
        player.poll_events(&mut outbox);
        seen.extend(outbox.as_slice().iter().cloned());
        outbox.clear();
        std::thread::sleep(Duration::from_millis(2));
    }
    player.poll_events(&mut outbox);
    seen.extend(outbox.as_slice().iter().cloned());
    // the seeks replaced on the way are not reported
    assert!(positions(&seen).iter().all(|&ms| ms == last), "{seen:?}");
}

/// Poll until the player has warmed the whole clip.
fn warmed(player: &mut FfmpegPlayer) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut outbox = Outbox::new();
    while !player
        .warm_ranges()
        .first()
        .is_some_and(|range| range.start == 0 && range.end >= 1900)
    {
        assert!(Instant::now() < deadline, "{:?}", player.warm_ranges());
        player.poll_events(&mut outbox);
        outbox.clear();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn an_idle_player_warms_the_whole_clip_and_says_so() {
    let Some(path) = common::clip() else { return };
    let mut player = started(&path);
    let seen = wait_for(&mut player, |e| *e == PlayerEvent::WarmChanged);
    assert!(seen.contains(&PlayerEvent::WarmChanged));
    warmed(&mut player);
    assert_eq!(player.warm_ranges().len(), 1);
}

#[test]
fn a_seek_into_a_warm_chunk_shows_the_kept_frame() {
    let Some(path) = common::clip() else { return };
    let mut player = started(&path);
    warmed(&mut player);
    let shown_at = |player: &mut FfmpegPlayer, ms: i64| {
        player.apply(PlayerCommand::Seek(ms));
        wait_for(player, |e| *e == PlayerEvent::Position(ms));
        player.frame().unwrap()
    };
    let first = shown_at(&mut player, 1100);
    shown_at(&mut player, 300);
    let again = shown_at(&mut player, 1100);
    assert!(Arc::ptr_eq(&first, &again), "decoded again");
    assert!((1058..=1100).contains(&first.pts_ms), "{}", first.pts_ms);
}

#[test]
fn playing_on_from_a_warm_seek_is_in_order_to_the_end() {
    let Some(path) = common::clip() else { return };
    let mut player = started(&path);
    warmed(&mut player);
    player.apply(PlayerCommand::RangeEnd(Some(1700)));
    player.apply(PlayerCommand::Seek(1000));
    player.apply(PlayerCommand::Paused(false));
    let seen = wait_for(&mut player, |e| *e == PlayerEvent::Paused(true));
    let times = positions(&seen);
    assert!(times.is_sorted(), "{times:?}");
    assert!(times.last().is_some_and(|&ms| ms >= 1700), "{times:?}");
    // frame by frame: none skipped
    assert!(times.windows(2).all(|w| w[1] - w[0] <= 42), "{times:?}");
}

#[test]
fn no_budget_keeps_nothing() {
    let Some(path) = common::clip() else { return };
    let options = PlayerOptions {
        cache_mib: 0,
        ..QUIET
    };
    let player = started_with(&path, options);
    std::thread::sleep(Duration::from_millis(400));
    assert!(player.warm_ranges().is_empty());
}

#[test]
fn settings_are_echoed_back() {
    let Some(path) = common::clip() else { return };
    let mut player = started(&path);
    player.apply(PlayerCommand::Volume(40));
    player.apply(PlayerCommand::Muted(true));
    let seen = wait_for(&mut player, |e| *e == PlayerEvent::Muted(true));
    assert!(seen.contains(&PlayerEvent::Volume(40)));
    player.apply(PlayerCommand::VideoCrop(None));
    player.load_subtitles("[Script Info]".into());
    assert_eq!(player.subtitles().map(|s| &**s), Some("[Script Info]"));
}

#[test]
fn a_waking_player_wakes_the_frontend_for_each_event() {
    let woken = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&woken);
    let wake: Waker = Arc::new(move || {
        counter.fetch_add(1, Ordering::Relaxed);
    });
    let mut player =
        FfmpegPlayer::spawn_waking(Path::new("no such file.mkv"), QUIET, wake).unwrap();
    let seen = wait_for(&mut player, |e| matches!(e, PlayerEvent::Error(_)));
    assert_eq!(woken.load(Ordering::Relaxed), seen.len());
}

#[test]
fn a_missing_file_reports_an_error_later() {
    let begun = Instant::now();
    let mut player = FfmpegPlayer::spawn(Path::new("no such file.mkv"), QUIET).unwrap();
    assert!(begun.elapsed() < Duration::from_millis(100));
    let seen = wait_for(&mut player, |e| matches!(e, PlayerEvent::Error(_)));
    assert!(
        matches!(
            seen.last(),
            Some(PlayerEvent::Error(MediaError::NotFound(_)))
        ),
        "{seen:?}"
    );
    player.stop();
}
