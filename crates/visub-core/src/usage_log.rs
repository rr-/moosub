//! Port of `bubblesub2/usage_log.py`: a log of every key binding used, to
//! find the ones nobody presses, and of the misses and mistakes around
//! them.
//!
//! Each binding the dispatcher runs is appended to `usage.jsonl` in the
//! config dir as one JSON object per line; so are key sequences that
//! matched nothing (`"miss": true`) and the messages flashed at the user
//! (`"flash"`). [`report`] sums the log up: the most used bindings, the
//! misses, the flashes, what got undone straight after, and the bindings
//! that were never used.
//!
//! Differences from Python: the JSON is written compact (`{"t":1.5,...}`,
//! not `{"t": 1.5, ...}`) with the same keys in the same order; a log line
//! that is valid JSON but not an object is skipped like a bad one (Python
//! would crash on it); the `python -m bubblesub2.usage_log` entry point is
//! not ported.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::hash::Hash;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;

use crate::keymap::{Binding, Keymap};

/// An undo this soon (seconds) after an edit counts as taking that edit back.
pub const UNDONE_SOON_S: f64 = 5.0;

/// Commands that aren't edits, so an undo after them takes back something
/// older.
const NOT_EDITS: [&str; 22] = [
    "redo",
    "flow",
    "relative",
    "move",
    "goto",
    "seek",
    "play",
    "sel_play",
    "toggle_pause",
    "enter_mode",
    "scroll",
    "zoom",
    "half_page",
    "page_",
    "char",
    "word",
    "search",
    "repeat_find",
    "find",
    "till",
    "exit_to_grid",
    "enter_",
];

/// What one line of the log says, in the order the fields are written.
#[derive(Debug, Serialize)]
struct Written<'a> {
    t: f64,
    mode: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    keys: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    defined_in: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    miss: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    flash: Option<&'a str>,
}

fn system_time() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

/// The log's writer. It opens the file on its first entry and appends; an
/// IO error drops the entry (metrics must never break editing).
#[derive(Debug)]
pub struct UsageLog {
    path: PathBuf,
    file: Option<File>,
    clock: fn() -> f64,
}

impl UsageLog {
    pub fn new(path: &Path) -> Self {
        Self::with_clock(path, system_time)
    }

    /// A log that reads the time (seconds since the epoch) from `clock`.
    pub fn with_clock(path: &Path, clock: fn() -> f64) -> Self {
        Self {
            path: path.to_owned(),
            file: None,
            clock,
        }
    }

    /// A binding ran. `mode` is the mode the key was pressed in;
    /// `binding.mode` (stored as `defined_in`) the keymap section the
    /// binding came from.
    pub fn record<K: AsRef<str>>(
        &mut self,
        mode: &str,
        binding: Option<&Binding>,
        keys: &[K],
        command: &str,
        count: Option<u32>,
    ) {
        let keys: String = keys.iter().map(AsRef::as_ref).collect();
        self.write(&Written {
            t: self.now(),
            mode,
            keys: Some(&keys),
            command: Some(command),
            defined_in: binding.map(|binding| binding.mode().name()),
            count,
            miss: None,
            flash: None,
        });
    }

    /// Keys that matched no binding.
    pub fn record_miss<K: AsRef<str>>(&mut self, mode: &str, keys: &[K]) {
        let keys: String = keys.iter().map(AsRef::as_ref).collect();
        self.write(&Written {
            t: self.now(),
            mode,
            keys: Some(&keys),
            command: None,
            defined_in: None,
            count: None,
            miss: Some(true),
            flash: None,
        });
    }

    /// A message flashed at the user, mostly a command saying it couldn't.
    pub fn record_flash(&mut self, mode: &str, message: &str) {
        self.write(&Written {
            t: self.now(),
            mode,
            keys: None,
            command: None,
            defined_in: None,
            count: None,
            miss: None,
            flash: Some(message),
        });
    }

    fn now(&self) -> f64 {
        ((self.clock)() * 1000.0).round() / 1000.0
    }

