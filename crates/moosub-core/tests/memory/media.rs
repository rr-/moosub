//! Memory budgets for the media logic (round "media").
//!
//! Polling the player for its position and handling that position must
//! not allocate: the editor does it every frame while playing. Filling a
//! spectrogram bin must not allocate once its scratch is warm, and what a
//! bin cache keeps is its bins and little else. Each budget sits at or a
//! little above the number measured when it was written (noted beside
//! it).
//!
//! The crate's fake backend is test-only, so this file has its own.

use crate::common;

use std::ops::Range;
use std::sync::Arc;

use moosub_core::event_hook::Outbox;
use moosub_core::media::backend::{
    AudioFormat, Frame, FrameFormat, MediaError, MediaSource, Player, PlayerCommand, PlayerEvent,
    StreamInfo,
};
use moosub_core::media::bin_cache::{BinCache, BinStore};
use moosub_core::media::playback::{Playback, PlayerSession};
use moosub_core::media::spectrogram::{Geometry, LAYER, SpectrogramBins};
use moosub_core::media::video_band::{self, STRIPE_LEN, VideoBand};
use moosub_core::media::video_frame::{ColorInfo, FrameLayout, FramePool};

/// A player that reports a position on every poll.
struct Ticking {
    position_ms: i64,
}

impl Player for Ticking {
    fn apply(&mut self, _command: PlayerCommand) {}

    fn load_subtitles(&mut self, _ass_text: Arc<str>) {}

    fn poll_events(&mut self, out: &mut Outbox<PlayerEvent>) {
        self.position_ms += 16;
        out.push(PlayerEvent::Position(self.position_ms));
    }

    fn position_ms(&self) -> Option<i64> {
        Some(self.position_ms)
    }

    fn paused(&self) -> bool {
        false
    }

    fn stop(&mut self) {}
}

#[test]
fn polling_and_handling_the_position_allocates_nothing() {
    let mut session = PlayerSession::new(true, || Ok(Ticking { position_ms: 0 }));
    let mut playback = Playback::default();
    let mut events = Outbox::new();
    let mut turn = |session: &mut PlayerSession<Ticking>, playback: &mut Playback| {
        events.clear();
        session.poll_events(&mut events);
        for event in events.as_slice() {
            playback.handle_event(session, event);
        }
        playback.outbox.clear();
        session.position_ms()
    };
    playback.play_range(Some(&mut session), 0, Some(1_000_000), None);
    for _ in 0..4 {
        turn(&mut session, &mut playback);
    }
    let (position, usage) = common::measure(|| {
        let mut last = None;
        for _ in 0..1000 {
            last = turn(&mut session, &mut playback);
        }
        last
    });
    assert!(position > Some(16_000));
    assert_eq!(usage.allocations, 0); // measured 0
}

const RATE: u32 = 48_000;

/// Audio of a rising tone, 2 minutes long.
struct Tone {
    info: StreamInfo,
}

impl MediaSource for Tone {
    fn info(&self) -> &StreamInfo {
        &self.info
    }

    fn audio_format(&self, _track: u32) -> Result<AudioFormat, MediaError> {
        Ok(AudioFormat {
            sample_rate: RATE,
            channel_count: 1,
            sample_count: u64::from(RATE) * 120,
            min_time_ms: 0,
            max_time_ms: 120_000,
        })
    }

    fn decode_audio(
        &mut self,
        _track: u32,
        range_ms: Range<i64>,
        out: &mut Vec<f32>,
    ) -> Result<(), MediaError> {
        let rate = i64::from(RATE);
        let (start, end) = (range_ms.start * rate / 1000, range_ms.end * rate / 1000);
        #[expect(clippy::cast_precision_loss, reason = "test signal")]
        out.extend((start..end).map(|i| ((i * i / 9000) % 97) as f32 / 97.0 - 0.5));
        Ok(())
    }

