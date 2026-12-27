//! What the video shows from the active document: its ASS (with
//! autobreak's breaks when the `autobreak` setting is on), its `Video
//! Crop` and the `fonts_dir` setting. Python's `VideoSession`
//! `_sync_subtitles` hands mpv the same through `sub-add` and
//! `video-crop`; here the player gets none of it (visub-cli's
//! `reload_subtitles` is a no-op) and the pane lays the subtitles out
//! itself.
//!
//! The text is written again only when the document's content version,
//! the language it shows or the `autobreak` setting changed, so a steady
//! frame or playback costs one comparison.
//!
//! Difference from Python: the scripts' postprocess isn't previewed;
//! lines with one show as written, since the pane reaches no script host.

use std::sync::Arc;

use visub_core::ass::{DumpOptions, dump_ass};
use visub_core::includes::IncludeCache;
use visub_core::media::video_crop::{Crop, video_crop_of};
use visub_core::session::Core;
use visub_render::fonts;

/// What was last written from the active document.
#[derive(Debug, Default)]
pub(crate) struct DocumentSubs {
    /// The editor's content version and the `autobreak` setting `text`
    /// was written for.
    written: Option<(u64, bool)>,
    /// The language it shows.
    language: String,
    fonts_setting: Option<String>,
    includes: IncludeCache,
    pub(crate) text: Option<Arc<str>>,
    pub(crate) crop: Option<Crop>,
    pub(crate) fonts_dir: Option<Arc<str>>,
}

impl DocumentSubs {
    /// Catches up with `core`'s active document and settings.
    pub(crate) fn follow(&mut self, core: &Core) {
        let editor = &core.editor;
        let setting = editor.settings.fonts_dir.as_str();
        if self.fonts_setting.as_deref() != Some(setting) {
            self.fonts_setting = Some(setting.to_owned());
            self.fonts_dir =
                fonts::resolve(setting).map(|dir| Arc::from(dir.to_string_lossy().as_ref()));
        }
        let active = core.documents.active();
        let language = active
            .and_then(|open| open.document.view.as_deref())
            .map_or("", |view| view.0.as_str());
        let autobreak = editor.settings.autobreak;
        let written = Some((editor.content_version, autobreak));
        if self.written == written && self.language == language {
            return;
        }
        self.written = written;
        language.clone_into(&mut self.language);
        let Some(open) = active else {
            self.text = None;
            self.crop = None;
            return;
        };
        self.crop = video_crop_of(&open.document, &mut self.includes).unwrap_or_else(|error| {
            log::warn!("the video is shown whole: {error}");
            None
        });
        let includes = &mut self.includes;
        let dumped = editor.measurer.with_breaker(autobreak, |autobreak| {
            dump_ass(
                &open.document,
                includes,
                DumpOptions {
                    autobreak,
                    ..DumpOptions::default()
                },
            )
        });
        self.text = match dumped {
            Ok(text) => Some(Arc::from(text)),
            Err(error) => {
                log::warn!("no subtitles over the video: {error}");
                None
            }
        };
    }
}
