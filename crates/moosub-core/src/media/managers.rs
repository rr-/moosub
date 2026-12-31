//! The document-scoped managers: `BinManager`, `AudioManager` and
//! `VideoManager`.
//!
//! Each tracks the active document's media. One document has at most one
//! session for its whole life, kept until the document is evicted and
//! keyed by its [`OpenDocument::key`](crate::session::OpenDocument::key).
//! Python's two hooks (`changed`, `active_session_changed`) become one
//! returned [`Topic::MEDIA`]: whoever switches documents or polls passes
//! it on.
//!
//! Python builds a bin cache on a thread of the manager's own and reports
//! from it. [`BinCache::spawn`] already returns at once and reports over
//! its progress channel, so here the manager builds on the caller's
//! thread and learns of readiness or failure from [`BinManager::poll`],
//! on the caller's thread too: nothing needs a lock or marshalling.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::changes::Topic;
use crate::document::Document;
use crate::event_hook::Outbox;
use crate::media::bin_cache::{BinCache, FillEvent};
use crate::media::video_band::VideoBand;
use crate::media_entries::MediaEntry;
use crate::session::{Documents, SessionEvent};

/// Python's `first_existing_entry`: the first entry whose resolved path
/// exists on disk.
pub fn first_existing_entry(entries: &[MediaEntry]) -> Option<&MediaEntry> {
    entries
        .iter()
        .find(|entry| Path::new(&entry.resolved_path).exists())
}

/// The document's video, or why there is none.
pub fn video_entry(document: &Document) -> Result<&MediaEntry, &'static str> {
    first_existing_entry(&document.remembered_videos).ok_or(
        if document.remembered_videos.is_empty() {
            "No video loaded: open one with :video PATH"
        } else {
            "The remembered video is missing from disk: open another with :video PATH"
        },
    )
}

/// The document's `Audio File`, or why there is none (the spectrogram's
/// rule: no fallback to the video).
pub fn audio_entry(document: &Document) -> Result<&MediaEntry, &'static str> {
    first_existing_entry(&document.remembered_audios).ok_or(
        if document.remembered_audios.is_empty() {
            "No audio loaded: open one with :audio PATH"
        } else {
            "The remembered audio is missing from disk: open another with :audio PATH"
        },
    )
}

/// The audio [`AudioManager`] plays: the `Audio File`, else, when none is
/// set at all, the video's own audio track. A configured but missing
/// `Audio File` is still an error.
pub fn audio_or_video_entry(document: &Document) -> Result<&MediaEntry, &'static str> {
    match audio_entry(document) {
        Err(why) if document.remembered_audios.is_empty() => {
            first_existing_entry(&document.remembered_videos).ok_or(why)
        }
        found => found,
    }
}

/// What every manager shows: whose session, the error, the path.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Shown {
    session: Option<u64>,
    error: Option<String>,
    path: Option<String>,
}

impl Shown {
    fn apply(&mut self, shown: Self) -> Topic {
        if *self == shown {
            return Topic::NONE;
        }
        *self = shown;
        Topic::MEDIA
    }
}

/// A bin cache a [`BinManager`] keeps: the cache itself or a view over
/// one.
pub trait ManagedBins {
    fn bin_cache(&self) -> &BinCache;
    /// Stop the worker and wait for it to save.
    fn stop(&mut self);
}

impl ManagedBins for BinCache {
    fn bin_cache(&self) -> &BinCache {
        self
    }

    fn stop(&mut self) {
        Self::stop(self);
    }
}

impl ManagedBins for VideoBand {
    fn bin_cache(&self) -> &BinCache {
        self.cache()
    }

    fn stop(&mut self) {
        Self::stop(self);
    }
}

struct BinEntry<T> {
    bins: T,
    path: String,
    ready: bool,
    error: Option<String>,
}

type Find = fn(&Document) -> Result<&MediaEntry, &'static str>;
type Build<T> = Box<dyn FnMut(&Path, &Document) -> Result<T, String>>;
type Open<S> = Box<dyn FnMut(&Path, &Document) -> S>;

