//! The playback service and the player half of the video session.
//!
//! Python's service subscribes the active session to its `state_changed`
//! hook and the session's mpv events back to itself. Here nothing holds
//! the other: [`Playback`] is the state machine, and each call that
//! talks to a player takes the active session as a [`PlaybackTarget`]
//! (`None` when no video is open). Every change it makes is both applied
//! to the target and pushed into [`Playback::outbox`] for the owner to
//! dispatch, the way `state_changed` reached the widgets.
//!
//! [`PlayerSession`] is that target for a real [`Player`]: it makes the
//! player on first use, defers the pause a range end asks for to the
//! next [`PlayerSession::sync`] (Python's `request_pause_at`, safe to
//! call while handling the player's events), and polls its events.

use std::fmt;
use std::sync::Arc;

use crate::changes::Topic;
use crate::event_hook::Outbox;
use crate::media::backend::{MediaError, Player, PlayerCommand, PlayerEvent, WARM_TIMES};

/// The active video session as playback sees it.
pub trait PlaybackTarget {
    /// Whether the video's metadata loaded.
    fn is_ready(&self) -> bool;

    /// Whether a player exists yet.
    fn has_backend(&self) -> bool;

    /// The player's own pause state; `true` with no player.
    fn paused(&self) -> bool;

    /// Send `command` to the player, making it first if need be.
    fn apply(&mut self, command: PlayerCommand);

    /// Pause (and seek to `ms`, if given) at the next sync.
    fn request_pause_at(&mut self, ms: Option<i64>);

    /// Drop a pause `request_pause_at` queued and has not applied yet.
    fn cancel_pause_at(&mut self);
}

/// The active session, if any, for one call.
pub type Target<'a> = Option<&'a mut dyn PlaybackTarget>;

const MIN_SPEED: f64 = 0.1;
const MAX_SPEED: f64 = 4.0;

/// Playback state that outlives any one video: what the user set, and
/// the range playing.
#[derive(Debug)]
pub struct Playback {
    paused: bool,
    speed: f64,
    volume: u8,
    muted: bool,
    audio_track: Option<u32>,
    audio_delay_ms: i64,
    frame_cache_mib: usize,
    fonts_dir: Option<Arc<str>>,
    active_range_end_ms: Option<i64>,
    /// Where a preview range puts the playhead back once it has played.
    restore_ms: Option<i64>,
    /// Each change made, for the owner to dispatch.
    pub outbox: Outbox<PlayerCommand>,
}

impl Default for Playback {
    fn default() -> Self {
        Self::new()
    }
}

impl Playback {
    pub const fn new() -> Self {
        Self {
            paused: true,
            speed: 1.0,
            volume: 100,
            muted: false,
            audio_track: None,
            audio_delay_ms: 0,
            frame_cache_mib: 1024,
            fonts_dir: None,
            active_range_end_ms: None,
            restore_ms: None,
            outbox: Outbox::new(),
        }
    }

    pub const fn paused(&self) -> bool {
        self.paused
    }

    pub const fn speed(&self) -> f64 {
        self.speed
    }

    pub const fn volume(&self) -> u8 {
        self.volume
    }

    pub const fn muted(&self) -> bool {
        self.muted
    }

    /// The audio stream playing (from 1); `None` lets the player choose.
    pub const fn audio_track(&self) -> Option<u32> {
        self.audio_track
    }

    /// Positive plays the audio later.
    pub const fn audio_delay_ms(&self) -> i64 {
        self.audio_delay_ms
    }

    pub fn fonts_dir(&self) -> Option<&str> {
        self.fonts_dir.as_deref()
    }

    pub const fn active_range_end_ms(&self) -> Option<i64> {
        self.active_range_end_ms
    }

    /// Where the playing preview range will put the playhead back.
    pub const fn restore_ms(&self) -> Option<i64> {
        self.restore_ms
    }

    fn emit(&mut self, target: Target<'_>, command: PlayerCommand) {
        if let Some(target) = target {
            target.apply(command.clone());
        }
        self.outbox.push(command);
    }

    pub fn set_paused(&mut self, target: Target<'_>, value: bool) {
        if value != self.paused {
            self.paused = value;
            self.emit(target, PlayerCommand::Paused(value));
        }
    }

