//! What the video shows over the frame: Python's
//! `VideoSession._resync_subtitles`. The active document goes out as ASS
//! (with autobreak's breaks as the `autobreak` setting says, and its
//! lines with a `postprocess` run through the document's scripts, as
//! Python dumps with `scripts`), with its `Video Crop`, to the active
//! video ([`MediaHost::show_preview`]), and the `fonts_dir` setting to
//! the player. [`Core::sync_preview`] does it when the document's
//! content, the language shown, the video or either setting changed;
//! `Session::pump` calls it every turn, as Python's poll did.
//!
//! The scripts belong to the frontend (moosub-lua): it installs them as
//! [`PreviewScripts`], run with the session's trust. Without, scripted
//! lines show as written. What they report (a failure, untrusted
//! scripts) is flashed, as Python flashed it.
//!
//! A view that shows nothing until asked (headless) sets the sync
//! [`lazy`](PreviewSync::set_lazy): the pump then leaves the preview
//! alone and [`Core::show_preview_now`] builds it for a screenshot.
//!
//! The scripts may take long: a frontend that shows the preview live
//! runs them off the loop's thread (Python's `previewing()`), shows what
//! it has meanwhile and [`reload`](PreviewSync::reload)s when they are
//! done, posting through [`PreviewContext::jobs`].

use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use crate::ass::{DumpError, DumpOptions, dump_ass};
use crate::changes::Topic;
use crate::document::Document;
use crate::editor::Editor;
use crate::includes::IncludeCache;
use crate::jobs::Jobs;
use crate::media::host::MediaHost;
use crate::media::video_crop::{Crop, video_crop_of};
use crate::scripting::TrustStore;
use crate::session::Core;

/// The subtitles and crop handed to a video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub subtitles: Arc<str>,
    pub crop: Option<Crop>,
}

/// What the preview's scripts run with.
#[derive(Debug, Clone, Copy)]
pub struct PreviewContext<'a> {
    pub trust: &'a TrustStore,
    /// The `trust_all_scripts` setting.
    pub trust_all: bool,
    /// To post a reload (or a flash) from another thread.
    pub jobs: &'a Jobs,
}

/// The document's scripts, for the preview.
pub trait PreviewScripts {
    /// `document` as ASS to show ([`dump_ass`] with these `options` and
    /// a script host that runs the scripts it may: every script with
    /// `trust_all`, else the trusted ones).
    fn dump(
        &self,
        document: &Document,
        includes: &mut IncludeCache,
        options: DumpOptions<'_>,
        context: PreviewContext<'_>,
    ) -> Result<String, DumpError>;

    /// As [`dump`](Self::dump) for an export: every script the trust list
    /// allows has run when it returns, whatever the preview does for a
    /// live video.
    fn export(
        &self,
        document: &Document,
        includes: &mut IncludeCache,
        options: DumpOptions<'_>,
        context: PreviewContext<'_>,
    ) -> Result<String, DumpError> {
        self.dump(document, includes, options, context)
    }

    /// What the scripts reported since the last call, to flash.
    fn take_reports(&self) -> Vec<String> {
        Vec::new()
    }
}

/// What was last shown, and the scripts to show it with.
#[derive(Default)]
pub struct PreviewSync {
    scripts: Option<Box<dyn PreviewScripts>>,
    /// The key of what the active video was last given.
    key: Option<u64>,
    /// The `fonts_dir` setting last sent.
    fonts: Option<String>,
    /// Built only when asked ([`Core::show_preview_now`]).
    lazy: bool,
    includes: IncludeCache,
}

impl fmt::Debug for PreviewSync {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreviewSync")
            .field("scripts", &self.scripts.is_some())
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl PreviewSync {
    /// Runs the document's scripts with `scripts` from now on.
    pub fn set_scripts(&mut self, scripts: Option<Box<dyn PreviewScripts>>) {
        self.scripts = scripts;
        self.key = None;
    }

    /// The scripts the preview runs, if a frontend installed any.
    pub fn scripts(&self) -> Option<&dyn PreviewScripts> {
        self.scripts.as_deref()
    }

    /// Lays the subtitles out afresh at the next sync (Python's
    /// `reload_subtitles`: new fonts, a script's results).
    pub const fn reload(&mut self) {
        self.key = None;
    }

    /// Leaves the preview to [`Core::show_preview_now`]: for a view
    /// that shows nothing until a screenshot asks.
    pub const fn set_lazy(&mut self, lazy: bool) {
        self.lazy = lazy;
    }
}

/// The directory a `fonts_dir` setting names, `~` expanded; `None` when
/// it is empty.
fn fonts_dir(setting: &str) -> Option<String> {
    let setting = setting.trim();
    if setting.is_empty() {
        return None;
    }
    let home = std::env::home_dir().filter(|home| !home.as_os_str().is_empty());
    let path = match (setting.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) if rest.starts_with('/') => home.join(&rest[1..]),
        _ => PathBuf::from(setting),
    };
    Some(path.to_string_lossy().into_owned())
}