/// Python's `BinManager`: the active document's spectrogram or video band
/// cache, built as soon as the document is shown.
pub struct BinManager<T> {
    find: Find,
    build: Build<T>,
    sessions: BTreeMap<u64, BinEntry<T>>,
    active: Option<u64>,
    shown: Shown,
    events: Outbox<FillEvent>,
}

impl<T> std::fmt::Debug for BinManager<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BinManager")
            .field("documents", &self.sessions.len())
            .field("shown", &self.shown)
            .finish_non_exhaustive()
    }
}

impl<T: ManagedBins> BinManager<T> {
    /// `find` picks the document's file ([`audio_entry`] for the
    /// spectrogram, [`video_entry`] for the band); `build` spawns the
    /// cache for it (the document gives the rest, such as the audio
    /// track), and must return at once.
    pub fn new(
        find: Find,
        build: impl FnMut(&Path, &Document) -> Result<T, String> + 'static,
    ) -> Self {
        Self {
            find,
            build: Box::new(build),
            sessions: BTreeMap::new(),
            active: None,
            shown: Shown::default(),
            events: Outbox::default(),
        }
    }

    /// The active document's cache once its store is ready.
    pub fn active_cache(&self) -> Option<&T> {
        let entry = self.sessions.get(&self.shown.session?)?;
        entry.ready.then_some(&entry.bins)
    }

    /// As [`active_cache`](Self::active_cache), to find the band's cuts.
    pub fn active_cache_mut(&mut self) -> Option<&mut T> {
        let entry = self.sessions.get_mut(&self.shown.session?)?;
        entry.ready.then_some(&mut entry.bins)
    }

    pub fn error(&self) -> Option<&str> {
        self.shown.error.as_deref()
    }

    pub fn current_path(&self) -> Option<&str> {
        self.shown.path.as_deref()
    }

    pub fn is_ready(&self) -> bool {
        self.active_cache().is_some()
    }

    /// The session switched documents (`None`: none is open).
    pub fn set_active_document(&mut self, document: Option<(u64, &Document)>) -> Topic {
        self.active = document.map(|(key, _)| key);
        let Some((key, document)) = document else {
            return self.shown.apply(Shown::default());
        };
        if !self.sessions.contains_key(&key) {
            let path = match (self.find)(document) {
                Ok(entry) => entry.resolved_path.clone(),
                Err(why) => {
                    return self.shown.apply(Shown {
                        error: Some(why.to_owned()),
                        ..Shown::default()
                    });
                }
            };
            match (self.build)(Path::new(&path), document) {
                Ok(bins) => {
                    let ready = bins.bin_cache().n_bins().is_some();
                    let entry = BinEntry {
                        bins,
                        path,
                        ready,
                        error: None,
                    };
                    self.sessions.insert(key, entry);
                }
                Err(why) => {
                    return self.shown.apply(Shown {
                        error: Some(why),
                        ..Shown::default()
                    });
                }
            }
        }
        self.show(key)
    }

    fn show(&mut self, key: u64) -> Topic {
        let shown = self
            .sessions
            .get(&key)
            .map_or_else(Shown::default, |entry| Shown {
                session: Some(key),
                error: entry.error.clone(),
                path: Some(entry.path.clone()),
            });
        self.shown.apply(shown)
    }

    /// Take in what the caches' workers reported: a store becoming ready
    /// or failing to open. [`Topic::MEDIA`] when the active one changed.
    pub fn poll(&mut self) -> Topic {
        let mut changed = false;
        for (key, entry) in &mut self.sessions {
            self.events.clear();
            entry.bins.bin_cache().poll_progress(&mut self.events);
            for event in self.events.as_slice() {
                match event {
                    FillEvent::Progress(_) => {
                        if !entry.ready && entry.bins.bin_cache().n_bins().is_some() {
                            entry.ready = true;
                            changed |= self.active == Some(*key);
                        }
                    }
                    FillEvent::Failed(error) => {
                        entry.error = Some(error.to_string());
                        changed |= self.active == Some(*key);
                    }
                }
            }
        }
        match self.active {
            Some(key) if changed => self.show(key) | Topic::MEDIA,
            _ => Topic::NONE,
        }
    }