    fn write(&mut self, entry: &Written<'_>) {
        if self.try_write(entry).is_err() {
            self.file = None;
        }
    }

    fn try_write(&mut self, entry: &Written<'_>) -> io::Result<()> {
        let file = match &mut self.file {
            Some(file) => file,
            empty => {
                if let Some(parent) = self.path.parent() {
                    fs::create_dir_all(parent)?;
                }
                empty.insert(
                    OpenOptions::new()
                        .append(true)
                        .create(true)
                        .open(&self.path)?,
                )
            }
        };
        let mut line = serde_json::to_vec(entry).map_err(io::Error::other)?;
        line.push(b'\n');
        // one write per line: what Python's line buffering amounts to
        file.write_all(&line)
    }

    pub fn close(&mut self) {
        self.file = None;
    }
}

/// `binding`'s command line: its steps joined by ` ; `.
pub fn binding_command(binding: &Binding) -> String {
    fn words(target: &str, args: &[String]) -> String {
        let mut line = target.to_owned();
        for arg in args {
            line.push(' ');
            line.push_str(arg);
        }
        line
    }
    match binding {
        Binding::Command { target, args, .. } => words(target, args),
        Binding::Sequence { steps, .. } => steps
            .iter()
            .map(|step| words(&step.target, &step.args))
            .collect::<Vec<_>>()
            .join(" ; "),
    }
}

/// One line of the log, as Python's `str()` of each field would show it.
#[derive(Debug, Clone, PartialEq)]
pub struct LogEntry {
    pub t: f64,
    pub mode: String,
    pub keys: String,
    pub command: Option<String>,
    pub defined_in: Option<String>,
    pub miss: bool,
    pub flash: Option<String>,
}

fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

impl LogEntry {
    fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let field = |name: &str| object.get(name).map_or_else(|| "None".to_owned(), text);
        Some(Self {
            t: object.get("t").and_then(Value::as_f64).unwrap_or(0.0),
            mode: field("mode"),
            keys: field("keys"),
            command: object.get("command").map(text),
            defined_in: object
                .get("defined_in")
                .map(text)
                .filter(|defined_in| !defined_in.is_empty()),
            miss: object.get("miss").is_some_and(|miss| match miss {
                Value::Bool(flag) => *flag,
                Value::Null => false,
                Value::Number(number) => number.as_f64() != Some(0.0),
                Value::String(text) => !text.is_empty(),
                Value::Array(items) => !items.is_empty(),
                Value::Object(items) => !items.is_empty(),
            }),
            flash: object.get("flash").map(text),
        })
    }
}

/// The entries of the log at `path`, skipping lines that aren't JSON
/// objects.
pub fn read_log(path: &Path) -> io::Result<Vec<LogEntry>> {
    let mut entries = Vec::new();
    for line in BufReader::new(File::open(path)?).split(b'\n') {
        let line = line?;
        if let Some(entry) = serde_json::from_slice::<Value>(&line)
            .ok()
            .as_ref()
            .and_then(LogEntry::from_value)
        {
            entries.push(entry);
        }
    }
    Ok(entries)
}

/// Counts in first-seen order, like Python's `Counter`.
#[derive(Debug)]
pub struct Counter<K> {
    index: HashMap<K, usize>,
    counts: Vec<(K, usize)>,
}

impl<K: Hash + Eq + Clone> Counter<K> {
    fn new() -> Self {
        Self {
            index: HashMap::new(),
            counts: Vec::new(),
        }
    }

    fn add(&mut self, key: K) {
        if let Some(at) = self.index.get(&key) {
            self.counts[*at].1 += 1;
        } else {
            self.index.insert(key.clone(), self.counts.len());
            self.counts.push((key, 1));
        }
    }

    pub fn total(&self) -> usize {
        self.counts.iter().map(|(_, n)| n).sum()
    }

    pub fn contains(&self, key: &K) -> bool {
        self.index.contains_key(key)
    }

    /// The `n` highest counts; equal counts keep their first-seen order.
    pub fn most_common(&self, n: usize) -> Vec<&(K, usize)> {
        let mut all: Vec<&(K, usize)> = self.counts.iter().collect();
        all.sort_by_key(|entry| std::cmp::Reverse(entry.1));
        all.truncate(n);
        all
    }
}