    /// Clamped to 0.1..=4; NaN is 4, as Python's `max(0.1, min(4.0, nan))`.
    pub fn set_speed(&mut self, target: Target<'_>, value: f64) {
        let value = if value.is_nan() {
            MAX_SPEED
        } else {
            value.clamp(MIN_SPEED, MAX_SPEED)
        };
        #[expect(clippy::float_cmp, reason = "an unchanged value is the same bits")]
        if value != self.speed {
            self.speed = value;
            self.emit(target, PlayerCommand::Speed(value));
        }
    }

    /// Clamped to 0..=100.
    pub fn set_volume(&mut self, target: Target<'_>, value: i64) {
        let value = u8::try_from(value.clamp(0, 100)).expect("clamped to 0..=100");
        if value != self.volume {
            self.volume = value;
            self.emit(target, PlayerCommand::Volume(value));
        }
    }

    pub fn set_muted(&mut self, target: Target<'_>, value: bool) {
        if value != self.muted {
            self.muted = value;
            self.emit(target, PlayerCommand::Muted(value));
        }
    }

    pub fn set_audio_track(&mut self, target: Target<'_>, value: Option<u32>) {
        if value != self.audio_track {
            self.audio_track = value;
            self.emit(target, PlayerCommand::AudioTrack(value));
        }
    }

    pub fn set_audio_delay_ms(&mut self, target: Target<'_>, value: i64) {
        if value != self.audio_delay_ms {
            self.audio_delay_ms = value;
            self.emit(target, PlayerCommand::AudioDelayMs(value));
        }
    }

    /// Sets the player's memory for kept decoded frames, `mib` (negative
    /// counts as none).
    pub fn set_frame_cache_mib(&mut self, target: Target<'_>, mib: i64) {
        let mib = usize::try_from(mib).unwrap_or(0);
        if mib != self.frame_cache_mib {
            self.frame_cache_mib = mib;
            self.emit(target, PlayerCommand::FrameCache(mib));
        }
    }

    /// Tells a running player where seeks are likely next, `times` most
    /// likely first. Makes no player, and is no change to dispatch.
    pub fn warm(&mut self, target: Target<'_>, times: [Option<i64>; WARM_TIMES]) {
        if let Some(target) = target.filter(|target| target.has_backend()) {
            target.apply(PlayerCommand::Warm(times));
        }
    }

    pub fn set_fonts_dir(&mut self, target: Target<'_>, value: Option<&str>) {
        if value != self.fonts_dir.as_deref() {
            self.fonts_dir = value.map(Arc::from);
            self.emit(target, PlayerCommand::FontsDir(self.fonts_dir.clone()));
        }
    }

    pub fn adjust_speed(&mut self, target: Target<'_>, delta: f64) {
        self.set_speed(target, self.speed + delta);
    }

    pub fn adjust_volume(&mut self, target: Target<'_>, delta: i64) {
        self.set_volume(target, i64::from(self.volume) + delta);
    }

    pub fn toggle_mute(&mut self, target: Target<'_>) {
        self.set_muted(target, !self.muted);
    }

    /// Resume or pause; `false` with no ready video.
    pub fn toggle_pause(&mut self, target: Target<'_>) -> bool {
        let paused = self.paused;
        self.set_paused_by_hand(target, !paused)
    }

    pub fn pause(&mut self, target: Target<'_>) -> bool {
        self.set_paused_by_hand(target, true)
    }

    pub fn resume(&mut self, target: Target<'_>) -> bool {
        self.set_paused_by_hand(target, false)
    }

    fn set_paused_by_hand(&mut self, target: Target<'_>, value: bool) -> bool {
        let Some(target) = target.filter(|target| target.is_ready()) else {
            return false;
        };
        // pausing or resuming by hand takes over from a playing range: its
        // end, a pause it queued on reaching it (which would otherwise land
        // on the next sync, often the one after this very key, and pause
        // again what the user just resumed) and where it would go back to
        target.cancel_pause_at();
        if self.active_range_end_ms.is_some() || self.restore_ms.is_some() {
            self.active_range_end_ms = None;
            self.restore_ms = None;
            self.emit(Some(&mut *target), PlayerCommand::RangeEnd(None));
        }
        self.set_paused(Some(target), value);
        true
    }

