//! Port of bubblesub2/includes.py: shared .bsub files, what episodes
//! have in common, kept once.
//!
//! A document's `Include:` header names other files whose scripts come
//! first, whose styles stand in for those it lacks and whose Script Info
//! keys stand in for those it doesn't set; a line with an `include:`
//! field stands for another file's lines, shifted to its start.
//!
//! Differences from Python: the parsed-file cache (`_loaded`, a module
//! global there) is an [`IncludeCache`] the caller owns and passes in, so
//! two sessions never share it and nothing is global. Functions that
//! read includes hand out `&Document` borrowed from the cache rather than
//! shared pointers, in two steps (load every path, then borrow them).
//! Python's `Path.resolve()` also works on missing paths;
//! [`resolve`] canonicalizes when it can and cleans `.`/`..` lexically
//! when it can't.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::SystemTime;

use regex::Regex;

use crate::document::languages::NEUTRAL;
use crate::document::ordered_map::OrderedMap;
use crate::document::subtitle::SubtitleLine;
use crate::document::{AssStyle, Document, LineKind};
use crate::scripting::{SECTION as SCRIPTS_SECTION, scripts_source};
use crate::subtitle_files::parse_subtitles;

pub const INCLUDE_KEY: &str = "Include";
pub const ORIGIN_KEY: &str = "Include Origin";
/// Keys an included header never gives: what is the file's own.
const OWN_KEYS: [&str; 5] = [
    INCLUDE_KEY,
    ORIGIN_KEY,
    "Video File",
    "Audio File",
    "Keyframes File",
];
const MAX_DEPTH: usize = 8;

static SNAP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(\d+:\d{2}:\d{2}(?:\.\d+)?)\s+([+-]\d+)\s*$").expect("a valid pattern")
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncludeError(pub String);

impl fmt::Display for IncludeError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.0)
    }
}

impl std::error::Error for IncludeError {}

type Stamp = (u64, SystemTime);

/// Parsed included files by path, each reparsed when its size or mtime
/// changes.
#[derive(Debug, Default)]
pub struct IncludeCache {
    loaded: HashMap<PathBuf, (Stamp, Document)>,
}

/// Where `name`, as `document` gives it, is.
pub fn resolve(document: &Document, name: &str) -> PathBuf {
    let base = document
        .source_path
        .as_deref()
        .and_then(|source| Path::new(source).parent())
        .unwrap_or(Path::new(""));
    let joined = base.join(name.trim());
    fs::canonicalize(&joined).unwrap_or_else(|_| {
        let absolute = std::path::absolute(&joined).unwrap_or(joined);
        let mut clean = PathBuf::new();
        for part in absolute.components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir => {
                    clean.pop();
                }
                other => clean.push(other),
            }
        }
        clean
    })
}

fn stamp_of_path(path: &Path) -> Option<Stamp> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// The size and mtime of `path`, if it can be read.
pub fn stamp_of(path: &Path) -> Option<(u64, SystemTime)> {
    stamp_of_path(path)
}

/// The paths `document`'s `Include` header lists, resolved.
fn listed_paths(document: &Document) -> Vec<PathBuf> {
    document
        .script_info
        .get(INCLUDE_KEY)
        .map_or("", String::as_str)
        .split(',')
        .filter(|name| !name.trim().is_empty())
        .map(|name| resolve(document, name))
        .collect()
}