    /// The document closed: drop its cache (its worker stops on its own).
    pub fn evict_document(&mut self, key: u64) {
        self.sessions.remove(&key);
    }

    /// Stop every worker and wait for it, saving what it filled.
    pub fn stop_all(&mut self) {
        for entry in self.sessions.values_mut() {
            entry.bins.stop();
        }
    }
}

/// What an [`AudioManager`] keeps per document.
pub trait DocumentAudio {
    fn is_ready(&self) -> bool;
    fn error(&self) -> Option<&str>;
}

/// Python's `AudioManager`: lazy. Switching documents shows an audio
/// already opened, or the path it would open; opening waits for
/// [`AudioManager::ensure_active_audio`], since indexing audio is slow and
/// often not needed.
pub struct AudioManager<S> {
    open: Open<S>,
    sessions: BTreeMap<u64, (S, String)>,
    active: Option<u64>,
    shown: Shown,
}

impl<S> std::fmt::Debug for AudioManager<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioManager")
            .field("documents", &self.sessions.len())
            .field("shown", &self.shown)
            .finish_non_exhaustive()
    }
}

impl<S: DocumentAudio> AudioManager<S> {
    pub fn new(open: impl FnMut(&Path, &Document) -> S + 'static) -> Self {
        Self {
            open: Box::new(open),
            sessions: BTreeMap::new(),
            active: None,
            shown: Shown::default(),
        }
    }

    pub fn active_session(&self) -> Option<&S> {
        self.sessions
            .get(&self.shown.session?)
            .map(|(session, _)| session)
    }

    pub fn error(&self) -> Option<&str> {
        self.shown.error.as_deref()
    }

    pub fn current_path(&self) -> Option<&str> {
        self.shown.path.as_deref()
    }

    pub fn is_ready(&self) -> bool {
        self.active_session().is_some_and(DocumentAudio::is_ready)
    }

    fn shown_for(&self, key: u64, document: &Document) -> Shown {
        if let Some((session, path)) = self.sessions.get(&key) {
            return Shown {
                session: Some(key),
                error: session.error().map(str::to_owned),
                path: Some(path.clone()),
            };
        }
        match audio_or_video_entry(document) {
            Ok(entry) => Shown {
                path: Some(entry.resolved_path.clone()),
                ..Shown::default()
            },
            Err(why) => Shown {
                error: Some(why.to_owned()),
                ..Shown::default()
            },
        }
    }

    pub fn set_active_document(&mut self, document: Option<(u64, &Document)>) -> Topic {
        self.active = document.map(|(key, _)| key);
        let shown = document.map_or_else(Shown::default, |(key, document)| {
            self.shown_for(key, document)
        });
        self.shown.apply(shown)
    }

    /// Open the active document's audio unless it is open already; the
    /// caller passes the document the session has active.
    pub fn ensure_active_audio(&mut self, document: &Document) -> (Option<&S>, Topic) {
        let Some(key) = self.active else {
            return (None, Topic::NONE);
        };
        if !self.sessions.contains_key(&key)
            && let Ok(entry) = audio_or_video_entry(document)
        {
            let path = entry.resolved_path.clone();
            let session = (self.open)(Path::new(&path), document);
            self.sessions.insert(key, (session, path));
        }
        let topic = self.shown.apply(self.shown_for(key, document));
        (self.active_session(), topic)
    }

    pub fn evict_document(&mut self, key: u64) {
        self.sessions.remove(&key);
    }
}

/// What a [`VideoManager`] keeps per document.
pub trait DocumentVideo {
    fn error(&self) -> Option<&str>;
    fn pause(&mut self);
    fn stop(&mut self);
    /// Lay the subtitles out afresh at the next sync.
    fn reload_subtitles(&mut self);
    fn set_autobreak(&mut self, enabled: bool);
}

/// Python's `VideoManager`: eager. Switching documents pauses (not
/// stops) the outgoing video, so its player stays warm for a switch back,
/// and opens the new document's at once.
pub struct VideoManager<S> {
    open: Open<S>,
    sessions: BTreeMap<u64, (S, PathBuf)>,
    shown: Shown,
    autobreak: bool,
}