    /// Jump to `ms` (at least 0), dropping a playing range; `false` with
    /// no ready video.
    pub fn seek(&mut self, target: Target<'_>, ms: i64, pause: bool) -> bool {
        let Some(target) = target.filter(|target| target.is_ready()) else {
            return false;
        };
        self.active_range_end_ms = None;
        self.restore_ms = None;
        self.emit(Some(&mut *target), PlayerCommand::RangeEnd(None));
        if pause {
            self.set_paused(Some(&mut *target), true);
        }
        self.emit(Some(target), PlayerCommand::Seek(ms.max(0)));
        true
    }

    /// Play from `start_ms` to `end_ms` and pause there, or, given
    /// `restore_ms`, back at `restore_ms`: a preview that leaves the
    /// playhead where it was. `None` for `end_ms` plays on.
    pub fn play_range(
        &mut self,
        target: Target<'_>,
        start_ms: i64,
        end_ms: Option<i64>,
        restore_ms: Option<i64>,
    ) -> bool {
        let Some(target) = target.filter(|target| target.is_ready()) else {
            return false;
        };
        self.restore_ms = end_ms.and(restore_ms);
        self.active_range_end_ms = end_ms.map(|end| end.max(start_ms));
        // the backend stops at the end itself, if it can
        let end = self.active_range_end_ms;
        self.emit(Some(&mut *target), PlayerCommand::RangeEnd(end));
        self.emit(Some(&mut *target), PlayerCommand::Seek(start_ms.max(0)));
        if self.paused {
            self.set_paused(Some(target), false);
        } else {
            // already playing: still unpause after the seek, to start it
            self.emit(Some(target), PlayerCommand::Paused(false));
        }
        true
    }

    fn session_commands(&self) -> [PlayerCommand; 4] {
        [
            PlayerCommand::AudioTrack(self.audio_track),
            PlayerCommand::AudioDelayMs(self.audio_delay_ms),
            PlayerCommand::FrameCache(self.frame_cache_mib),
            PlayerCommand::FontsDir(self.fonts_dir.clone()),
        ]
    }

    /// The active session changed to `target`. Its pause state is
    /// adopted as it is (syncing from it, not commanding it, so no player
    /// is made for it); one that already has a player gets what the user
    /// set meanwhile on another.
    pub fn session_changed(&mut self, target: Target<'_>) {
        self.active_range_end_ms = None;
        let Some(target) = target else {
            self.paused = true;
            return;
        };
        self.paused = target.paused();
        if target.has_backend() {
            for command in [
                PlayerCommand::Speed(self.speed),
                PlayerCommand::Volume(self.volume),
                PlayerCommand::Muted(self.muted),
            ]
            .into_iter()
            .chain(self.session_commands())
            {
                target.apply(command);
            }
        }
    }

    /// Take in what the active session's player reported; returns what
    /// changed, for the owner's change bus.
    pub fn handle_event(&mut self, target: &mut dyn PlaybackTarget, event: &PlayerEvent) -> Topic {
        match *event {
            PlayerEvent::Paused(paused) => self.paused = paused,
            PlayerEvent::Speed(speed) => self.speed = speed,
            PlayerEvent::Volume(volume) => self.volume = volume,
            PlayerEvent::Muted(muted) => self.muted = muted,
            // the session keeps the error; the owner shows it; and the
            // video band shows the frames kept decoded
            PlayerEvent::Error(_) | PlayerEvent::WarmChanged | PlayerEvent::Opened => {
                return Topic::MEDIA;
            }
            PlayerEvent::EndOfFile => {
                // the player holds the last frame, paused
                self.paused = true;
                self.active_range_end_ms = None;
                self.restore_ms = None;
            }
            PlayerEvent::BackendCreated => {
                for command in [
                    PlayerCommand::Paused(self.paused),
                    PlayerCommand::Speed(self.speed),
                    PlayerCommand::Volume(self.volume),
                    PlayerCommand::Muted(self.muted),
                ]
                .into_iter()
                .chain(self.session_commands())
                {
                    target.apply(command);
                }
                return Topic::PLAYBACK | Topic::MEDIA;
            }
            PlayerEvent::Position(ms) => {
                if self.active_range_end_ms.is_some_and(|end| ms.max(0) >= end) {
                    self.active_range_end_ms = None;
                    self.paused = true;
                    // pause where it is; seeking back to the exact end
                    // made the playhead (and picture) jump
                    target.request_pause_at(None);
                    if let Some(restore) = self.restore_ms.take() {
                        self.emit(Some(target), PlayerCommand::Seek(restore));
                    }
                }
            }
        }
        Topic::PLAYBACK
    }
}

