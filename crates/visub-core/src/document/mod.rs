//! The document model. This file is the port of
//! bubblesub2/document/document.py (it is `mod.rs` rather than
//! `document/document.rs`, which clippy flags as module inception) and
//! plays the part of Python's `bubblesub2.document` barrel: the sibling
//! modules are ports of `subtitle.py`, `selection.py`, `namespace.py`,
//! `languages.py` and `subs_query.py`.
//!
//! Python keeps `remembered_videos`/`remembered_audios` as plain fields
//! that `refresh_video_entries` rebuilds (and `__post_init__` calls).
//! `Document::new` / `Default` do the same, and anything that edits
//! `script_info` or `source_path` calls [`Document::refresh_video_entries`]
//! afterwards, as in Python. Entry types come from `media_entries`, the
//! one small piece of the media round pulled in early.

pub mod languages;
pub mod namespace;
pub mod ordered_map;
pub mod selection;
pub mod subs_query;
pub mod subtitle;

pub use namespace::SubsNamespace;
pub use ordered_map::OrderedMap;
pub use selection::Selection;
pub use subs_query::SearchField;
pub use subtitle::{LineId, LineKind, SharedView, SubtitleLine, View};

use std::path::PathBuf;

use crate::media_entries::{AudioEntry, VideoEntry, build_audio_entries, build_video_entries};

#[derive(Debug, Clone, PartialEq)]
pub struct AssStyle {
    pub name: String,
    pub font_name: String,
    pub font_size: f64,
    pub primary_colour: String,
    pub secondary_colour: String,
    pub outline_colour: String,
    pub back_colour: String,
    pub bold: i32,
    pub italic: i32,
    pub underline: i32,
    pub strike_out: i32,
    pub scale_x: f64,
    pub scale_y: f64,
    pub spacing: f64,
    pub angle: f64,
    pub border_style: i32,
    pub outline: f64,
    pub shadow: f64,
    pub alignment: i32,
    pub margin_l: i32,
    pub margin_r: i32,
    pub margin_v: i32,
    pub encoding: i32,
}

impl Default for AssStyle {
    fn default() -> Self {
        Self {
            name: "Default".to_owned(),
            font_name: "Arial".to_owned(),
            font_size: 20.0,
            primary_colour: "&H00FFFFFF".to_owned(),
            secondary_colour: "&H000000FF".to_owned(),
            outline_colour: "&H00000000".to_owned(),
            back_colour: "&H00000000".to_owned(),
            bold: 0,
            italic: 0,
            underline: 0,
            strike_out: 0,
            scale_x: 100.0,
            scale_y: 100.0,
            spacing: 0.0,
            angle: 0.0,
            border_style: 1,
            outline: 2.0,
            shadow: 2.0,
            alignment: 2,
            margin_l: 10,
            margin_r: 10,
            margin_v: 10,
            encoding: 1,
        }
    }
}

#[derive(Debug, Default)]
pub struct Document {
    pub subs: SubsNamespace,
    pub source_path: Option<PathBuf>,
    pub script_info: OrderedMap<String>,
    pub script_info_comments: Vec<String>,
    pub remembered_videos: Vec<VideoEntry>,
    pub remembered_audios: Vec<AudioEntry>,
    pub style_format: Vec<String>,
    pub styles: Vec<AssStyle>,
    pub event_format: Vec<String>,
    pub extra_sections: OrderedMap<Vec<String>>,
    /// A multilingual (.bsub) document's languages, in file order; empty
    /// for a single-language one.
    pub languages: Vec<String>,
    /// Which language is being edited and what the side column shows;
    /// `None` for a single-language document.
    pub view: Option<SharedView>,
    /// The grid's language columns, when it shows more than the edited
    /// one and the side column: `["all"]` or the languages (and the note)
    /// in the order asked for, as `:ref` took them; see
    /// `languages::column_keys`.
    pub columns: Option<Vec<String>>,
}

impl Document {
    pub fn new() -> Self {
        Self::default()
    }

    /// Which audio stream of the media is used (1-based), remembered in
    /// Script Info as `Audio Track`.
    pub fn audio_track(&self) -> u32 {
        self.script_info
            .get("Audio Track")
            .map_or(Some(1), |value| value.trim().parse::<i64>().ok())
            .map_or(1, |track| u32::try_from(track.max(1)).unwrap_or(u32::MAX))
    }

    pub fn refresh_video_entries(&mut self) {
        let source = self.source_path.as_deref();
        self.remembered_videos = build_video_entries(&self.script_info, source);
        self.remembered_audios = build_audio_entries(&self.script_info, source);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_track_defaults_to_one_and_survives_garbage() {
        let cases = [
            (None, 1),
            (Some("2"), 2),
            (Some(" 3 "), 3),
            (Some("0"), 1),
            (Some("-4"), 1),
            (Some("abc"), 1),
            (Some(""), 1),
            (Some("99999999999999"), u32::MAX),
        ];
        for (value, expected) in cases {
            let mut document = Document::new();
            if let Some(value) = value {
                document.script_info.insert("Audio Track", value.to_owned());
            }
            assert_eq!(document.audio_track(), expected, "{value:?}");
        }
    }

    #[test]
    fn refresh_rebuilds_the_remembered_media() {
        let mut document = Document::new();
        document.source_path = Some(PathBuf::from("/work/ep.bsub"));
        document
            .script_info
            .insert("Video File", "ep.mkv|b.mkv".to_owned());
        document
            .script_info
            .insert("Audio File", "ep.flac".to_owned());
        assert!(document.remembered_videos.is_empty());
        document.refresh_video_entries();
        let videos: Vec<_> = document
            .remembered_videos
            .iter()
            .map(|entry| entry.resolved_path.as_str())
            .collect();
        assert_eq!(videos, ["/work/ep.mkv", "/work/b.mkv"]);
        assert_eq!(document.remembered_audios[0].resolved_path, "/work/ep.flac");
        document.script_info.remove("Video File");
        document.refresh_video_entries();
        assert!(document.remembered_videos.is_empty());
    }

    #[test]
    fn a_new_document_is_empty_and_single_language() {
        let document = Document::new();
        assert_eq!(document.subs.count(), 0);
        assert_eq!(document.subs.current_sub(), None);
        assert_eq!(document.view, None);
        assert_eq!(document.columns, None);
        assert_eq!(AssStyle::default().name, "Default");
    }
}