/// Sums the log at `path` up (a missing log is an empty one), listing the
/// bindings of `keymap` that were never used.
pub fn report(path: &Path, keymap: &Keymap) -> io::Result<String> {
    let entries = if path.exists() {
        read_log(path)?
    } else {
        Vec::new()
    };
    let presses: Vec<&LogEntry> = entries
        .iter()
        .filter(|entry| entry.command.is_some())
        .collect();
    let mut used = Counter::new();
    for entry in &presses {
        let mode = entry
            .defined_in
            .clone()
            .unwrap_or_else(|| entry.mode.clone());
        used.add((mode, entry.keys.clone()));
    }
    let mut misses = Counter::new();
    for entry in entries.iter().filter(|entry| entry.miss) {
        misses.add((entry.mode.clone(), entry.keys.clone()));
    }
    let mut flashes = Counter::new();
    for entry in &entries {
        if let Some(flash) = &entry.flash {
            flashes.add((entry.mode.clone(), flash.clone()));
        }
    }

    let mut out = vec![
        format!("{} key presses logged in {}", presses.len(), path.display()),
        String::new(),
        "most used:".to_owned(),
    ];
    for ((mode, keys), n) in used.most_common(40) {
        out.push(format!("  {n:6}  {mode:<12} {keys}"));
    }
    out.push(String::new());
    out.push(format!(
        "misses (keys that did nothing): {}",
        misses.total()
    ));
    for ((mode, keys), n) in misses.most_common(20) {
        out.push(format!("  {n:6}  {mode:<12} {keys}"));
    }
    out.push(String::new());
    out.push(format!("flashed messages: {}", flashes.total()));
    for ((mode, message), n) in flashes.most_common(20) {
        out.push(format!("  {n:6}  {mode:<12} {message}"));
    }
    let undone = undone_soon(&presses);
    out.push(String::new());
    out.push(format!(
        "undone within {UNDONE_SOON_S}s: {}",
        undone.total()
    ));
    for ((mode, keys, command), n) in undone.most_common(20) {
        out.push(format!("  {n:6}  {mode:<12} {keys:<8} {command}"));
    }

    let mut bindings: Vec<&Binding> = keymap.iter().collect();
    bindings.sort_by(|a, b| (a.mode().name(), a.keys()).cmp(&(b.mode().name(), b.keys())));
    let mut unused: Vec<(&str, Vec<String>)> = Vec::new();
    for binding in bindings {
        let keys: String = binding.keys().concat();
        let mode = binding.mode().name();
        if used.contains(&(mode.to_owned(), keys.clone())) {
            continue;
        }
        let line = format!("{keys:<10} {}", binding_command(binding));
        match unused.iter_mut().find(|(seen, _)| *seen == mode) {
            Some((_, lines)) => lines.push(line),
            None => unused.push((mode, vec![line])),
        }
    }
    out.push(String::new());
    out.push("never used:".to_owned());
    for (mode, lines) in unused {
        out.push(format!("  [{mode}] {}", lines.len()));
        out.extend(lines.into_iter().map(|line| format!("    {line}")));
    }
    Ok(out.join("\n"))
}

