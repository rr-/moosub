//! End to end: a line with a `postprocess` reaches the pane's libass
//! track as its script made it, through the GUI's own wiring
//! (`setup::open` with a player: the background scripts, the preview
//! sync, the player's `Shown`, the pane's loader thread).

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use visub_cli::setup::{self, SceneCuts};
use visub_core::cmd::ex;
use visub_core::headless::Headless;
use visub_core::media::video_frame::{ColorInfo, FrameLayout, FramePool, VideoFrame};
use visub_render::libass::FontSetup;

use crate::video::geometry::{Placement, Source};
use crate::video::gpu::SubFrame;
use crate::video::subs::Subs;

/// A document whose only line is moved by its script to 2-2.9 s and
/// drawn as a box: a drawing, so whichever font libass falls back to
/// draws it.
const BSUB: &str = r"[Script Info]
PlayResX: 64
PlayResY: 48

[scripts]
function moved(line)
  return {{text = [[{\p1}m 0 0 l 40 0 40 40 0 40{\p0}]], start_time = 2000, end_time = 2900}}
end

[Events]

0:00:00.000 0:00:01.000 Default
  all: raw
  postprocess: moved
";

/// A 3 s 64x48 clip, or `None` when ffmpeg can't make one.
fn clip(dir: &Path) -> Option<std::path::PathBuf> {
    let clip = dir.join("clip.mkv");
    let made = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc=size=64x48:rate=10:duration=3")
        .args(["-c:v", "ffv1"])
        .arg(&clip)
        .status();
    made.is_ok_and(|status| status.success()).then_some(clip)
}

/// Pumps the session until the player shows subtitles that `done`
/// accepts; those subtitles.
fn shown_subtitles(headless: &mut Headless, done: impl Fn(&str) -> bool) -> Option<Arc<str>> {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        headless.session.pump().expect("no runaway");
        let media = &headless.session.core.editor.services.media;
        if let Some(text) = media.shown().and_then(|shown| shown.subtitles)
            && done(text)
        {
            return Some(Arc::clone(text));
        }
        thread::sleep(Duration::from_millis(20));
    }
    None
}

/// How many images the pane's libass draws of `text` at each of
/// `pts_ms`.
fn images_at(text: &Arc<str>, pts_ms: [i64; 2]) -> [usize; 2] {
    let shared = Arc::new(Mutex::new(SubFrame::default()));
    let mut subs = Subs::new(Arc::clone(&shared), FontSetup::default(), || {});
    let pool = FramePool::new(1);
    let layout = FrameLayout {
        width: 64,
        height: 48,
        bits: 8,
        chroma_shift: (1, 1),
    };
    let place = Placement {
        frame: (64, 48),
        picture: [0, 0, 64, 48],
    };
    let source = Source::of(64, 48, None);
    let mut loaded = false;
    pts_ms.map(|pts| {
        let frame: VideoFrame = pool.frame(layout, ColorInfo::default(), pts, 0);
        subs.update(Some(text), None, &frame, source, place);
        if !loaded {
            // the first frame asked for the track: draw once it is in
            subs.wait_loaded();
            loaded = true;
            subs.update(Some(text), None, &frame, source, place);
        }
        shared.lock().map_or(0, |shared| shared.atlas.quads().len())
    })
}

#[test]
fn a_postprocess_line_reaches_the_panes_libass_track() {
    let dir = tempfile::tempdir().unwrap();
    let Some(clip) = clip(dir.path()) else {
        eprintln!("skipped: ffmpeg cannot make a test video");
        return;
    };
    let bsub = dir.path().join("scripted.bsub");
    fs::write(&bsub, BSUB).unwrap();
    let options = setup::Options {
        paths: None,
        plugins: false,
        require_video: false,
        scene_cuts: SceneCuts::Unfound,
        player: Some(Arc::new(|| {})),
    };
    let mut opened = setup::open(&[bsub], options).unwrap();
    let headless = &mut opened.headless;
    let command = format!("video {}", clip.display());
    ex::execute(&mut headless.session.core, &headless.registry, &command).unwrap();
    // the raw line first, then the script's event once the background
    // worker made it
    let text = shown_subtitles(headless, |text| text.contains("\\p1"))
        .expect("the script's event reaches the player");
    assert!(!text.contains(",raw"), "{text}");
    let [scripted, raw] = images_at(&text, [2500, 500]);
    assert!(scripted > 0, "{text}");
    assert_eq!(raw, 0, "{text}");
}
