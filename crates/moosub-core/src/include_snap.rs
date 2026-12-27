//! Port of `bubblesub2/include_snap.py`: what a line that includes
//! another file's needs in its `snap` field (see [`crate::includes`]).
//!
//! The edges of the included lines that sit on a scene cut in the
//! included file's video are matched to the cuts of this document's
//! video around where they land, for an episode whose cuts are a frame
//! or two off the included file's.
//!
//! Differences from Python: the frames come from a [`CutSource`], which
//! [`CutFinder`] backs with any [`MediaBackend`] (Python runs ffmpeg
//! itself); nothing is cached on disk, and one scratch buffer of
//! thumbnails serves every look at a video.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::path::{Path, PathBuf};

use crate::document::Document;
use crate::document::subtitle::SubtitleLine;
use crate::includes::{IncludeCache, IncludeError};
use crate::media::backend::{FrameFormat, MediaBackend, MediaSource};
use crate::media::scene_changes::SceneChanges;

/// The size of the frames looked at, small: a cut changes the whole
/// picture at once.
pub const THUMBNAIL: (u32, u32) = (64, 36);
/// How far either side of the included lines the cuts are looked for
/// (ms).
const MARGIN: i64 = 1000;
/// How far from where an edge lands its cut may be, in frames.
pub const WINDOW: i64 = 2;
/// A thumbnail's bytes: RGB24.
const THUMBNAIL_LEN: usize = THUMBNAIL.0 as usize * THUMBNAIL.1 as usize * 3;
/// The time between frames to assume of a video too short to tell (ms).
const DEFAULT_FRAME_MS: f64 = 1001.0 / 24.0;

/// `{an edge's time in the included file: ms more here}`, and the edges
/// on a cut there that found none here within [`WINDOW`] frames.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapped {
    pub snaps: BTreeMap<i64, i64>,
    pub unmatched: Vec<i64>,
    pub on_cuts: usize,
}

/// Where the scene cuts of a video come from.
pub trait CutSource: Debug {
    /// The times (ms) of the first frames of new shots shown from
    /// `start` to `end`, written over `out`; the time between frames.
    fn cuts(
        &mut self,
        video: &Path,
        start: i64,
        end: i64,
        out: &mut Vec<i64>,
    ) -> Result<f64, IncludeError>;
}

/// Finds cuts by decoding thumbnails with a media backend, keeping its
/// scratch between calls.
#[derive(Debug)]
pub struct CutFinder<B> {
    backend: B,
    changes: SceneChanges,
    thumbs: Vec<u8>,
    computed: Vec<bool>,
    found: Vec<usize>,
}

impl<B: MediaBackend> CutFinder<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            changes: SceneChanges::new(),
            thumbs: Vec::new(),
            computed: Vec::new(),
            found: Vec::new(),
        }
    }
}

impl<B: MediaBackend + Debug> CutSource for CutFinder<B> {
    fn cuts(
        &mut self,
        video: &Path,
        start: i64,
        end: i64,
        out: &mut Vec<i64>,
    ) -> Result<f64, IncludeError> {
        out.clear();
        let wrong =
            |why: &dyn std::fmt::Display| IncludeError(format!("{}: {why}", video.display()));
        let mut source = self.backend.open(video).map_err(|error| wrong(&error))?;
        let info = source
            .info()
            .video
            .clone()
            .ok_or_else(|| wrong(&"no video"))?;
        let times = &info.timecodes_ms;
        let first = times.partition_point(|&time| time < start.max(0));
        let last = times.partition_point(|&time| time < end).max(first);
        let shown = &times[first..last];
        self.thumbs.clear();
        for index in first..last {
            let frame = source
                .frame(
                    index,
                    FrameFormat {
                        size: Some(THUMBNAIL),
                    },
                )
                .map_err(|error| wrong(&error))?;
            if (frame.width, frame.height) != THUMBNAIL {
                return Err(wrong(&"a frame of the wrong size"));
            }
            for y in 0..THUMBNAIL.1 {
                self.thumbs.extend_from_slice(frame.row(y));
            }
        }
        if shown.len() < 2 {
            return Ok(DEFAULT_FRAME_MS);
        }
        self.computed.clear();
        self.computed.resize(shown.len(), true);
        self.changes
            .find(&self.thumbs, THUMBNAIL_LEN, &self.computed, &mut self.found);
        out.extend(self.found.iter().map(|&at| shown[at]));
        Ok(ms(shown[shown.len() - 1] - shown[0]) / ms(i64::try_from(shown.len() - 1).unwrap_or(1)))
    }
}