/// A pause a range end queued for the next sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PauseAt {
    Here,
    At(i64),
}

type MakePlayer<P> = Box<dyn FnMut() -> Result<P, MediaError>>;

/// One video's player, made on first use.
pub struct PlayerSession<P> {
    make: MakePlayer<P>,
    player: Option<P>,
    ready: bool,
    pending_pause: Option<PauseAt>,
    /// Why the player could not be made, or the last error it reported.
    pub error: Option<MediaError>,
}

impl<P> fmt::Debug for PlayerSession<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlayerSession")
            .field("has_player", &self.player.is_some())
            .field("ready", &self.ready)
            .field("pending_pause", &self.pending_pause)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl<P: Player> PlayerSession<P> {
    /// `ready` says whether the video's metadata loaded; `make` makes the
    /// player when playback first needs it, on the core thread, so it
    /// must return at once: it hands back a handle and leaves opening the
    /// file and the audio device to the player's own thread, which
    /// reports [`PlayerEvent::BackendCreated`] (or
    /// [`PlayerEvent::Error`]) through [`Player::poll_events`] when done.
    /// An `Err` from `make` itself is for what is known at once, such as
    /// no backend being built in.
    pub fn new(ready: bool, make: impl FnMut() -> Result<P, MediaError> + 'static) -> Self {
        Self {
            make: Box::new(make),
            player: None,
            ready,
            pending_pause: None,
            error: None,
        }
    }

    /// The video's metadata loaded after all (`true`) or failed to: see
    /// [`PlayerSession::new`].
    pub const fn set_ready(&mut self, ready: bool) {
        self.ready = ready;
    }

    pub const fn player(&self) -> Option<&P> {
        self.player.as_ref()
    }

    /// The player, if made, to hand it what isn't a [`PlayerCommand`].
    pub const fn player_mut(&mut self) -> Option<&mut P> {
        self.player.as_mut()
    }

    pub fn position_ms(&self) -> Option<i64> {
        self.player.as_ref().and_then(Player::position_ms)
    }

    fn ensure_player(&mut self) -> Option<&mut P> {
        if self.player.is_none() {
            match (self.make)() {
                Ok(player) => self.player = Some(player),
                Err(error) => {
                    self.error = Some(error);
                    return None;
                }
            }
        }
        self.player.as_mut()
    }

    /// The frontend's poll: make the player if need be and apply the
    /// pause a range end queued.
    pub fn sync(&mut self) {
        if !self.ready {
            return;
        }
        let pending = self.pending_pause.take();
        let Some(player) = self.ensure_player() else {
            return;
        };
        match pending {
            Some(PauseAt::Here) => player.apply(PlayerCommand::Paused(true)),
            Some(PauseAt::At(ms)) => {
                player.apply(PlayerCommand::Paused(true));
                player.apply(PlayerCommand::Seek(ms));
            }
            None => {}
        }
    }

    /// Move the player's events since the last poll into `out`, keeping
    /// the last error it reported in [`PlayerSession::error`].
    pub fn poll_events(&mut self, out: &mut Outbox<PlayerEvent>) {
        let Some(player) = self.player.as_mut() else {
            return;
        };
        let start = out.len();
        player.poll_events(out);
        if let Some(error) = out.as_slice()[start..]
            .iter()
            .rev()
            .find_map(|event| match event {
                PlayerEvent::Error(error) => Some(error),
                _ => None,
            })
        {
            self.error = Some(error.clone());
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut player) = self.player.take() {
            player.stop();
        }
    }
}

impl<P: Player> PlaybackTarget for PlayerSession<P> {
    fn is_ready(&self) -> bool {
        self.ready
    }

    fn has_backend(&self) -> bool {
        self.player.is_some()
    }

    fn paused(&self) -> bool {
        self.player.as_ref().is_none_or(Player::paused)
    }

    fn apply(&mut self, command: PlayerCommand) {
        if let Some(player) = self.ensure_player() {
            player.apply(command);
        }
    }

