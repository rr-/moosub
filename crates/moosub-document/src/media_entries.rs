//! The path-entry part of bubblesub2/media/types.py that `Document`
//! needs: the video and audio files a script's `Video File` / `Audio File`
//! lines name (`|`-separated), resolved against the script's directory.
//! The rest of that module (ffms index, caches, `first_existing_entry`)
//! belongs to the media round.
//!
//! Python's `Path.resolve()` works on paths that don't exist; Rust's
//! `canonicalize` does not, so a missing source path falls back to
//! `std::path::absolute`. Python's `Path` also collapses `.` segments;
//! `Path::join` here keeps them.

use std::path::{Path, PathBuf};

use crate::document::ordered_map::OrderedMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaEntry {
    pub raw_path: String,
    pub resolved_path: String,
}

/// Python's `VideoEntry` and `AudioEntry` are identical classes; one type
/// does for both, the field on `Document` says which it is.
pub type VideoEntry = MediaEntry;
pub type AudioEntry = MediaEntry;

fn base_dir(source_path: Option<&Path>) -> Option<PathBuf> {
    let source = source_path?;
    let resolved = source
        .canonicalize()
        .or_else(|_| std::path::absolute(source))
        .ok()?;
    resolved.parent().map(Path::to_path_buf)
}

fn build_path_entries(raw: &str, source_path: Option<&Path>) -> Vec<MediaEntry> {
    if raw.is_empty() {
        return Vec::new();
    }
    let base = base_dir(source_path);
    raw.split('|')
        .map(str::trim)
        .filter(|candidate| !candidate.is_empty())
        .map(|candidate| {
            let path = Path::new(candidate);
            let resolved = match &base {
                Some(base) if !path.is_absolute() => base.join(path),
                _ => path.to_path_buf(),
            };
            MediaEntry {
                raw_path: candidate.to_owned(),
                resolved_path: resolved.to_string_lossy().into_owned(),
            }
        })
        .collect()
}

pub fn build_video_entries(
    script_info: &OrderedMap<String>,
    source_path: Option<&Path>,
) -> Vec<VideoEntry> {
    build_path_entries(
        script_info.get("Video File").map_or("", String::as_str),
        source_path,
    )
}

pub fn build_audio_entries(
    script_info: &OrderedMap<String>,
    source_path: Option<&Path>,
) -> Vec<AudioEntry> {
    build_path_entries(
        script_info.get("Audio File").map_or("", String::as_str),
        source_path,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(key: &str, value: &str) -> OrderedMap<String> {
        let mut map = OrderedMap::default();
        map.insert(key, value.to_owned());
        map
    }

    #[test]
    fn splits_trims_and_resolves_relative_to_the_script() {
        let entries = build_video_entries(
            &info("Video File", " a.mkv | /abs/b.mkv ||"),
            Some(Path::new("/work/subs/ep1.bsub")),
        );
        let got: Vec<_> = entries
            .iter()
            .map(|e| (e.raw_path.as_str(), e.resolved_path.as_str()))
            .collect();
        assert_eq!(
            got,
            [("a.mkv", "/work/subs/a.mkv"), ("/abs/b.mkv", "/abs/b.mkv")]
        );
    }

    #[test]
    fn without_a_source_path_paths_stay_as_written() {
        let entries = build_audio_entries(&info("Audio File", "x.flac"), None);
        assert_eq!(entries[0].resolved_path, "x.flac");
    }

    #[test]
    fn nothing_named_means_no_entries() {
        assert!(build_video_entries(&OrderedMap::default(), Some(Path::new("/a/b"))).is_empty());
        assert!(build_audio_entries(&info("Audio File", ""), None).is_empty());
        // the video key is not the audio key
        assert!(build_audio_entries(&info("Video File", "v"), None).is_empty());
    }
}