impl Core {
    /// Gives the active video the active document's subtitles if they
    /// changed since it was last given them; [`Topic::MEDIA`] if it did.
    pub fn sync_preview(&mut self) -> Topic {
        if self.editor.services.preview.lazy {
            return Topic::NONE;
        }
        self.show_preview_now()
    }

    /// [`sync_preview`](Self::sync_preview), also when the sync is lazy:
    /// a screenshot's.
    pub fn show_preview_now(&mut self) -> Topic {
        let open = self.documents.active();
        let key = open.map(|open| {
            let mut hasher = DefaultHasher::new();
            (open.key, open.history.content_version()).hash(&mut hasher);
            open.document
                .view
                .as_ref()
                .map(|view| &view.0)
                .hash(&mut hasher);
            self.editor
                .services
                .media
                .host()
                .and_then(MediaHost::video_path)
                .hash(&mut hasher);
            hasher.finish()
        });
        self.editor
            .show_preview(open.map(|open| &open.document), key)
    }
}

impl Editor {
    /// Gives the active video `document`'s subtitles, its scripts run
    /// as the trust list says, unless `key` says they are those it was last
    /// given; `None` always gives them.
    pub fn show_preview(&mut self, document: Option<&Document>, key: Option<u64>) -> Topic {
        let Some(host) = self.services.media.host() else {
            return Topic::NONE;
        };
        if host.video_path().is_none() {
            return Topic::NONE;
        }
        let settings = &self.settings;
        let preview = &mut self.services.preview;
        let mut topics = Topic::NONE;
        if preview.fonts.as_deref() != Some(settings.fonts_dir.as_str()) {
            preview.fonts = Some(settings.fonts_dir.clone());
            let dir = fonts_dir(&settings.fonts_dir);
            let (playback, target) = self.services.media.playback_with_target();
            playback.set_fonts_dir(target, dir.as_deref());
            topics |= Topic::MEDIA;
        }
        let key = key.map(|key| {
            let mut hasher = DefaultHasher::new();
            (key, settings.autobreak, settings.trust_all_scripts).hash(&mut hasher);
            hasher.finish()
        });
        let Some(document) = document else {
            return topics;
        };
        if key.is_some() && key == preview.key {
            return topics;
        }
        preview.key = key;
        let (crop, bad_crop) = match video_crop_of(document, &mut preview.includes) {
            Ok(crop) => (crop, None),
            Err(error) => (None, Some(format!("The video is shown whole: {error}"))),
        };
        let includes = &mut preview.includes;
        let scripts = preview.scripts.as_deref();
        let context = PreviewContext {
            trust: &self.services.trust,
            trust_all: settings.trust_all_scripts,
            jobs: &self.services.jobs,
        };
        let dumped = self
            .services
            .measurer
            .with_breaker(settings.autobreak, |autobreak| {
                let options = DumpOptions {
                    autobreak,
                    ..DumpOptions::default()
                };
                match scripts {
                    Some(scripts) => scripts.dump(document, includes, options, context),
                    None => dump_ass(document, includes, options),
                }
            });
        let text = match dumped {
            Ok(text) => text,
            Err(error) => {
                self.flash(format!("No subtitles over the video: {error}"));
                return topics;
            }
        };
        if let Some(message) = bad_crop {
            self.flash(message);
        }
        let reports = self
            .services
            .preview
            .scripts
            .as_ref()
            .map(|scripts| scripts.take_reports());
        for report in reports.into_iter().flatten() {
            self.flash(report);
        }
        if let Some(host) = self.services.media.host_mut() {
            host.show_preview(&Preview {
                subtitles: Arc::from(text),
                crop,
            });
        }
        topics | Topic::MEDIA
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_fonts_dir_is_none() {
        assert_eq!(fonts_dir("  "), None);
        assert_eq!(fonts_dir("/x/fonts").as_deref(), Some("/x/fonts"));
    }
}
