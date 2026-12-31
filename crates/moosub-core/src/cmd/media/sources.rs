//! `:video`, `:audio` and `:audio_track`.
//!
//! Setting the path or the track is a document change, so it is one undo
//! step; the media is reloaded when it is done.

use std::path::Path;

use crate::cmd::ArgError;
use crate::cmd::media::optional_word;
use crate::cmd::util::expand_home;
use crate::cmd::{
    ArgCompletion, Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry, Spec,
};
use crate::document::Document;
use crate::editor::Editor;
use crate::media::backend::AudioTrackInfo;

const VIDEO_KEY: &str = "Video File";
const AUDIO_KEY: &str = "Audio File";
const TRACK_KEY: &str = "Audio Track";

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([
        (
            Spec::new("video")
                .completes(ArgCompletion::FromDocument)
                .describe("show, set, or clear the document's remembered video file"),
            Handler::edit(Source::Video),
        ),
        (
            Spec::new("audio")
                .completes(ArgCompletion::FromDocument)
                .describe("show, set, or clear the document's remembered audio file"),
            Handler::edit(Source::Audio),
        ),
    ])?;
    registry.add::<AudioTrack>().map(drop)
}

/// `:video [PATH|-]` or `:audio [PATH|-]`.
#[derive(Clone, Copy)]
enum Source {
    Video,
    Audio,
}

impl ParseArgs for Source {
    type Args<'a> = Option<&'a str>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Option<&'a str>, ArgError> {
        optional_word(argv)
    }
}

impl Edit for Source {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, path: Option<&str>) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        let (key, what) = match self {
            Self::Video => (VIDEO_KEY, "video"),
            Self::Audio => (AUDIO_KEY, "audio"),
        };
        let Some(path) = path else {
            let host = editor.services.media.host();
            let current = match self {
                Self::Video => host.and_then(|host| host.video_path()),
                Self::Audio => host.and_then(|host| host.audio_path()),
            };
            let message = current.map_or_else(|| format!("No {what} loaded"), str::to_owned);
            editor.flash(message);
            return Ok(());
        };
        let message = if path == "-" {
            document.script_info.remove(key);
            match self {
                Self::Video => format!("{key} cleared"),
                Self::Audio => format!("{key} cleared, falling back to video's audio"),
            }
        } else {
            let path = expand_home(path).to_string_lossy().into_owned();
            document.script_info.insert(key, path.clone());
            format!("{key} set to {path}")
        };
        document.refresh_video_entries();
        let topics = editor.services.media.reload(document);
        editor.changes.notify(topics);
        editor.flash(message);
        Ok(())
    }
}

/// `:audio_track [N|-]`.
#[derive(Default)]
struct AudioTrack;

command!(
    AudioTrack,
    AsEdit,
    "audio_track",
    "choose the media's audio track (1-based) for playback and the spectrogram; \
     without a number, list the tracks; - clears the choice"
);

impl ParseArgs for AudioTrack {
    type Args<'a> = Option<&'a str>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Option<&'a str>, ArgError> {
        optional_word(argv)
    }
}

/// `1; 2: jpn, aac` with a `*` before the track in use.
fn listing(tracks: &[AudioTrackInfo], current: u32) -> String {
    let mut out = String::new();
    for track in tracks {
        if !out.is_empty() {
            out.push_str("; ");
        }
        if track.number == current {
            out.push('*');
        }
        out.push_str(&track.describe());
    }
    out
}

impl Edit for AudioTrack {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, choice: Option<&str>) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        let path = editor
            .services
            .media
            .host()
            .and_then(|host| host.audio_path())
            .map(str::to_owned);
        let tracks = match (&path, editor.services.media.host_mut()) {
            (Some(path), Some(host)) => host.audio_tracks(Path::new(path)),
            _ => Vec::new(),
        };
        let message = match choice {
            None if path.is_none() => "No audio loaded".to_owned(),
            None => {
                let current = document.audio_track();
                let listing = listing(&tracks, current);
                if listing.is_empty() {
                    format!("Audio track {current} (no track list available)")
                } else {
                    format!("Audio tracks (using {current}): {listing}")
                }
            }
            Some("-") => {
                document.script_info.remove(TRACK_KEY);
                track_changed(editor, document);
                "Audio Track cleared".to_owned()
            }
            Some(choice) => match choice.parse::<u32>() {
                Ok(number) if number >= 1 && !choice.starts_with('+') => {
                    if !tracks.is_empty() && number as usize > tracks.len() {
                        return Err(CommandError::Failed(format!(
                            "No audio track {number} (the media has {})",
                            tracks.len()
                        )));
                    }
                    document.script_info.insert(TRACK_KEY, number.to_string());
                    track_changed(editor, document);
                    format!("Audio Track set to {number}")
                }
                _ => {
                    return Err(CommandError::Failed(format!(
                        "Invalid audio track: {choice}"
                    )));
                }
            },
        };
        editor.flash(message);
        Ok(())
    }
}

