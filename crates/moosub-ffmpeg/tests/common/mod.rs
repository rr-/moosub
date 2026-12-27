//! Tiny test media, made with the ffmpeg CLI from lavfi sources into the
//! target directory the first time a test asks for it.

#![allow(
    dead_code,
    reason = "each test binary uses a different part of the helpers"
)]

pub(crate) mod alloc;

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::{fs, process, thread};

/// Whether the ffmpeg CLI runs; tests that need media skip without it.
pub(crate) fn ffmpeg_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        Command::new("ffmpeg")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    })
}

/// `name` in the test media directory, made by `ffmpeg <args> <path>`
/// unless it is there already; `None` without ffmpeg.
pub(crate) fn media(name: &str, args: &[&str]) -> Option<PathBuf> {
    if !ffmpeg_available() {
        eprintln!("skipped: ffmpeg is not installed");
        return None;
    }
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("moosub-ffmpeg-media");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    if path.exists() {
        return Some(path);
    }
    // tests run in parallel: make it under a name of this thread's, then
    // move it into place
    let partial = dir.join(format!(
        "{}-{:?}.partial.{name}",
        process::id(),
        thread::current().id()
    ));
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-y"])
        .args(args)
        .arg(&partial)
        .status()
        .unwrap();
    assert!(status.success(), "ffmpeg could not make {name}");
    fs::rename(&partial, &path).unwrap();
    Some(path)
}

/// Two seconds of 320x240 test pattern at 24 fps (48 frames, a keyframe
/// every 12, with B-frames) and a 48 kHz stereo AAC tone.
#[rustfmt::skip]
pub(crate) fn clip() -> Option<PathBuf> {
    media(
        "clip.mkv",
        &[
            "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=24:duration=2",
            "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=2",
            "-ac", "2", "-c:v", "libx264", "-preset", "ultrafast", "-g", "12",
            "-bf", "2", "-sc_threshold", "0", "-pix_fmt", "yuv420p", "-c:a", "aac",
        ],
    )
}

/// [`clip`]'s two seconds of picture with only its first second of
/// sound.
#[rustfmt::skip]
pub(crate) fn short_audio() -> Option<PathBuf> {
    media(
        "short-audio.mkv",
        &[
            "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=24:duration=2",
            "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=1",
            "-ac", "2", "-c:v", "libx264", "-preset", "ultrafast", "-g", "12",
            "-pix_fmt", "yuv420p", "-c:a", "aac",
        ],
    )
}

/// One second at 24000/1001 fps in MP4, whose time base keeps the
/// frames' exact (fractional ms) times.
#[rustfmt::skip]
pub(crate) fn ntsc() -> Option<PathBuf> {
    media(
        "ntsc.mp4",
        &[
            "-f", "lavfi", "-i", "testsrc2=size=160x120:rate=24000/1001:duration=1",
            "-c:v", "libx264", "-preset", "ultrafast", "-g", "6", "-sc_threshold", "0", "-pix_fmt", "yuv420p",
        ],
    )
}

/// Three seconds of 8 kHz mono PCM whose sample `n` is
/// `(n % 100) / 200`.
#[rustfmt::skip]
pub(crate) fn ramp() -> Option<PathBuf> {
    media(
        "ramp.wav",
        &[
            "-f", "lavfi", "-i", "aevalsrc=mod(n\\,100)/200:s=8000:d=3",
            "-c:a", "pcm_s16le",
        ],
    )
}

/// One second of 8 kHz stereo PCM, 0.5 on the left and 0.25 on the right.
#[rustfmt::skip]
pub(crate) fn stereo() -> Option<PathBuf> {
    media(
        "stereo.wav",
        &[
            "-f", "lavfi", "-i", "aevalsrc=0.5|0.25:s=8000:d=1",
            "-c:a", "pcm_s16le",
        ],
    )
}

/// One second of 1080p test pattern at 24 fps.
#[rustfmt::skip]
pub(crate) fn hd() -> Option<PathBuf> {
    media(
        "hd.mkv",
        &[
            "-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=24:duration=1",
            "-c:v", "libx264", "-preset", "ultrafast", "-g", "12", "-pix_fmt", "yuv420p",
        ],
    )
}
