//! Persisting the command and search history and the recent files, plus
//! `EntryHistory` (the part that owns the entries).
//!
//! `history.json` is `{"command_history": [...], "search_history": [...],
//! "recent_files": [...]}`, the last [`MAX_HISTORY_ENTRIES`] of each. The
//! recent files share the file because they are the same kind of state:
//! what earlier runs did, saved as it happens, safe to lose. A stale or hand-edited file
//! must not stop the app from starting: like settings, it loads as far as
//! it can and says what it skipped.
//!
//! Differences from Python: the file is written atomically; the JSON is
//! UTF-8 as is (Python escapes non-ASCII as `\uXXXX`, both load either);
//! a file that parses but isn't an object loads as empty history with a
//! warning (Python would crash on it).

use std::fs;
use std::io;
use std::path::Path;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::settings::Loaded;
use moosub_base::config::write_atomic;

/// How many entries of each history are kept and saved.
pub const MAX_HISTORY_ENTRIES: usize = 200;

/// A list of what the user typed, oldest first, without immediate repeats.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryHistory {
    pub entries: Vec<String>,
}

impl EntryHistory {
    /// Appends `entry` unless it repeats the last one; true if it changed
    /// the history (the caller's cue to queue its change event).
    pub fn append(&mut self, entry: &str) -> bool {
        if self.entries.last().is_some_and(|last| last == entry) {
            return false;
        }
        self.entries.push(entry.to_owned());
        let excess = self.entries.len().saturating_sub(MAX_HISTORY_ENTRIES);
        self.entries.drain(..excess);
        true
    }

    fn from_json(payload: &Map<String, Value>, key: &str) -> Self {
        let mut entries: Vec<String> =
            payload
                .get(key)
                .and_then(Value::as_array)
                .map_or_default(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_owned))
                        .collect()
                });
        let excess = entries.len().saturating_sub(MAX_HISTORY_ENTRIES);
        entries.drain(..excess);
        Self { entries }
    }

    fn tail(&self) -> &[String] {
        let start = self.entries.len().saturating_sub(MAX_HISTORY_ENTRIES);
        &self.entries[start..]
    }
}

/// The histories the editor persists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    pub command: EntryHistory,
    pub search: EntryHistory,
    /// The files opened, oldest first, for the start screen and `:oldfiles`.
    pub recent_files: EntryHistory,
}

/// Writes `history` to `path`, creating its directory.
pub fn save_history(history: &History, path: &Path) -> io::Result<()> {
    #[derive(Serialize)]
    struct Payload<'a> {
        command_history: &'a [String],
        search_history: &'a [String],
        recent_files: &'a [String],
    }
    let payload = Payload {
        command_history: history.command.tail(),
        search_history: history.search.tail(),
        recent_files: history.recent_files.tail(),
    };
    let bytes = serde_json::to_vec(&payload).map_err(io::Error::other)?;
    write_atomic(path, &bytes)
}

/// Reads `path`; a missing file is empty history, a bad one is empty
/// history and a warning.
pub fn load_history(path: &Path) -> Loaded<History> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Loaded::default(),
        Err(error) => return skipped(path, &error),
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(payload)) => Loaded {
            value: History {
                command: EntryHistory::from_json(&payload, "command_history"),
                search: EntryHistory::from_json(&payload, "search_history"),
                recent_files: EntryHistory::from_json(&payload, "recent_files"),
            },
            warnings: Vec::new(),
        },
        Ok(_) => skipped(path, &"not a JSON object"),
        Err(error) => skipped(path, &error),
    }
}

fn skipped(path: &Path, why: &dyn std::fmt::Display) -> Loaded<History> {
    Loaded {
        value: History::default(),
        warnings: vec![format!("{}: {why}, skipping history load", path.display())],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moosub_base::temp_dir::TempDir;

    fn history(commands: &[&str], searches: &[&str]) -> History {
        let owned = |items: &[&str]| EntryHistory {
            entries: items.iter().map(|item| (*item).to_owned()).collect(),
        };
        History {
            command: owned(commands),
            search: owned(searches),
            recent_files: EntryHistory::default(),
        }
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = TempDir::new();
        let path = dir.path().join("state").join("history.json");
        let mut saved = history(&["w", "set scrolloff 2"], &["日本語", "dog"]);
        saved.recent_files.append("/subs/ep 01.moo");
        save_history(&saved, &path).expect("saves");
        let loaded = load_history(&path);
        assert_eq!(loaded.value, saved);
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn a_missing_file_is_empty_history() {
        let dir = TempDir::new();
        let loaded = load_history(&dir.path().join("history.json"));
        assert_eq!(loaded.value, History::default());
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn only_the_last_entries_are_kept() {
        let many: Vec<String> = (0..MAX_HISTORY_ENTRIES + 5)
            .map(|n| n.to_string())
            .collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let dir = TempDir::new();
        let path = dir.path().join("history.json");
        save_history(&history(&refs, &[]), &path).expect("saves");
        let loaded = load_history(&path).value;
        assert_eq!(loaded.command.entries.len(), MAX_HISTORY_ENTRIES);
        assert_eq!(loaded.command.entries[0], "5");
    }

    #[test]
    fn what_is_not_a_string_is_dropped() {
        let dir = TempDir::new();
        let path = dir.path().join("history.json");
        fs::write(
            &path,
            r#"{"command_history": ["a", 3, null, "b", ["c"]], "other": 1}"#,
        )
        .expect("writes");
        let loaded = load_history(&path);
        assert_eq!(loaded.value, history(&["a", "b"], &[]));
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn a_bad_file_gives_empty_history_and_a_warning() {
        let dir = TempDir::new();
        let path = dir.path().join("history.json");
        for text in ["{not json", "[1, 2]", ""] {
            fs::write(&path, text).expect("writes");
            let loaded = load_history(&path);
            assert_eq!(loaded.value, History::default(), "{text:?}");
            assert_eq!(loaded.warnings.len(), 1, "{text:?}");
            assert!(loaded.warnings[0].ends_with("skipping history load"));
        }
    }

    #[test]
    fn append_skips_a_repeat_of_the_last_entry() {
        let mut entries = EntryHistory::default();
        assert!(entries.append("w"));
        assert!(!entries.append("w"));
        assert!(entries.append("q"));
        assert!(entries.append("w"));
        assert_eq!(entries.entries, ["w", "q", "w"]);
    }

    #[test]
    fn append_keeps_the_last_entries() {
        let mut entries = EntryHistory::default();
        for n in 0..MAX_HISTORY_ENTRIES + 3 {
            entries.append(&n.to_string());
        }
        assert_eq!(entries.entries.len(), MAX_HISTORY_ENTRIES);
        assert_eq!(entries.entries[0], "3");
    }

    #[test]
    fn the_real_history_file_loads_as_is() {
        let Some(paths) = moosub_base::config::Paths::discover() else {
            return;
        };
        let path = paths.history_path();
        if !path.exists() {
            return;
        }
        let loaded = load_history(&path);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    }
}