/// The document's `Audio Track` changed: the media follows.
fn track_changed(editor: &mut Editor, document: &Document) {
    let topics = editor.services.media.set_audio_track(document);
    editor.changes.notify(topics);
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::cmd::media::fixture::Machine;
    use crate::cmd::testing;
    use crate::session::SessionEvent;

    fn script_info<'a>(m: &'a Machine, key: &str) -> Option<&'a str> {
        let document = &m.core.documents.active().unwrap().document;
        document.script_info.get(key).map(String::as_str)
    }

    fn tracks(count: u32) -> Vec<AudioTrackInfo> {
        (1..=count)
            .map(|number| AudioTrackInfo {
                number,
                codec: "aac".to_owned(),
                language: if number == 1 { "jpn" } else { "eng" }.to_owned(),
                title: String::new(),
            })
            .collect()
    }

    #[test]
    fn the_current_path_is_shown_or_none_is_said() {
        let mut m = Machine::new(1);
        m.ex("video");
        assert_eq!(m.flash(), m.dir.path().join("clip.mkv").to_string_lossy());
        m.ex("audio");
        assert_eq!(m.flash(), m.dir.path().join("clip.mkv").to_string_lossy());
        let (mut core, registry) = testing::setup(1);
        testing::ex(&mut core, &registry, "video");
        assert_eq!(core.editor.flash.as_deref(), Some("No video loaded"));
        testing::ex(&mut core, &registry, "audio");
        assert_eq!(core.editor.flash.as_deref(), Some("No audio loaded"));
    }

    #[test]
    fn setting_a_path_reloads_the_media_and_is_one_undo_step() {
        let mut m = Machine::new(1);
        fs::write(m.dir.path().join("new.mkv"), b"").unwrap();
        m.ex("video new.mkv");
        assert_eq!(m.flash(), "Video File set to new.mkv");
        assert_eq!(script_info(&m, "Video File"), Some("new.mkv"));
        assert!(m.log.borrow().videos_opened[1].ends_with("new.mkv"));
        m.ex("undo");
        assert_eq!(script_info(&m, "Video File"), Some("clip.mkv"));
    }

    #[test]
    fn the_media_commands_announce_the_change_for_the_caches() {
        let mut m = Machine::with_tracks(1, tracks(2));
        fs::write(m.dir.path().join("new.mkv"), b"").unwrap();
        assert!(m.core.editor.services.media.outbox.is_empty());
        for command in ["video new.mkv", "audio other.flac", "audio_track 2"] {
            m.core.editor.services.media.outbox.clear();
            m.ex(command);
            assert_eq!(
                m.core.editor.services.media.outbox.as_slice(),
                [SessionEvent::MediaChanged],
                "{command}: {}",
                m.flash()
            );
        }
    }

    #[test]
    fn clearing_a_path_says_what_falls_back() {
        let mut m = Machine::new(1);
        m.ex("audio other.flac");
        assert_eq!(m.flash(), "Audio File set to other.flac");
        m.ex("audio -");
        assert_eq!(
            m.flash(),
            "Audio File cleared, falling back to video's audio"
        );
        assert_eq!(script_info(&m, "Audio File"), None);
        m.ex("video -");
        assert_eq!(m.flash(), "Video File cleared");
        assert_eq!(script_info(&m, "Video File"), None);
        assert!(
            m.core
                .editor
                .services
                .media
                .host()
                .unwrap()
                .video_path()
                .is_none()
        );
    }

    #[test]
    fn the_audio_tracks_are_listed_with_the_one_in_use_marked() {
        let mut m = Machine::with_tracks(1, tracks(2));
        m.ex("audio_track");
        assert_eq!(
            m.flash(),
            "Audio tracks (using 1): *1: jpn, aac; 2: eng, aac"
        );
        let mut m = Machine::new(1);
        m.ex("audio_track");
        assert_eq!(m.flash(), "Audio track 1 (no track list available)");
    }

    #[test]
    fn a_track_is_set_cleared_and_checked() {
        let mut m = Machine::with_tracks(1, tracks(2));
        m.ex("audio_track 2");
        assert_eq!(m.flash(), "Audio Track set to 2");
        assert_eq!(script_info(&m, "Audio Track"), Some("2"));
        assert_eq!(m.core.editor.services.media.playback.audio_track(), Some(2));
        m.ex("audio_track");
        assert!(
            m.flash().starts_with("Audio tracks (using 2): 1: jpn"),
            "{}",
            m.flash()
        );
        m.ex("audio_track 3");
        assert_eq!(m.flash(), "No audio track 3 (the media has 2)");
        for bad in ["0", "x", "-1", "+2"] {
            m.ex(&format!("audio_track {bad}"));
            assert_eq!(m.flash(), format!("Invalid audio track: {bad}"));
        }
        m.ex("audio_track -");
        assert_eq!(m.flash(), "Audio Track cleared");
        assert_eq!(script_info(&m, "Audio Track"), None);
        assert_eq!(m.core.editor.services.media.playback.audio_track(), None);
        m.ex("undo");
        assert_eq!(script_info(&m, "Audio Track"), Some("2"));
    }

    #[test]
    fn a_track_without_a_track_list_is_taken_as_given() {
        let mut m = Machine::new(1);
        m.ex("audio_track 5");
        assert_eq!(m.flash(), "Audio Track set to 5");
    }
}
