//! Port of `bubblesub2/script_cache.py`: what postprocess scripts made of a
//! line, kept on disk across runs.
//!
//! A script's events depend only on what it's given (the part of the
//! scripts its call reaches, the call, the line, its language, Script
//! Info and the line's style) and on the code of the helpers it calls,
//! which the engine names by its version ([`key`]'s `code`). All of that
//! goes into the key, so an export, or the editor, runs the scripts again
//! only for lines that changed.
//!
//! Entries are JSON, in a directory of the user's own under the cache
//! dir (`postprocess/`), so they outlive a reboot: one that is a link or
//! open to others turns the cache off. Entries no run has read for
//! [`MAX_AGE`] are pruned when a cache opens, and the least recently read
//! go first once all of them pass [`MAX_BYTES`].
//!
//! Differences from Python: the key is a sha256 fed field by field, not
//! of a JSON dump, and the fonts aren't in it (scripts can't outline text
//! yet), and failures to cache aren't logged (core has no logger). Like `media/preview_subs.rs`, the owner isn't checked: a
//! directory of someone else's closed to others can't be read at all.

use std::borrow::Cow;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ass::style_line;
use crate::document::AssStyle;
use crate::document::ordered_map::OrderedMap;
use crate::document::subtitle::SubtitleLine;
use crate::scripting::hex_digest;

/// Bump when what an entry holds changes.
const FORMAT: u32 = 1;
/// The directory under the cache dir.
pub const DIR: &str = "postprocess";
pub const MAX_AGE: Duration = Duration::from_hours(14 * 24);
pub const MAX_BYTES: u64 = 1024 * 1024 * 1024;

/// An event as an entry keeps it.
#[derive(Serialize, Deserialize)]
struct Entry<'a> {
    #[serde(borrow)]
    text: Cow<'a, str>,
    start_time_ms: i64,
    end_time_ms: i64,
    layer: i32,
    #[serde(borrow)]
    style: Cow<'a, str>,
    #[serde(borrow)]
    actor: Cow<'a, str>,
    margin_l: i32,
    margin_r: i32,
    margin_v: i32,
    #[serde(borrow)]
    effect: Cow<'a, str>,
}

impl<'a> Entry<'a> {
    fn of(line: &'a SubtitleLine) -> Self {
        Self {
            text: Cow::Borrowed(&line.text),
            start_time_ms: line.start_time_ms,
            end_time_ms: line.end_time_ms,
            layer: line.layer,
            style: Cow::Borrowed(&line.style),
            actor: Cow::Borrowed(&line.actor),
            margin_l: line.margin_l,
            margin_r: line.margin_r,
            margin_v: line.margin_v,
            effect: Cow::Borrowed(&line.extras().effect),
        }
    }

    fn into_line(self) -> SubtitleLine {
        let mut line = SubtitleLine {
            text: self.text.into_owned(),
            start_time_ms: self.start_time_ms,
            end_time_ms: self.end_time_ms,
            layer: self.layer,
            style: Arc::from(&*self.style),
            actor: self.actor.into_owned(),
            margin_l: self.margin_l,
            margin_r: self.margin_r,
            margin_v: self.margin_v,
            ..SubtitleLine::default()
        };
        if !self.effect.is_empty() {
            line.extras_mut().effect = self.effect.into_owned();
        }
        line
    }
}

/// The fields of a line that go into the key and into an entry.
fn feed_line(hash: &mut Sha256, line: &SubtitleLine) {
    for text in [&*line.text, &line.style, &line.actor, &line.extras().effect] {
        feed(hash, text.as_bytes());
    }
    for number in [line.start_time_ms, line.end_time_ms] {
        hash.update(number.to_le_bytes());
    }
    for number in [line.layer, line.margin_l, line.margin_r, line.margin_v] {
        hash.update(number.to_le_bytes());
    }
}

/// `bytes`, length first, so no two lists of fields feed alike.
fn feed(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

/// What goes into a script's result besides the line.
#[derive(Debug, Clone, Copy)]
pub struct KeyParts<'a> {
    /// The engine and its helpers, as a version.
    pub code: &'a str,
    /// The digest of what the call reaches in the scripts.
    pub reach: &'a str,
    pub postprocess: &'a str,
    pub language: &'a str,
    pub script_info: &'a OrderedMap<String>,
    pub style: Option<&'a AssStyle>,
}