    fn frame(&mut self, _index: usize, _format: FrameFormat) -> Result<Frame<'_>, MediaError> {
        Err(MediaError::Unavailable("no video".to_owned()))
    }
}

fn spectrogram() -> (BinCache, SpectrogramBins<Tone>) {
    let source = Tone {
        info: StreamInfo::default(),
    };
    let bins = SpectrogramBins::new(source, 1, Geometry::default()).unwrap();
    let store = BinStore::new(bins.n_bins(), &[(LAYER, &[256, 1000])], None);
    (BinCache::new(store), bins)
}

#[test]
fn filling_a_warm_spectrogram_bin_allocates_nothing() {
    let (cache, mut bins) = spectrogram();
    let mut parts = Vec::new();
    // the first bin decodes less audio (its lead is silence), so the
    // second still grows the decode buffer once
    cache.fill_next(&mut bins, &mut parts);
    cache.fill_next(&mut bins, &mut parts);
    let (filled, usage) = common::measure(|| cache.fill_next(&mut bins, &mut parts));
    assert!(filled);
    assert_eq!(usage.allocations, 0); // measured 0
    let lit = cache.with_bin(0, 2, |bin| bin.iter().filter(|&&b| b > 0).count());
    assert!(lit.unwrap() > 0);
}

#[test]
fn a_spectrogram_keeps_its_bins_and_one_bins_scratch() {
    let ((cache, mut bins), built) = common::measure(spectrogram);
    let bins_bytes = 24 * 256 * 1000;
    assert!(built.retained < bins_bytes + 2048); // measured bins + 1480
    let mut parts = Vec::new();
    let (_, warmed) = common::measure(|| cache.fill_next(&mut bins, &mut parts));
    // one bin's grid and its sorted copy (2 x 1.1 MB of f32), its audio
    // once (1 MB, decoded straight between its silences), an FFT plan,
    // and the bin itself to copy in
    assert!(warmed.retained < 3_800_000); // measured 3_692_176
}

#[test]
fn a_steady_stream_of_playback_frames_allocates_nothing() {
    let layout = FrameLayout {
        width: 1920,
        height: 1080,
        bits: 10,
        chroma_shift: (1, 1),
    };
    // a decode queue of 8 frames ahead, as the video spike keeps
    let pool = FramePool::new(8);
    let mut queue = std::collections::VecDeque::with_capacity(8);
    let mut turn = |pts| {
        if queue.len() == 8 {
            queue.pop_front();
        }
        queue.push_back(Arc::new(pool.frame(layout, ColorInfo::default(), pts, 0)));
    };
    for pts in 0..16 {
        turn(pts);
    }
    let ((), usage) = common::measure(|| {
        for pts in 16..256 {
            turn(pts);
        }
    });
    // one small Arc per frame; the 6 MB of planes are reused
    assert_eq!(usage.allocations, 240); // measured 240
    assert!(usage.peak < 4096, "{usage:?}"); // measured 0
    assert_eq!(usage.retained, 0); // measured 0
}

#[test]
fn a_video_band_keeps_its_bins_and_reads_a_view_without_allocating() {
    // a 24-minute episode at 23.976 fps
    let frames = 34_528;
    let (store, built) = common::measure(|| video_band::store(frames));
    let per_frame = built.retained / frames;
    assert!(per_frame <= 569, "{built:?}"); // stripe 135 + thumb 432 + done 1
    let band = VideoBand::new(BinCache::new(store));
    let view: Vec<usize> = (0..1920).map(|x| x * 17).collect();
    let (mut stripes, mut computed) = (Vec::new(), Vec::new());
    band.stripes(&view, &mut stripes, &mut computed);
    let ((), usage) = common::measure(|| band.stripes(&view, &mut stripes, &mut computed));
    assert_eq!(usage.allocations, 0); // measured 0
    assert_eq!(stripes.len(), 1920 * STRIPE_LEN);
}