impl<S> std::fmt::Debug for VideoManager<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoManager")
            .field("documents", &self.sessions.len())
            .field("shown", &self.shown)
            .finish_non_exhaustive()
    }
}

impl<S: DocumentVideo> VideoManager<S> {
    pub fn new(open: impl FnMut(&Path, &Document) -> S + 'static) -> Self {
        Self {
            open: Box::new(open),
            sessions: BTreeMap::new(),
            shown: Shown::default(),
            autobreak: true,
        }
    }

    pub fn active_session(&self) -> Option<&S> {
        self.sessions
            .get(&self.shown.session?)
            .map(|(session, _)| session)
    }

    pub fn active_session_mut(&mut self) -> Option<&mut S> {
        self.sessions
            .get_mut(&self.shown.session?)
            .map(|(session, _)| session)
    }

    pub fn error(&self) -> Option<&str> {
        self.shown.error.as_deref()
    }

    pub fn current_path(&self) -> Option<&str> {
        self.shown.path.as_deref()
    }

    /// Whether the video shows autobreak's breaks; a change reloads every
    /// video's subtitles.
    pub fn set_autobreak(&mut self, enabled: bool) {
        if self.autobreak != enabled {
            self.autobreak = enabled;
            for (session, _) in self.sessions.values_mut() {
                session.set_autobreak(enabled);
            }
        }
    }

    /// Lay the subtitles out afresh in every video (say, for new fonts).
    pub fn reload_subtitles(&mut self) {
        for (session, _) in self.sessions.values_mut() {
            session.reload_subtitles();
        }
    }

    pub fn set_active_document(&mut self, document: Option<(u64, &Document)>) -> Topic {
        if let Some(session) = self.active_session_mut() {
            session.pause();
        }
        let shown = match document {
            None => Shown::default(),
            Some((key, document)) => self.resolve(key, document),
        };
        self.shown.apply(shown)
    }

    fn resolve(&mut self, key: u64, document: &Document) -> Shown {
        if !self.sessions.contains_key(&key) {
            let path = match video_entry(document) {
                Ok(entry) => PathBuf::from(&entry.resolved_path),
                Err(why) => {
                    return Shown {
                        error: Some(why.to_owned()),
                        ..Shown::default()
                    };
                }
            };
            let mut session = (self.open)(&path, document);
            session.set_autobreak(self.autobreak);
            self.sessions.insert(key, (session, path));
        }
        let (session, path) = &self.sessions[&key];
        Shown {
            session: Some(key),
            error: session.error().map(str::to_owned),
            path: Some(path.to_string_lossy().into_owned()),
        }
    }

    /// The active video's error, read again: a video opening on a
    /// worker has none until it fails.
    pub fn refresh_error(&mut self) -> Topic {
        let Some(key) = self.shown.session else {
            return Topic::NONE;
        };
        let (session, path) = &self.sessions[&key];
        let shown = Shown {
            session: Some(key),
            error: session.error().map(str::to_owned),
            path: Some(path.to_string_lossy().into_owned()),
        };
        self.shown.apply(shown)
    }

    pub fn stop_all(&mut self) {
        for (session, _) in self.sessions.values_mut() {
            session.stop();
        }
    }

    /// The document closed: stop its video. What is shown changes with
    /// the active document, which the session moves next.
    pub fn evict_document(&mut self, key: u64) {
        if let Some((mut session, _)) = self.sessions.remove(&key) {
            session.stop();
        }
    }
}

/// A manager that follows the session's active document.
pub trait DocumentScoped {
    fn set_active_document(&mut self, document: Option<(u64, &Document)>) -> Topic;
    fn evict_document(&mut self, key: u64);
}

impl<T: ManagedBins> DocumentScoped for BinManager<T> {
    fn set_active_document(&mut self, document: Option<(u64, &Document)>) -> Topic {
        Self::set_active_document(self, document)
    }

    fn evict_document(&mut self, key: u64) {
        Self::evict_document(self, key);
    }
}

impl<S: DocumentAudio> DocumentScoped for AudioManager<S> {
    fn set_active_document(&mut self, document: Option<(u64, &Document)>) -> Topic {
        Self::set_active_document(self, document)
    }

