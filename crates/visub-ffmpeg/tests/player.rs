//! The playback player, run without audio output so the wall clock
//! drives it (as on a machine without a sound device), or with a
//! simulated device for the audio clock. Ported in spirit
//! from bubblesub2's mpv-backed playback tests: start-up is asynchronous,
//! seeks are exact, playing reaches the end and pauses there.

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use visub_core::event_hook::Outbox;
use visub_core::media::backend::{MediaError, Player, PlayerCommand, PlayerEvent};
use visub_ffmpeg::{AudioOutput, FfmpegPlayer, PlayerOptions};

const QUIET: PlayerOptions = PlayerOptions {
    audio: AudioOutput::None,
    queue: 8,
    held: 4,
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