/// The digest naming what a script makes of `line`.
pub fn key(parts: KeyParts<'_>, line: &SubtitleLine) -> String {
    let mut hash = Sha256::new();
    hash.update(FORMAT.to_le_bytes());
    for text in [parts.code, parts.reach, parts.postprocess, parts.language] {
        feed(&mut hash, text.as_bytes());
    }
    feed_line(&mut hash, line);
    let mut info: Vec<(&str, &String)> = parts.script_info.iter().collect();
    info.sort_unstable();
    hash.update((info.len() as u64).to_le_bytes());
    for (name, value) in info {
        feed(&mut hash, name.as_bytes());
        feed(&mut hash, value.as_bytes());
    }
    match parts.style {
        None => hash.update([0]),
        Some(style) => feed(&mut hash, style_line(style).as_bytes()),
    }
    hex_digest(hash.finalize().as_slice())
}

/// The cache directory, `None` once found unusable (or never given).
#[derive(Debug)]
pub struct ScriptCache {
    directory: Option<PathBuf>,
    ready: bool,
}

impl ScriptCache {
    /// A cache in `directory` (`cache_dir()/postprocess`), opened when
    /// first used.
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory: Some(directory),
            ready: false,
        }
    }

    /// A cache that keeps nothing.
    pub fn off() -> Self {
        Self {
            directory: None,
            ready: true,
        }
    }

    fn directory(&mut self) -> Option<&Path> {
        if !self.ready {
            self.ready = true;
            let usable = self.directory.as_deref().is_some_and(|dir| {
                private_dir(dir)
                    .inspect(|()| prune(dir, "json", MAX_AGE, MAX_BYTES))
                    .is_ok()
            });
            if !usable {
                self.directory = None;
            }
        }
        self.directory.as_deref()
    }

    pub fn get(&mut self, key: &str) -> Option<Vec<SubtitleLine>> {
        let path = self.directory()?.join(format!("{key}.json"));
        let data = fs::read(&path).ok()?;
        let entries: Vec<Entry<'_>> = serde_json::from_slice(&data).ok()?;
        // read: not stale
        let _ = fs::File::options()
            .append(true)
            .open(&path)
            .and_then(|file| file.set_modified(SystemTime::now()));
        Some(entries.into_iter().map(Entry::into_line).collect())
    }

    pub fn put(&mut self, key: &str, lines: &[SubtitleLine]) {
        let Some(directory) = self.directory() else {
            return;
        };
        let entries: Vec<Entry<'_>> = lines.iter().map(Entry::of).collect();
        let path = directory.join(format!("{key}.json"));
        let temporary = directory.join(format!("{key}.{}.tmp", std::process::id()));
        let written = serde_json::to_vec(&entries)
            .map_err(io::Error::other)
            .and_then(|data| fs::write(&temporary, data))
            .and_then(|()| fs::rename(&temporary, &path));
        if written.is_err() {
            // a cache that can't be written is only slower
            let _ = fs::remove_file(&temporary);
        }
    }
}

/// Drops `directory`'s `.extension` entries unread for `max_age`, then
/// the least recently read while all of them pass `max_bytes`.
pub(crate) fn prune(directory: &Path, extension: &str, max_age: Duration, max_bytes: u64) {
    let Ok(listing) = fs::read_dir(directory) else {
        return;
    };
    let mut entries: Vec<(SystemTime, u64, PathBuf)> = listing
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|e| e == extension))
        .filter_map(|entry| {
            let info = entry.metadata().ok()?;
            Some((info.modified().ok()?, info.len(), entry.path()))
        })
        .collect();
    let mut total: u64 = entries.iter().map(|(_, size, _)| size).sum();
    let cutoff = SystemTime::now()
        .checked_sub(max_age)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    entries.sort_unstable_by_key(|(modified, _, _)| *modified);
    for (modified, size, path) in entries {
        if modified >= cutoff && total <= max_bytes {
            break;
        }
        if fs::remove_file(path).is_ok() {
            total -= size;
        }
    }
}

