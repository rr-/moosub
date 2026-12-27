//! Ports of `audio_commands.py`'s `save_audio_sample` and
//! `video_commands.py`'s `save_screenshot`.
//!
//! Differences from Python: the screenshot's default name is stamped in
//! UTC (there is no time zone database here), and the picture is an
//! uncompressed PNG.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::cmd::ArgError;
use crate::cmd::media::{encode, optional_word};
use crate::cmd::util::failed;
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry, Top, TopLevel};

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<SaveAudioSample>()?;
    registry.add::<SaveScreenshot>()?;
    Ok(())
}

/// `directory/{stem}_{suffix}.{extension}`, the directory being `setting`
/// or else the one `source` is in.
fn default_path(setting: &str, source: &str, suffix: &str, extension: &str) -> PathBuf {
    let source = Path::new(source);
    let directory = if setting.is_empty() {
        source.parent().unwrap_or(Path::new(""))
    } else {
        Path::new(setting)
    };
    let stem = source.file_stem().map(|stem| stem.to_string_lossy());
    directory.join(format!(
        "{}_{suffix}.{extension}",
        stem.as_deref().unwrap_or("")
    ))
}

/// Writes `bytes` to `path`, making its directory.
fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)
}

/// `save_audio_sample [PATH]`.
#[derive(Default)]
struct SaveAudioSample;

command!(
    SaveAudioSample,
    AsEdit,
    "save_audio_sample",
    "save the time selection's audio (the selected subtitles' if none) to a WAV file"
);

impl ParseArgs for SaveAudioSample {
    type Args<'a> = Option<&'a str>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Option<&'a str>, ArgError> {
        optional_word(argv)
    }
}

impl Edit for SaveAudioSample {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, path: Option<&str>) -> CommandResult {
        let (document, editor, _) = cx.parts();
        // the time selection first, as sel_play plays it
        let (start_ms, end_ms) = match (editor.time_selection, document.as_deref()) {
            (Some(selection), _) => selection,
            (None, Some(document)) => {
                let subs = &document.subs;
                let (first, last) = subs
                    .effective_range()
                    .ok_or_else(|| failed("No current subtitle"))?;
                (subs.line(first).start_time_ms, subs.line(last).end_time_ms)
            }
            (None, None) => return Err(failed("No current subtitle")),
        };
        let document = document.ok_or(CommandError::NoDocument)?;
        let host = editor
            .services
            .media
            .host_mut()
            .ok_or_else(|| failed("No active audio"))?;
        let mut samples = Vec::new();
        let clip = host
            .audio_clip(document, start_ms, end_ms, &mut samples)
            .map_err(failed)?;
        if samples.is_empty() {
            return Err(failed("Could not capture audio sample"));
        }
        let path = path.map_or_else(
            || {
                let source = host.audio_path().unwrap_or_default();
                let suffix = format!("{start_ms}-{end_ms}");
                default_path(&editor.settings.audio_sample_dir, source, &suffix, "wav")
            },
            PathBuf::from,
        );
        write(&path, &encode::wav(&samples, clip.sample_rate))
            .map_err(|error| failed(format!("Cannot save audio sample: {error}")))?;
        editor.flash(format!("Audio sample saved to {}", path.display()));
        Ok(())
    }
}

/// `save_screenshot [PATH] [--with-subs]`.
#[derive(Default)]
struct SaveScreenshot;

command!(
    SaveScreenshot,
    AsTopLevel,
    "save_screenshot",
    "save a screenshot of the current video frame"
);

impl ParseArgs for SaveScreenshot {
    type Args<'a> = (Option<&'a str>, bool);

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Self::Args<'a>, ArgError> {
        let mut path = None;
        let mut with_subs = false;
        for word in argv.iter() {
            match word {
                "--with-subs" => with_subs = true,
                _ if word.starts_with("--") => {
                    return Err(ArgError::UnknownOption(word.to_owned()));
                }
                _ if path.is_some() => return Err(ArgError::Unexpected(word.to_owned())),
                _ => path = Some(word),
            }
        }
        Ok((path, with_subs))
    }
}