#[expect(clippy::cast_precision_loss, reason = "times are far below 2^52 ms")]
const fn ms(time: i64) -> f64 {
    time as f64
}

/// The video of `document`, as its `Video File` names it.
fn video_of(document: &Document) -> Result<PathBuf, IncludeError> {
    document
        .remembered_videos
        .first()
        .map(|entry| PathBuf::from(&entry.resolved_path))
        .ok_or_else(|| {
            IncludeError(format!(
                "{} has no video",
                document.source_path.as_deref().map_or_else(
                    || "the document".to_owned(),
                    |path| path.display().to_string()
                )
            ))
        })
}

/// The `snap` that lines the edges of the lines `placeholder` includes
/// up with `document`'s cuts.
pub fn snap(
    source: &mut dyn CutSource,
    includes: &mut IncludeCache,
    document: &Document,
    placeholder: &SubtitleLine,
) -> Result<Snapped, IncludeError> {
    let mut unsnapped = SubtitleLine {
        start_time_ms: placeholder.start_time_ms,
        end_time_ms: placeholder.end_time_ms,
        ..SubtitleLine::default()
    };
    unsnapped
        .extras_mut()
        .include
        .clone_from(&placeholder.extras().include);
    let inclusion = includes.inclusion(document, &unsnapped, None)?;
    let (their_video, edges) = {
        let file = includes
            .get(&inclusion.path)
            .ok_or_else(|| IncludeError(format!("no {}", inclusion.path.display())))?;
        let mut edges: Vec<i64> = inclusion
            .sources
            .iter()
            .filter_map(|&index| file.subs.get(index))
            .flat_map(|line| [line.start_time_ms, line.end_time_ms])
            .collect();
        edges.sort_unstable();
        edges.dedup();
        (video_of(file)?, edges)
    };
    let mut result = Snapped::default();
    let (Some(&first), Some(&last)) = (edges.first(), edges.last()) else {
        return Ok(result);
    };
    let shift = inclusion.shift;
    let mut theirs = Vec::new();
    let frame = source.cuts(&their_video, first - MARGIN, last + MARGIN, &mut theirs)?;
    let mut ours = Vec::new();
    source.cuts(
        &video_of(document)?,
        first + shift - MARGIN,
        last + shift + MARGIN,
        &mut ours,
    )?;
    for edge in edges {
        let Some(cut) = nearest(&theirs, edge) else {
            continue;
        };
        if ms((cut - edge).abs()) > frame * 0.6 {
            continue; // not on a cut: where it lands is all there is to it
        }
        result.on_cuts += 1;
        let expected = cut + shift;
        let here = nearest(&ours, expected)
            .filter(|&here| ms((here - expected).abs()) <= (ms(WINDOW) + 0.5) * frame);
        match here {
            None => result.unmatched.push(edge),
            Some(here) if ms((here - expected).abs()) >= frame / 2.0 => {
                result.snaps.insert(edge, here - expected);
            }
            Some(_) => {}
        }
    }
    Ok(result)
}