    fn request_pause_at(&mut self, ms: Option<i64>) {
        self.pending_pause = Some(ms.map_or(PauseAt::Here, PauseAt::At));
    }

    fn cancel_pause_at(&mut self) {
        self.pending_pause = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::fake_media::FakePlayer;

    fn session() -> PlayerSession<FakePlayer> {
        PlayerSession::new(true, || Ok(FakePlayer::opened()))
    }

    fn player(session: &PlayerSession<FakePlayer>) -> &FakePlayer {
        session.player().expect("a player was made")
    }

    fn seeks(session: &PlayerSession<FakePlayer>) -> Vec<i64> {
        player(session)
            .commands
            .iter()
            .filter_map(|command| match command {
                PlayerCommand::Seek(ms) => Some(*ms),
                _ => None,
            })
            .collect()
    }

    /// The player reports `event`; playback handles it as the owner would.
    fn report(
        playback: &mut Playback,
        session: &mut PlayerSession<FakePlayer>,
        event: PlayerEvent,
    ) {
        session.player.as_mut().unwrap().pending.push_back(event);
        let mut out = Outbox::new();
        session.poll_events(&mut out);
        for event in out.as_slice() {
            playback.handle_event(session, event);
        }
    }

    #[test]
    fn a_range_pauses_where_the_playhead_passes_its_end() {
        let (mut playback, mut session) = (Playback::new(), session());
        assert!(playback.play_range(Some(&mut session), 1000, Some(2000), None));
        report(&mut playback, &mut session, PlayerEvent::Position(2100));
        session.sync();
        // paused where it got to: no seek back to the end, which made it jump
        assert_eq!(seeks(&session), [1000]);
        assert!(player(&session).paused);
        assert_eq!(playback.active_range_end_ms(), None);
    }

    #[test]
    fn resuming_right_after_a_range_ends_keeps_playing() {
        let (mut playback, mut session) = (Playback::new(), session());
        playback.play_range(Some(&mut session), 1000, Some(2000), None);
        report(&mut playback, &mut session, PlayerEvent::Position(2100));
        // the backend stops at the end itself
        report(&mut playback, &mut session, PlayerEvent::Paused(true));
        playback.toggle_pause(Some(&mut session)); // before the queued pause
        session.sync();
        assert!(!player(&session).paused);
        assert!(!playback.paused());
    }

    #[test]
    fn pausing_by_hand_drops_the_range() {
        let (mut playback, mut session) = (Playback::new(), session());
        playback.play_range(Some(&mut session), 1000, Some(2000), Some(500));
        playback.toggle_pause(Some(&mut session));
        playback.toggle_pause(Some(&mut session));
        assert_eq!(playback.active_range_end_ms(), None);
        assert_eq!(playback.restore_ms(), None);
        assert!(!player(&session).paused);
    }

    #[test]
    fn a_preview_range_puts_the_playhead_back_when_done() {
        let (mut playback, mut session) = (Playback::new(), session());
        playback.play_range(Some(&mut session), 1000, Some(2000), Some(7000));
        assert_eq!(playback.restore_ms(), Some(7000));
        report(&mut playback, &mut session, PlayerEvent::Position(2100));
        session.sync();
        assert_eq!(seeks(&session), [1000, 7000]);
        assert!(player(&session).paused);
        assert_eq!(playback.restore_ms(), None);
    }

    #[test]
    fn seeking_cancels_a_preview_ranges_way_back() {
        let (mut playback, mut session) = (Playback::new(), session());
        playback.play_range(Some(&mut session), 1000, Some(2000), Some(7000));
        playback.seek(Some(&mut session), 1500, false);
        assert_eq!(playback.restore_ms(), None);
    }

    #[test]
    fn a_pending_pause_is_applied_once_on_sync() {
        let (mut playback, mut session) = (Playback::new(), session());
        playback.play_range(Some(&mut session), 1500, Some(2500), None);
        session.sync();
        session.sync();
        assert_eq!(seeks(&session), [1500]);
    }

    #[test]
    fn nothing_plays_without_a_ready_video() {
        let mut playback = Playback::new();
        assert!(!playback.toggle_pause(None));
        assert!(!playback.seek(None, 10, false));
        let mut unready = PlayerSession::new(false, || Ok(FakePlayer::default()));
        assert!(!playback.play_range(Some(&mut unready), 0, Some(10), None));
        assert!(unready.player().is_none());
    }

    #[test]
    fn setters_clamp_and_are_idempotent() {
        let mut playback = Playback::new();
        playback.set_volume(None, 500);
        playback.set_speed(None, -3.0);
        assert_eq!(playback.volume(), 100);
        assert!((playback.speed() - 0.1).abs() < f64::EPSILON);
        assert_eq!(playback.outbox.as_slice(), [PlayerCommand::Speed(0.1)]);
        playback.outbox.clear();
        playback.set_volume(None, 100);
        playback.set_speed(None, 0.1);
        assert!(playback.outbox.is_empty());
    }

    #[test]
    fn adjusting_volume_speed_and_mute_reaches_the_player() {
        let (mut playback, mut session) = (Playback::new(), session());
        playback.adjust_volume(Some(&mut session), -15);
        playback.adjust_speed(Some(&mut session), 0.5);
        playback.toggle_mute(Some(&mut session));
        let commands = &player(&session).commands;
        assert_eq!(
            commands.as_slice(),
            [
                PlayerCommand::Volume(85),
                PlayerCommand::Speed(1.5),
                PlayerCommand::Muted(true),
            ]
        );
    }

    #[test]
    fn a_session_gets_no_player_just_for_becoming_active() {
        let mut playback = Playback::new();
        let mut session = session();
        playback.session_changed(Some(&mut session));
        assert!(session.player().is_none());
        assert!(playback.paused());
    }

    #[test]
    fn a_new_player_catches_up_with_the_settings() {
        let mut playback = Playback::new();
        playback.set_volume(None, 30);
        playback.set_audio_track(None, Some(2));
        let mut session = session();
        playback.seek(Some(&mut session), 0, false);
        let mut out = Outbox::new();
        session.poll_events(&mut out);
        assert_eq!(out.as_slice()[0], PlayerEvent::BackendCreated);
        let topic = playback.handle_event(&mut session, &PlayerEvent::BackendCreated);
        assert!(topic.intersects(Topic::MEDIA));
        let commands = &player(&session).commands;
        assert!(commands.contains(&PlayerCommand::Volume(30)));
        assert!(commands.contains(&PlayerCommand::AudioTrack(Some(2))));
    }

    #[test]
    fn a_reactivated_session_gets_what_was_set_meanwhile() {
        let mut playback = Playback::new();
        let (mut first, mut second) = (session(), session());
        playback.set_volume(Some(&mut first), 42);
        assert_eq!(player(&first).commands, [PlayerCommand::Volume(42)]);
        playback.session_changed(Some(&mut second));
        playback.set_volume(Some(&mut second), 77);
        playback.session_changed(Some(&mut first));
        assert!(player(&first).commands.contains(&PlayerCommand::Volume(77)));
        assert_eq!(playback.volume(), 77);
    }

    #[test]
    fn an_error_the_player_reports_is_kept() {
        let mut playback = Playback::new();
        let mut session = session();
        session.sync();
        let error = MediaError::Decode("bad subtitles".to_owned());
        report(
            &mut playback,
            &mut session,
            PlayerEvent::Error(error.clone()),
        );
        assert_eq!(session.error, Some(error));
    }

    #[test]
    fn the_end_of_the_file_pauses_and_drops_the_range() {
        let mut playback = Playback::new();
        let mut session = session();
        playback.play_range(Some(&mut session), 1000, Some(2000), None);
        let topic = playback.handle_event(&mut session, &PlayerEvent::EndOfFile);
        assert_eq!(topic, Topic::PLAYBACK);
        assert!(playback.paused());
        assert_eq!(playback.active_range_end_ms(), None);
    }

    #[test]
    fn a_player_that_cannot_start_leaves_an_error() {
        let mut playback = Playback::new();
        let mut session: PlayerSession<FakePlayer> =
            PlayerSession::new(true, || Err(MediaError::Unavailable("no mpv".to_owned())));
        playback.set_muted(Some(&mut session), true);
        assert!(session.player().is_none());
        assert_eq!(
            session.error,
            Some(MediaError::Unavailable("no mpv".to_owned()))
        );
        assert!(playback.muted());
    }
}