/// Makes `dir` (and its parent) unless they exist; an error unless `dir`
/// is a real directory closed to others. The parent (the shared
/// `~/.cache/<app>`) may be open, as Python's `shared_parent` has it.
pub(crate) fn private_dir(dir: &Path) -> io::Result<()> {
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    make_private(dir)?;
    let info = fs::symlink_metadata(dir)?;
    if !info.is_dir() || open_to_others(&info) {
        return Err(io::Error::other(format!("{} isn't private", dir.display())));
    }
    Ok(())
}

#[cfg(unix)]
fn make_private(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => Ok(()),
    }
}

#[cfg(not(unix))]
fn make_private(dir: &Path) -> io::Result<()> {
    match fs::create_dir(dir) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => Ok(()),
    }
}

#[cfg(unix)]
fn open_to_others(info: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    info.permissions().mode() & 0o077 != 0
}

#[cfg(not(unix))]
fn open_to_others(_: &fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    fn parts<'a>(info: &'a OrderedMap<String>, style: Option<&'a AssStyle>) -> KeyParts<'a> {
        KeyParts {
            code: "1",
            reach: "abc",
            postprocess: "twice",
            language: "pl",
            script_info: info,
            style,
        }
    }

    fn event() -> SubtitleLine {
        let mut line = SubtitleLine {
            text: "{\\b1}Hi".into(),
            start_time_ms: 10,
            end_time_ms: 20,
            layer: 3,
            style: Arc::from("Sign"),
            actor: "Mako".into(),
            margin_l: 1,
            margin_r: 2,
            margin_v: 4,
            ..SubtitleLine::default()
        };
        line.extras_mut().effect = "fx".into();
        line
    }

    #[test]
    fn the_events_keep_every_field() {
        let dir = TempDir::new();
        let mut cache = ScriptCache::new(dir.path().join(DIR));
        cache.put("k", &[event()]);
        let back = ScriptCache::new(dir.path().join(DIR)).get("k").unwrap();
        assert_eq!(back, vec![event()]);
    }

    #[test]
    fn what_goes_into_a_script_is_in_the_key() {
        let info = OrderedMap::default();
        let line = event();
        let base = key(parts(&info, None), &line);
        let mut other = line.clone();
        other.text.push('!');
        assert_ne!(key(parts(&info, None), &other), base);
        let mut other_info = OrderedMap::default();
        other_info.insert("PlayResX", "640".to_owned());
        assert_ne!(key(parts(&other_info, None), &line), base);
        let style = AssStyle::default();
        assert_ne!(key(parts(&info, Some(&style)), &line), base);
        let mut language = parts(&info, None);
        language.language = "en";
        assert_ne!(key(language, &line), base);
        let mut code = parts(&info, None);
        code.code = "2";
        assert_ne!(key(code, &line), base);
        assert_eq!(key(parts(&info, None), &line.duplicate()), base);
    }

    #[cfg(unix)]
    #[test]
    fn a_cache_directory_others_can_write_to_is_not_used() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new();
        let open = dir.path().join(DIR);
        fs::create_dir_all(&open).unwrap();
        fs::set_permissions(&open, fs::Permissions::from_mode(0o777)).unwrap();
        let mut cache = ScriptCache::new(open.clone());
        cache.put("k", &[event()]);
        assert!(cache.get("k").is_none());
        assert!(!open.join("k.json").exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_cache_goes_in_a_cache_directory_other_things_share() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new();
        let shared = dir.path().join("cache");
        fs::create_dir_all(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();
        let mut cache = ScriptCache::new(shared.join(DIR));
        cache.put("k", &[event()]);
        assert!(cache.get("k").is_some());
        let mode = fs::metadata(shared.join(DIR)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn stale_entries_and_the_least_recently_read_past_the_cap_go() {
        let dir = TempDir::new();
        let root = dir.path().join(DIR);
        let mut cache = ScriptCache::new(root.clone());
        cache.put("old", &[event()]);
        cache.put("new", &[event()]);
        let stale = SystemTime::now() - MAX_AGE - Duration::from_secs(60);
        fs::File::options()
            .append(true)
            .open(root.join("old.json"))
            .unwrap()
            .set_modified(stale)
            .unwrap();
        let mut reopened = ScriptCache::new(root);
        assert!(reopened.get("old").is_none());
        assert!(reopened.get("new").is_some());
    }
}