fn nearest(times: &[i64], time: i64) -> Option<i64> {
    times
        .iter()
        .copied()
        .min_by_key(|&candidate| (candidate - time).abs())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;
    use std::sync::Arc;

    use super::*;
    use crate::media::backend::{
        AudioFormat, Frame, MediaError, MediaSource, StreamInfo, VideoInfo,
    };
    use crate::subtitle_files::load_subtitles;
    use crate::test_support::TempDir;

    /// 3 s at 24 fps, black until a frame, white after: one per file
    /// name.
    #[derive(Debug)]
    struct Cuts(HashMap<&'static str, usize>);

    struct Video {
        info: StreamInfo,
        cut: usize,
        picture: Vec<u8>,
    }

    impl MediaBackend for Cuts {
        type Source = Video;

        fn open(&self, path: &Path) -> Result<Video, MediaError> {
            let name = path.file_name().unwrap().to_string_lossy();
            let cut = *self
                .0
                .get(&*name)
                .ok_or_else(|| MediaError::NotFound(name.to_string()))?;
            let timecodes: Arc<[i64]> = (0..72_i64).map(|i| (i * 1000 + 12) / 24).collect();
            Ok(Video {
                info: StreamInfo {
                    video: Some(VideoInfo {
                        timecodes_ms: timecodes,
                        width: THUMBNAIL.0,
                        height: THUMBNAIL.1,
                        ..VideoInfo::default()
                    }),
                    ..StreamInfo::default()
                },
                cut,
                picture: Vec::new(),
            })
        }
    }

    impl MediaSource for Video {
        fn info(&self) -> &StreamInfo {
            &self.info
        }

        fn audio_format(&self, _: u32) -> Result<AudioFormat, MediaError> {
            Err(MediaError::Decode("no audio".to_owned()))
        }

        fn decode_audio(
            &mut self,
            _: u32,
            _: std::ops::Range<i64>,
            _: &mut Vec<f32>,
        ) -> Result<(), MediaError> {
            Ok(())
        }

        fn frame(&mut self, index: usize, format: FrameFormat) -> Result<Frame<'_>, MediaError> {
            let (width, height) = format.size.unwrap();
            self.picture.clear();
            self.picture.resize(
                width as usize * height as usize * 3,
                if index >= self.cut { 255 } else { 0 },
            );
            Ok(Frame {
                width,
                height,
                stride: width as usize * 3,
                data: &self.picture,
            })
        }
    }

    fn finder(theirs: usize, ours: usize) -> CutFinder<Cuts> {
        CutFinder::new(Cuts(HashMap::from([
            ("theirs.mkv", theirs),
            ("ours.mkv", ours),
        ])))
    }

    fn episode(dir: &TempDir, edges: &str) -> Document {
        fs::write(
            dir.path().join("op.bsub"),
            format!("[Script Info]\nVideo File: theirs.mkv\nLanguages: en\n\n[Events]\n\n{edges}"),
        )
        .unwrap();
        fs::write(
            dir.path().join("ep.bsub"),
            "[Script Info]\nVideo File: ours.mkv\nLanguages: en\n\n[Events]\n\n\
             0:00:00.000 0:00:03.000 Default | [op]\n  include: op.bsub\n",
        )
        .unwrap();
        load_subtitles(&dir.path().join("ep.bsub")).unwrap()
    }

    const OP: &str = "0:00:00.500 0:00:01.500 Default\n  en: before\n\n\
                      0:00:01.500 0:00:02.500 Default\n  en: after\n";

    fn run(document: &Document, source: &mut CutFinder<Cuts>) -> Result<Snapped, IncludeError> {
        let placeholder = document.subs.get(0).unwrap();
        snap(source, &mut IncludeCache::new(), document, placeholder)
    }

    #[test]
    fn an_edge_on_a_cut_moves_to_this_videos_cut() {
        let dir = TempDir::new();
        let document = episode(&dir, OP);
        // the cut at 1.5 s there, a frame later here
        let snapped = run(&document, &mut finder(36, 37)).unwrap();
        assert_eq!(snapped.on_cuts, 1);
        assert!(snapped.unmatched.is_empty());
        assert_eq!(snapped.snaps, BTreeMap::from([(1500, 42)]));
    }

    #[test]
    fn a_cut_in_the_same_place_needs_no_snap() {
        let dir = TempDir::new();
        let document = episode(&dir, OP);
        let snapped = run(&document, &mut finder(36, 36)).unwrap();
        assert_eq!((snapped.on_cuts, snapped.snaps.len()), (1, 0));
    }

    #[test]
    fn an_edge_whose_cut_is_gone_here_is_unmatched() {
        let dir = TempDir::new();
        let document = episode(&dir, OP);
        // ours cuts 10 frames later: far outside the window
        let snapped = run(&document, &mut finder(36, 46)).unwrap();
        assert_eq!(snapped.on_cuts, 1);
        assert_eq!(snapped.unmatched, [1500]);
        assert!(snapped.snaps.is_empty());
    }

    #[test]
    fn edges_off_the_cuts_are_left_alone() {
        let dir = TempDir::new();
        let document = episode(&dir, OP);
        // the cut at 2 s: no edge is on it
        let snapped = run(&document, &mut finder(48, 49)).unwrap();
        assert_eq!(snapped, Snapped::default());
    }

    #[test]
    fn a_document_without_a_video_cannot_snap() {
        let dir = TempDir::new();
        let mut document = episode(&dir, OP);
        document.remembered_videos.clear();
        let error = run(&document, &mut finder(36, 37)).unwrap_err();
        assert!(error.0.ends_with("has no video"), "{error}");
    }

    #[test]
    fn a_missing_video_is_said() {
        let dir = TempDir::new();
        let document = episode(&dir, OP);
        let mut source = CutFinder::new(Cuts(HashMap::new()));
        let error = run(&document, &mut source).unwrap_err();
        assert!(error.0.contains("Media not found"), "{error}");
    }
}
