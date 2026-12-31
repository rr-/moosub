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

use moosub_app::{App, Options, SceneCuts};
use moosub_core::cmd::ex;
use moosub_core::media::video_frame::{ColorInfo, FrameLayout, FramePool, VideoFrame};
use moosub_core::session::Session;
use moosub_render::libass::FontSetup;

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

/// Pumps the session and drives its media until the player shows subtitles that `done`
/// accepts; those subtitles.
fn shown_subtitles(session: &mut Session, done: impl Fn(&str) -> bool) -> Option<Arc<str>> {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        session.pump().expect("no runaway");
        // as the window does each frame: takes in the opened video
        session.core.editor.services.media.drive();
        let media = &session.core.editor.services.media;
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
    let options = Options {
        paths: None,
        plugins: false,
        require_video: false,
        scene_cuts: SceneCuts::Unfound,
        player: Some(Arc::new(|| {})),
    };
    let mut app = App::open(&[bsub], options).unwrap();
    let (session, registry) = app.session_and_registry();
    // the default asks before running a document's scripts
    session
        .core
        .editor
        .settings
        .set_by_name("trust_all_scripts", "on")
        .unwrap();
    let command = format!("video {}", clip.display());
    ex::execute(&mut session.core, registry, &command).unwrap();
    // the raw line first, then the script's event once the background
    // worker made it
    let text = shown_subtitles(session, |text| text.contains("\\p1"))
        .expect("the script's event reaches the player");
    assert!(!text.contains(",raw"), "{text}");
    let [scripted, raw] = images_at(&text, [2500, 500]);
    assert!(scripted > 0, "{text}");
    assert_eq!(raw, 0, "{text}");
}