impl TopLevel for SaveScreenshot {
    fn run(
        &self,
        top: Top<'_>,
        _: Option<u32>,
        (path, with_subs): Self::Args<'_>,
    ) -> CommandResult {
        if with_subs {
            // a lazy (headless) preview is built only now
            top.core.show_preview_now();
        }
        let editor = &mut top.core.editor;
        let host = editor
            .services
            .media
            .host_mut()
            .ok_or_else(|| failed("No active video"))?;
        let shot = host.screenshot(with_subs).map_err(failed)?;
        let png = encode::png(shot.width, shot.height, &shot.rgb)
            .ok_or_else(|| failed("Could not capture frame"))?;
        let path = path.map_or_else(
            || {
                let seconds = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |since| since.as_secs());
                let source = host.video_path().unwrap_or_default();
                let suffix = encode::timestamp(seconds);
                default_path(&editor.settings.screenshot_dir, source, &suffix, "png")
            },
            PathBuf::from,
        );
        write(&path, &png).map_err(|error| failed(format!("Cannot save screenshot: {error}")))?;
        editor.flash(format!("Screenshot saved to {}", path.display()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::cmd::media::fixture::Machine;
    use crate::document::Selection;

    /// A document of three lines, the first at 100..300 ms and the second
    /// at 400..900, with no audio file of its own (the video's is used).
    fn machine() -> Machine {
        let mut m = Machine::new(3);
        let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
        for (index, (start, end)) in [(100, 300), (400, 900), (1000, 1100)]
            .into_iter()
            .enumerate()
        {
            let line = subs.line_mut(index);
            line.start_time_ms = start;
            line.end_time_ms = end;
        }
        subs.set_current(Some(0));
        m
    }

    fn saved(dir: &Path, extension: &str) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == extension))
            .collect();
        found.sort();
        found
    }

    #[test]
    fn the_current_line_is_saved_next_to_the_audio_named_after_its_times() {
        let mut m = machine();
        m.ex("save_audio_sample");
        let path = m.dir.path().join("clip_100-300.wav");
        assert_eq!(
            m.flash(),
            format!("Audio sample saved to {}", path.display())
        );
        let bytes = fs::read(&path).unwrap();
        assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 8000);
        assert_eq!((bytes.len() - 44) / 2, 200 * 8, "8 samples a ms at 8 kHz");
    }

    #[test]
    fn a_selection_spans_its_lines_and_the_time_selection_comes_first() {
        let mut m = machine();
        let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
        subs.selection = Some(Selection::range(0, 1));
        m.ex("save_audio_sample");
        assert_eq!(saved(m.dir.path(), "wav").len(), 1, "{}", m.flash());
        assert!(m.dir.path().join("clip_100-900.wav").exists());
        m.core.editor.select_time(Some((500, 600)));
        m.ex("save_audio_sample");
        assert!(
            m.dir.path().join("clip_500-600.wav").exists(),
            "{}",
            m.flash()
        );
    }

    #[test]
    fn the_settings_dir_and_an_explicit_path_are_used() {
        let mut m = machine();
        let out = m.dir.path().join("out");
        m.core
            .editor
            .settings
            .edit(|settings| settings.audio_sample_dir = out.to_string_lossy().into_owned());
        m.ex("save_audio_sample");
        assert!(out.join("clip_100-300.wav").exists(), "{}", m.flash());
        let explicit = m.dir.path().join("deep/er/sample.wav");
        m.ex(&format!("save_audio_sample {}", explicit.display()));
        assert!(explicit.exists(), "{}", m.flash());
        assert_eq!(
            m.flash(),
            format!("Audio sample saved to {}", explicit.display())
        );
    }

    #[test]
    fn no_line_or_no_audio_or_no_samples_is_said() {
        let mut m = Machine::new(0);
        m.ex("save_audio_sample");
        assert_eq!(m.flash(), "No current subtitle");
        let mut m = machine();
        m.core.editor.select_time(Some((90_000, 91_000)));
        m.ex("save_audio_sample");
        assert_eq!(m.flash(), "Could not capture audio sample");
        let mut m = machine();
        let document = &mut m.core.documents.active_mut().unwrap().document;
        document.script_info.remove("Video File");
        document.refresh_video_entries();
        m.core
            .editor
            .services
            .media
            .reload(&m.core.documents.active().unwrap().document);
        m.ex("save_audio_sample");
        assert_eq!(m.flash(), "No remembered audio");
        m.ex("save_screenshot");
        assert_eq!(m.flash(), "No remembered video");
    }

    #[test]
    fn a_screenshot_is_a_png_named_after_the_video_and_the_time() {
        let mut m = machine();
        m.ex("save_screenshot");
        let found = saved(m.dir.path(), "png");
        assert_eq!(found.len(), 1, "{}", m.flash());
        let name = found[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("clip_") && name.len() == "clip_20260101_000000.png".len());
        assert_eq!(
            m.flash(),
            format!("Screenshot saved to {}", found[0].display())
        );
        let png = fs::read(&found[0]).unwrap();
        assert_eq!(&png[1..4], b"PNG");
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 4);
    }

    #[test]
    fn a_screenshot_goes_to_its_dir_or_its_path_and_rendering_is_refused() {
        let mut m = machine();
        let explicit = m.dir.path().join("shots/one.png");
        m.ex(&format!("save_screenshot {}", explicit.display()));
        assert!(explicit.exists(), "{}", m.flash());
        let out = m.dir.path().join("elsewhere");
        m.core
            .editor
            .settings
            .edit(|settings| settings.screenshot_dir = out.to_string_lossy().into_owned());
        m.ex("save_screenshot");
        assert_eq!(saved(&out, "png").len(), 1, "{}", m.flash());
        m.ex("save_screenshot --with-subs");
        assert_eq!(
            m.flash(),
            "Rendered screenshot not supported here; try without --with-subs"
        );
        m.ex("save_screenshot --nope");
        assert!(
            m.flash().contains("unknown option: --nope"),
            "{}",
            m.flash()
        );
    }

    #[test]
    fn an_unwritable_place_is_said() {
        let mut m = machine();
        let blocker = m.dir.path().join("file");
        fs::write(&blocker, b"").unwrap();
        m.ex(&format!("save_screenshot {}/inside.png", blocker.display()));
        assert!(
            m.flash().starts_with("Cannot save screenshot: "),
            "{}",
            m.flash()
        );
        m.ex(&format!(
            "save_audio_sample {}/inside.wav",
            blocker.display()
        ));
        assert!(
            m.flash().starts_with("Cannot save audio sample: "),
            "{}",
            m.flash()
        );
    }

    #[test]
    fn default_names_follow_the_source() {
        assert_eq!(
            default_path("", "/v/clip.mkv", "1-2", "wav"),
            Path::new("/v/clip_1-2.wav")
        );
        assert_eq!(
            default_path("/out", "/v/clip.mkv", "x", "png"),
            Path::new("/out/clip_x.png")
        );
    }
}