    fn evict_document(&mut self, key: u64) {
        Self::evict_document(self, key);
    }
}

impl<S: DocumentVideo> DocumentScoped for VideoManager<S> {
    fn set_active_document(&mut self, document: Option<(u64, &Document)>) -> Topic {
        Self::set_active_document(self, document)
    }

    fn evict_document(&mut self, key: u64) {
        Self::evict_document(self, key);
    }
}

/// Pass a session event on to a manager: what Python's `Session` does
/// by calling `_set_active_document` and `evict_document` itself.
pub fn follow(
    manager: &mut dyn DocumentScoped,
    event: SessionEvent,
    documents: &Documents,
) -> Topic {
    match event {
        SessionEvent::ActiveDocumentChanged(_) => {
            let active = documents.active().map(|open| (open.key, &open.document));
            manager.set_active_document(active)
        }
        SessionEvent::DocumentEvicted(key) => {
            manager.evict_document(key);
            Topic::NONE
        }
        SessionEvent::MediaChanged => {
            // Python's `reload_media`: forget the old file's sessions,
            // then show the active document again
            let Some(open) = documents.active() else {
                return Topic::NONE;
            };
            manager.evict_document(open.key);
            manager.set_active_document(Some((open.key, &open.document)))
        }
        SessionEvent::PathChanged(_) => Topic::NONE,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::rc::Rc;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::media::backend::MediaError;
    use crate::media::bin_cache::{BinStore, ComputeBin};
    use crate::test_support::TempDir;

    struct Zero;

    impl ComputeBin for Zero {
        fn compute(&mut self, _bin: usize, _parts: &mut [Vec<u8>]) {}
    }

    fn entry(path: &Path) -> MediaEntry {
        MediaEntry {
            raw_path: path.to_string_lossy().into_owned(),
            resolved_path: path.to_string_lossy().into_owned(),
        }
    }

    /// A document naming `videos` and `audios`, the files that exist made.
    fn document(dir: &TempDir, videos: &[&str], audios: &[&str], made: &[&str]) -> Document {
        for name in made {
            fs::write(dir.path().join(name), b"").unwrap();
        }
        let mut document = Document::new();
        let entries = |names: &[&str]| names.iter().map(|n| entry(&dir.path().join(n))).collect();
        document.remembered_videos = entries(videos);
        document.remembered_audios = entries(audios);
        document
    }

    fn poll_until(
        manager: &mut BinManager<BinCache>,
        done: impl Fn(&BinManager<BinCache>) -> bool,
    ) {
        let start = Instant::now();
        while !done(manager) {
            manager.poll();
            assert!(start.elapsed() < Duration::from_secs(10), "{manager:?}");
            std::thread::yield_now();
        }
    }

    #[test]
    fn entries_take_the_first_file_that_exists() {
        let dir = TempDir::new();
        let doc = document(&dir, &["gone.mkv", "ep.mkv"], &[], &["ep.mkv"]);
        assert!(video_entry(&doc).unwrap().resolved_path.ends_with("ep.mkv"));
        assert_eq!(
            audio_entry(&doc),
            Err("No audio loaded: open one with :audio PATH")
        );
        // no Audio File at all: the video's track
        assert!(
            audio_or_video_entry(&doc)
                .unwrap()
                .resolved_path
                .ends_with("ep.mkv")
        );
        let doc = document(&dir, &["ep.mkv"], &["gone.flac"], &[]);
        assert_eq!(
            audio_or_video_entry(&doc),
            Err("The remembered audio is missing from disk: open another with :audio PATH")
        );
        let doc = document(&dir, &["gone.mkv"], &[], &[]);
        assert_eq!(
            video_entry(&doc),
            Err("The remembered video is missing from disk: open another with :video PATH")
        );
        assert_eq!(
            video_entry(&Document::new()),
            Err("No video loaded: open one with :video PATH")
        );
    }

    #[test]
    fn a_bin_cache_is_built_once_and_ready_when_its_worker_says() {
        let dir = TempDir::new();
        let doc = document(&dir, &[], &["ep.flac"], &["ep.flac"]);
        let (open, opened) = mpsc::channel::<()>();
        let opened = Rc::new(RefCell::new(Some(opened)));
        let builds = Rc::new(RefCell::new(0));
        let counted = Rc::clone(&builds);
        let mut manager = BinManager::new(audio_entry, move |_path: &Path, _: &Document| {
            *counted.borrow_mut() += 1;
            let gate = opened.borrow_mut().take().unwrap();
            BinCache::spawn(None, move || {
                gate.recv()
                    .map_err(|_| MediaError::Decode("closed".to_owned()))?;
                Ok((BinStore::new(4, &[("data", &[1])], None), Zero))
            })
            .map_err(|error| error.to_string())
        });
        assert_eq!(manager.set_active_document(Some((1, &doc))), Topic::MEDIA);
        assert!(manager.current_path().unwrap().ends_with("ep.flac"));
        assert!(!manager.is_ready());
        assert_eq!(manager.poll(), Topic::NONE);
        open.send(()).unwrap();
        poll_until(&mut manager, BinManager::is_ready);
        // away and back: the same cache, nothing to report
        assert_eq!(manager.set_active_document(None), Topic::MEDIA);
        manager.set_active_document(Some((1, &doc)));
        assert!(manager.is_ready());
        assert_eq!(*builds.borrow(), 1);
        manager.evict_document(1);
        manager.stop_all();
    }

    #[test]
    fn a_cache_that_fails_to_open_shows_why() {
        let dir = TempDir::new();
        let doc = document(&dir, &[], &["ep.flac"], &["ep.flac"]);
        let mut manager = BinManager::new(audio_entry, |_path: &Path, _: &Document| {
            BinCache::spawn::<Zero>(None, || Err(MediaError::NotFound("ep.flac".to_owned())))
                .map_err(|error| error.to_string())
        });
        manager.set_active_document(Some((1, &doc)));
        poll_until(&mut manager, |manager| manager.error().is_some());
        assert!(!manager.is_ready());
        let mut missing = BinManager::new(
            audio_entry,
            |_path: &Path, _: &Document| -> Result<BinCache, _> { unreachable!() },
        );
        missing.set_active_document(Some((2, &Document::new())));
        assert_eq!(
            missing.error(),
            Some("No audio loaded: open one with :audio PATH")
        );
    }

    #[derive(Debug, Default)]
    struct Log(Vec<String>);

    struct FakeMedia {
        name: String,
        log: Rc<RefCell<Log>>,
        /// Why it failed, once it did.
        error: Option<String>,
    }

    impl DocumentAudio for FakeMedia {
        fn is_ready(&self) -> bool {
            true
        }

        fn error(&self) -> Option<&str> {
            None
        }
    }

    impl DocumentVideo for FakeMedia {
        fn error(&self) -> Option<&str> {
            self.error.as_deref()
        }

        fn pause(&mut self) {
            self.log.borrow_mut().0.push(format!("pause {}", self.name));
        }

        fn stop(&mut self) {
            self.log.borrow_mut().0.push(format!("stop {}", self.name));
        }

        fn reload_subtitles(&mut self) {
            self.log
                .borrow_mut()
                .0
                .push(format!("reload {}", self.name));
        }

        fn set_autobreak(&mut self, enabled: bool) {
            self.log
                .borrow_mut()
                .0
                .push(format!("autobreak {enabled} {}", self.name));
        }
    }

    fn opener(log: &Rc<RefCell<Log>>) -> impl FnMut(&Path, &Document) -> FakeMedia + 'static {
        let log = Rc::clone(log);
        move |path, _document| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            log.borrow_mut().0.push(format!("open {name}"));
            FakeMedia {
                name,
                log: Rc::clone(&log),
                error: None,
            }
        }
    }

    #[test]
    fn a_video_that_fails_after_opening_shows_its_error_once_refreshed() {
        let dir = TempDir::new();
        let log = Rc::new(RefCell::new(Log::default()));
        let mut manager = VideoManager::new(opener(&log));
        let doc = document(&dir, &["one.mkv"], &[], &["one.mkv"]);
        manager.set_active_document(Some((1, &doc)));
        assert_eq!(manager.error(), None, "still opening");
        manager.active_session_mut().unwrap().error = Some("broken".to_owned());
        assert_eq!(manager.refresh_error(), Topic::MEDIA);
        assert_eq!(manager.error(), Some("broken"));
        assert_eq!(manager.refresh_error(), Topic::NONE, "nothing new");
    }

    #[test]
    fn a_manager_follows_the_session_and_forgets_closed_documents() {
        let dir = TempDir::new();
        let log = Rc::new(RefCell::new(Log::default()));
        let mut manager = VideoManager::new(opener(&log));
        let mut documents = Documents::default();
        documents.add(document(&dir, &["one.mkv"], &[], &["one.mkv"]), 10);
        let event = |documents: &mut Documents| {
            let events = documents.outbox.as_slice().to_vec();
            documents.outbox.clear();
            events
        };
        for each in event(&mut documents) {
            follow(&mut manager, each, &documents);
        }
        assert!(manager.current_path().unwrap().ends_with("one.mkv"));
        documents.close(0).unwrap();
        let mut topic = Topic::NONE;
        for each in event(&mut documents) {
            topic |= follow(&mut manager, each, &documents);
        }
        assert_eq!(topic, Topic::MEDIA);
        assert_eq!(manager.current_path(), None);
        assert_eq!(
            log.borrow().0.last().map(String::as_str),
            Some("stop one.mkv")
        );
    }

    #[test]
    fn a_media_change_reopens_the_active_documents_sessions() {
        let dir = TempDir::new();
        let log = Rc::new(RefCell::new(Log::default()));
        let mut manager = VideoManager::new(opener(&log));
        let mut documents = Documents::default();
        documents.add(document(&dir, &["one.mkv"], &[], &["one.mkv"]), 10);
        follow(
            &mut manager,
            SessionEvent::ActiveDocumentChanged(Some(0)),
            &documents,
        );
        follow(&mut manager, SessionEvent::MediaChanged, &documents);
        let opened = log
            .borrow()
            .0
            .iter()
            .filter(|l| *l == "open one.mkv")
            .count();
        assert_eq!(opened, 2);
        assert!(manager.current_path().unwrap().ends_with("one.mkv"));
    }

    #[test]
    fn audio_opens_only_when_asked() {
        let dir = TempDir::new();
        let doc = document(&dir, &["ep.mkv"], &[], &["ep.mkv"]);
        let log = Rc::new(RefCell::new(Log::default()));
        let mut manager = AudioManager::new(opener(&log));
        assert_eq!(manager.set_active_document(Some((1, &doc))), Topic::MEDIA);
        assert!(manager.current_path().unwrap().ends_with("ep.mkv"));
        assert!(manager.active_session().is_none());
        assert!(log.borrow().0.is_empty());
        let (session, topic) = manager.ensure_active_audio(&doc);
        assert!(session.is_some());
        assert_eq!(topic, Topic::MEDIA);
        assert!(manager.is_ready());
        manager.ensure_active_audio(&doc);
        assert_eq!(log.borrow().0, ["open ep.mkv"]);
    }

    #[test]
    fn switching_videos_pauses_the_old_one_and_evicting_stops_it() {
        let dir = TempDir::new();
        let one = document(&dir, &["one.mkv"], &[], &["one.mkv"]);
        let two = document(&dir, &["two.mkv"], &[], &["two.mkv"]);
        let log = Rc::new(RefCell::new(Log::default()));
        let mut manager = VideoManager::new(opener(&log));
        manager.set_active_document(Some((1, &one)));
        manager.set_active_document(Some((2, &two)));
        assert!(manager.current_path().unwrap().ends_with("two.mkv"));
        manager.set_autobreak(false);
        manager.evict_document(1);
        assert_eq!(
            log.borrow().0,
            [
                "open one.mkv",
                "autobreak true one.mkv",
                "pause one.mkv",
                "open two.mkv",
                "autobreak true two.mkv",
                "autobreak false one.mkv",
                "autobreak false two.mkv",
                "stop one.mkv",
            ]
        );
    }
}