/// The edits taken back by an undo right after: each undo takes the latest
/// edit not yet taken, while that's recent.
pub fn undone_soon(presses: &[&LogEntry]) -> Counter<(String, String, String)> {
    let mut undone = Counter::new();
    let mut edits: Vec<&LogEntry> = Vec::new();
    for entry in presses {
        let command = entry.command.as_deref().unwrap_or("None");
        let name = command.split(' ').next().unwrap_or_default();
        if name == "undo" {
            if edits
                .last()
                .is_some_and(|last| entry.t - last.t > UNDONE_SOON_S)
            {
                edits.clear();
            }
            if let Some(edit) = edits.pop() {
                undone.add((
                    edit.mode.clone(),
                    edit.keys.clone(),
                    edit.command.clone().unwrap_or_default(),
                ));
            }
        } else if !NOT_EDITS.iter().any(|prefix| name.starts_with(prefix)) {
            edits.push(entry);
        }
    }
    undone
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::{CommandKind, Mode, Step};
    use crate::test_support::TempDir;

    fn log_in(dir: &TempDir) -> (PathBuf, UsageLog) {
        let path = dir.path().join("usage.jsonl");
        (path.clone(), UsageLog::new(&path))
    }

    fn lines(path: &Path) -> Vec<Value> {
        fs::read_to_string(path)
            .expect("reads")
            .lines()
            .map(|line| serde_json::from_str(line).expect("json"))
            .collect()
    }

    fn press(t: f64, keys: &str, command: &str) -> LogEntry {
        LogEntry {
            t,
            mode: "timing".to_owned(),
            keys: keys.to_owned(),
            command: Some(command.to_owned()),
            defined_in: None,
            miss: false,
            flash: None,
        }
    }

    #[test]
    fn a_press_is_one_line_with_its_binding_and_count() {
        let dir = TempDir::new();
        let (path, mut log) = log_in(&dir);
        let binding = Binding::command(Mode::TextNormal, CommandKind::Motion, &["j"], "flow");

        log.record(
            "text_visual",
            Some(&binding),
            &["2", "j"],
            "flow 1",
            Some(2),
        );
        log.record("normal", None, &["u"], "undo", None);
        log.close();

        let written = lines(&path);
        assert_eq!(written[0]["mode"], "text_visual");
        assert_eq!(written[0]["keys"], "2j");
        assert_eq!(written[0]["command"], "flow 1");
        assert_eq!(written[0]["defined_in"], "text_normal");
        assert_eq!(written[0]["count"], 2);
        assert!(written[1].get("defined_in").is_none() && written[1].get("count").is_none());
        let text = fs::read_to_string(&path).expect("reads");
        assert!(text.starts_with("{\"t\":"), "{text}");
    }

    #[test]
    fn keys_that_match_nothing_are_logged_as_misses() {
        let dir = TempDir::new();
        let (path, mut log) = log_in(&dir);
        log.record_miss("timing", &["b", "Z"]);
        log.close();
        let written = lines(&path);
        assert_eq!(written[0]["miss"], true);
        assert_eq!(
            (written[0]["mode"].as_str(), written[0]["keys"].as_str()),
            (Some("timing"), Some("bZ"))
        );
    }

    #[test]
    fn flashed_messages_are_logged() {
        let dir = TempDir::new();
        let (path, mut log) = log_in(&dir);
        log.record_flash("timing", "No previous subtitle \u{1f600}");
        log.close();
        let written = lines(&path);
        assert_eq!(written[0]["flash"], "No previous subtitle \u{1f600}");
        assert!(written[0].get("keys").is_none());
    }

    #[test]
    fn the_log_is_appended_to_and_its_directory_made() {
        let dir = TempDir::new();
        let path = dir.path().join("deeper").join("usage.jsonl");
        UsageLog::with_clock(&path, || 1.23456).record_flash("normal", "a");
        UsageLog::with_clock(&path, || 2.0).record_flash("normal", "b");
        let written = lines(&path);
        assert_eq!(written.len(), 2);
        assert_eq!(written[0]["t"], 1.235);
    }

    #[test]
    fn a_log_that_cannot_be_opened_is_silently_dropped() {
        let dir = TempDir::new();
        // the "directory" of the log is a file
        let blocker = dir.path().join("blocker");
        fs::write(&blocker, "").expect("writes");
        let mut log = UsageLog::new(&blocker.join("usage.jsonl"));
        log.record_flash("normal", "lost");
        log.record_flash("normal", "lost again");
    }

    #[test]
    fn undone_soon_pairs_each_undo_with_the_latest_recent_edit() {
        let entries = [
            press(0.0, "bl", "sub_edit sub_shift_time 500 --ms --start"),
            press(1.0, "eh", "sub_edit sub_shift_time -500 --ms --end"),
            press(2.0, "j", "relative 1"), // moving isn't what an undo takes back
            press(3.0, "u", "undo"),
            press(4.0, "u", "undo"),
            press(10.0, "B", "sub_edit sub_set_time --start"),
            press(20.0, "u", "undo"), // too late to count as a quick take-back
        ];
        let presses: Vec<&LogEntry> = entries.iter().collect();

        let undone = undone_soon(&presses);

        let mut keys: Vec<&str> = undone
            .counts
            .iter()
            .map(|((_, keys, _), _)| keys.as_str())
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["bl", "eh"]);
    }

    #[test]
    fn the_report_lists_misses_and_flashes() {
        let dir = TempDir::new();
        let (path, mut log) = log_in(&dir);
        log.record_miss("timing", &["b", "Z"]);
        log.record_miss("timing", &["b", "Z"]);
        log.record_flash("timing", "No previous subtitle");
        log.close();

        let text = report(&path, &Keymap::new()).expect("reports");

        assert!(text.contains("misses (keys that did nothing): 2"), "{text}");
        assert!(text.contains("timing       bZ"), "{text}");
        assert!(text.contains("No previous subtitle"));
        assert!(text.contains("0 key presses logged"));
        assert!(text.contains("undone within 5s: 0"));
    }

    #[test]
    fn the_report_lists_the_bindings_never_used() {
        let dir = TempDir::new();
        let (path, mut log) = log_in(&dir);
        let used = Binding::command(Mode::Normal, CommandKind::Command, &["u"], "undo");
        log.record("normal", Some(&used), &["u"], "undo", None);
        log.record("normal", Some(&used), &["u"], "undo", None);
        log.close();
        let mut keymap = Keymap::new();
        keymap.add(used);
        keymap.add(Binding::Command {
            mode: Mode::Normal,
            keys: vec!["g".to_owned(), "g".to_owned()],
            kind: CommandKind::Command,
            target: "goto".to_owned(),
            args: vec!["first".to_owned()],
        });

        let text = report(&path, &keymap).expect("reports");

        assert!(text.contains("2 key presses logged"), "{text}");
        assert!(text.contains("       2  normal       u\n"), "{text}");
        assert!(
            text.ends_with("never used:\n  [normal] 1\n    gg         goto first"),
            "{text}"
        );
    }

    #[test]
    fn a_missing_log_reports_nothing_logged() {
        let dir = TempDir::new();
        let text = report(&dir.path().join("none.jsonl"), &Keymap::new()).expect("reports");
        assert!(text.starts_with("0 key presses logged in "));
    }

    #[test]
    fn read_log_skips_lines_that_are_not_objects() {
        let dir = TempDir::new();
        let path = dir.path().join("usage.jsonl");
        fs::write(
            &path,
            "{\"t\": 1.5, \"mode\": \"normal\", \"keys\": \"u\", \"command\": \"undo\"}\n\
             not json\n[1]\n\n{\"mode\": \"x\", \"flash\": \"hi\"}\n",
        )
        .expect("writes");
        let entries = read_log(&path).expect("reads");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].command.as_deref(), Some("undo"));
        assert_eq!(entries[1].flash.as_deref(), Some("hi"));
        assert_eq!(entries[1].keys, "None");
    }

    #[test]
    fn a_sequence_binding_shows_its_steps() {
        let step = |target: &str, args: &[&str]| Step {
            target: target.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        };
        let binding = Binding::Sequence {
            mode: Mode::Normal,
            keys: vec!["x".to_owned()],
            steps: vec![step("undo", &[]), step("move", &["relative", "1"])],
        };
        assert_eq!(binding_command(&binding), "undo ; move relative 1");
    }

    #[test]
    fn the_real_log_reads_and_reports() {
        let Some(paths) = crate::config::Paths::discover() else {
            return;
        };
        let path = paths.usage_log_path();
        if !path.exists() {
            return;
        }
        let text = report(&path, &Keymap::new()).expect("reports");
        assert!(text.contains("key presses logged"));
        assert!(!text.starts_with("0 key presses"), "{}", &text[..60]);
    }
}