impl IncludeCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// The file at `path`, parsed once until it changes.
    pub fn load(&mut self, path: &Path) -> Result<&Document, IncludeError> {
        let stamp =
            stamp_of_path(path).ok_or_else(|| IncludeError(format!("no {}", path.display())))?;
        if self
            .loaded
            .get(path)
            .is_none_or(|(known, _)| *known != stamp)
        {
            let data = fs::read(path)
                .map_err(|e| IncludeError(format!("{} doesn't read: {e}", path.display())))?;
            let document = parse_subtitles(&data, &path.to_string_lossy())
                .map_err(|e| IncludeError(format!("{} doesn't read: {e}", path.display())))?;
            self.loaded.insert(path.to_owned(), (stamp, document));
        }
        Ok(&self.loaded[path].1)
    }

    /// An already loaded file.
    pub fn get(&self, path: &Path) -> Option<&Document> {
        self.loaded.get(path).map(|(_, document)| document)
    }

    /// The paths `document`'s header includes, each after its own
    /// includes, each once; all of them are loaded.
    pub fn header_include_paths(
        &mut self,
        document: &Document,
    ) -> Result<Vec<PathBuf>, IncludeError> {
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        self.visit(listed_paths(document), 0, &mut seen, &mut found)?;
        Ok(found)
    }

    fn visit(
        &mut self,
        paths: Vec<PathBuf>,
        depth: usize,
        seen: &mut HashSet<PathBuf>,
        found: &mut Vec<PathBuf>,
    ) -> Result<(), IncludeError> {
        if depth > MAX_DEPTH {
            return Err(IncludeError("includes nest too deep (a loop?)".to_owned()));
        }
        for path in paths {
            if !seen.insert(path.clone()) {
                continue;
            }
            let nested = listed_paths(self.load(&path)?);
            self.visit(nested, depth + 1, seen, found)?;
            found.push(path);
        }
        Ok(())
    }

    /// The files `document`'s header includes, in `header_include_paths`'
    /// order.
    pub fn header_includes(&mut self, document: &Document) -> Result<Vec<&Document>, IncludeError> {
        let paths = self.header_include_paths(document)?;
        Ok(paths.iter().filter_map(|path| self.get(path)).collect())
    }

    /// `document`'s scripts as they run: its header includes' first.
    pub fn scripts_of(&mut self, document: &Document) -> Result<String, IncludeError> {
        let paths = self.header_include_paths(document)?;
        Ok(self.joined_scripts(&paths, Some(document)))
    }

    /// The scripts of the loaded files at `paths`, then `last`'s, as one
    /// source; files without any are left out.
    fn joined_scripts(&self, paths: &[PathBuf], last: Option<&Document>) -> String {
        let sources: Vec<String> = paths
            .iter()
            .filter_map(|path| self.get(path))
            .chain(last)
            .map(scripts_source)
            .filter(|source| !source.trim().is_empty())
            .collect();
        sources.join("\n\n")
    }

    /// `styles` and those of the loaded files at `paths` it lacks (by
    /// name), the first path's winning.
    fn styles_over<'p>(
        &self,
        mut styles: Vec<AssStyle>,
        paths: impl Iterator<Item = &'p PathBuf>,
    ) -> Vec<AssStyle> {
        for included in paths.filter_map(|path| self.get(path)) {
            for style in &included.styles {
                if !styles.iter().any(|s| s.name == style.name) {
                    styles.push(style.clone());
                }
            }
        }
        styles
    }

    /// `document`'s styles and those of its includes it lacks (by name).
    pub fn styles_of(&mut self, document: &Document) -> Result<Vec<AssStyle>, IncludeError> {
        let paths = self.header_include_paths(document)?;
        Ok(self.styles_over(document.styles.clone(), paths.iter().rev()))
    }

    /// The styles `document`'s lines can use: [`Self::styles_of`], or only
    /// its own while an include can't be read, so a broken include never
    /// breaks editing.
    pub fn styles_in_effect(&mut self, document: &Document) -> Vec<AssStyle> {
        self.styles_of(document)
            .unwrap_or_else(|_| document.styles.clone())
    }

    /// `document`'s Script Info with its includes' keys it doesn't set,
    /// and no `Include`.
    pub fn script_info_of(
        &mut self,
        document: &Document,
    ) -> Result<OrderedMap<String>, IncludeError> {
        let mut info = document.script_info.clone();
        for included in self.header_includes(document)?.into_iter().rev() {
            for (key, value) in included.script_info.iter() {
                if !OWN_KEYS.contains(&key) && info.get(key).is_none() {
                    info.insert(key, value.clone());
                }
            }
        }
        info.remove(INCLUDE_KEY);
        Ok(info)
    }

    /// The lines `placeholder` stands for, in `language` (a line without
    /// its own text in it: its language-neutral one; `None`: as they
    /// are). The file is loaded and stays in the cache.
    pub fn inclusion(
        &mut self,
        document: &Document,
        placeholder: &SubtitleLine,
        language: Option<&str>,
    ) -> Result<Inclusion, IncludeError> {
        let path = resolve(document, &placeholder.extras().include);
        let included = self.load(&path)?;
        let shift = placeholder.start_time_ms - origin_of(included)?;
        let snaps = parse_snap(&placeholder.extras().snap)?;
        let mut result = Inclusion {
            path,
            shift,
            lines: Vec::new(),
            sources: Vec::new(),
        };
        for (index, line) in included.subs.lines.iter().enumerate() {
            if line.kind != LineKind::Dialogue || !line.extras().include.is_empty() {
                continue;
            }
            let start =
                line.start_time_ms + shift + snaps.get(&line.start_time_ms).copied().unwrap_or(0);
            let end = line.end_time_ms + shift + snaps.get(&line.end_time_ms).copied().unwrap_or(0);
            let start = start.max(placeholder.start_time_ms);
            let end = end.min(placeholder.end_time_ms);
            if end <= start {
                continue;
            }
            // in a language, only what the line shows in it is kept
            let mut shown = match (language, &line.view) {
                (Some(language), Some(_)) => {
                    let own = line.text_in(language);
                    SubtitleLine {
                        kind: line.kind.clone(),
                        layer: line.layer,
                        style: Arc::clone(&line.style),
                        actor: line.actor.clone(),
                        margin_l: line.margin_l,
                        margin_r: line.margin_r,
                        margin_v: line.margin_v,
                        extras: line.extras.clone(),
                        text: if own.is_empty() {
                            line.text_in(NEUTRAL)
                        } else {
                            own
                        }
                        .to_owned(),
                        ..SubtitleLine::default()
                    }
                }
                _ => line.clone(),
            };
            shown.start_time_ms = start;
            shown.end_time_ms = end;
            result.lines.push(shown);
            result.sources.push(index);
        }
        Ok(result)
    }

    /// The file at `path` (loaded, with what it includes) and its header
    /// includes' paths, deepest first, the file last.
    fn paths_with(&mut self, path: &Path) -> Result<Vec<PathBuf>, IncludeError> {
        let mut found = Vec::new();
        self.visit(vec![path.to_owned()], 0, &mut HashSet::new(), &mut found)?;
        Ok(found)
    }

    /// `document`'s styles (its header includes' too) and the styles of
    /// the file at `path` (and its includes) it lacks.
    pub fn included_styles(
        &mut self,
        document: &Document,
        path: &Path,
    ) -> Result<Vec<AssStyle>, IncludeError> {
        let styles = self.styles_of(document)?;
        let file = self.paths_with(path)?;
        Ok(self.styles_over(styles, file.iter().rev()))
    }

    /// What an included line's script runs in: the included file's
    /// scripts and styles, this document's video and Script Info.
    pub fn script_document(
        &mut self,
        document: &Document,
        path: &Path,
    ) -> Result<Document, IncludeError> {
        let mut context = Document {
            source_path: document.source_path.clone(),
            script_info: self.script_info_of(document)?,
            styles: self.included_styles(document, path)?,
            ..Document::default()
        };
        let file = self.paths_with(path)?;
        let source = self.joined_scripts(&file, None);
        if !source.is_empty() {
            context.extra_sections.insert(
                SCRIPTS_SECTION,
                crate::pytext::splitlines(&source)
                    .map(str::to_owned)
                    .collect(),
            );
        }
        Ok(context)
    }
}

/// What a line stands for: the included file, by how much its lines
/// move, and its lines (copies) where they show here, each with the
/// index of the line of the file it is (`sources`, alike in order).
#[derive(Debug, Clone, PartialEq)]
pub struct Inclusion {
    pub path: PathBuf,
    pub shift: i64,
    pub lines: Vec<SubtitleLine>,
    pub sources: Vec<usize>,
}

/// A `snap` field as `{edge's time in the included file: ms more}`.
pub fn parse_snap(text: &str) -> Result<BTreeMap<i64, i64>, IncludeError> {
    let mut snaps = BTreeMap::new();
    for part in text.split(',').filter(|part| !part.trim().is_empty()) {
        let captures = SNAP_RE.captures(part).ok_or_else(|| {
            IncludeError(format!("not a snap: {:?} (H:MM:SS.mmm +ms)", part.trim()))
        })?;
        let time = parse_time(&captures[1]).ok_or_else(|| {
            IncludeError(format!("not a snap: {:?} (H:MM:SS.mmm +ms)", part.trim()))
        })?;
        let delta = captures[2].parse().map_err(|_| {
            IncludeError(format!("not a snap: {:?} (H:MM:SS.mmm +ms)", part.trim()))
        })?;
        snaps.insert(time, delta);
    }
    Ok(snaps)
}

pub fn format_snap(snaps: &BTreeMap<i64, i64>) -> String {
    let parts: Vec<String> = snaps
        .iter()
        .filter(|(_, delta)| **delta != 0)
        .map(|(time, delta)| format!("{} {delta:+}", format_time(*time)))
        .collect();
    parts.join(", ")
}

/// `H:MM:SS[.fff]` in milliseconds; `None` if it isn't one.
pub fn parse_time(text: &str) -> Option<i64> {
    let mut parts = text.trim().split(':');
    let (hours, minutes, seconds) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    let mut millis = 0;
    if !fraction.is_empty() {
        let padded: String = fraction.chars().chain("000".chars()).take(3).collect();
        millis = padded.parse::<i64>().ok()?;
    }
    let hours: i64 = hours.parse().ok()?;
    let minutes: i64 = minutes.parse().ok()?;
    let whole: i64 = whole.parse().ok()?;
    Some((hours * 3600 + minutes * 60 + whole) * 1000 + millis)
}

pub fn format_time(total_ms: i64) -> String {
    let total = total_ms.max(0);
    let (hours, rest) = (total / 3_600_000, total % 3_600_000);
    let (minutes, rest) = (rest / 60_000, rest % 60_000);
    format!("{hours}:{minutes:02}:{:02}.{:03}", rest / 1000, rest % 1000)
}

/// The time of the included file its start stands for; 0 when it doesn't
/// say.
pub fn origin_of(included: &Document) -> Result<i64, IncludeError> {
    let origin = included
        .script_info
        .get(ORIGIN_KEY)
        .map_or("", |value| value.trim());
    if origin.is_empty() {
        return Ok(0);
    }
    parse_time(origin).ok_or_else(|| IncludeError(format!("{ORIGIN_KEY}: not a time: {origin}")))
}

pub fn placeholders(document: &Document) -> impl Iterator<Item = &SubtitleLine> {
    document
        .subs
        .lines
        .iter()
        .filter(|line| !line.extras().include.is_empty())
}
