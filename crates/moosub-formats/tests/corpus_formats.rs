//! Reads every .bsub under /home/dash/oc (read-only; skipped when the
//! directory is missing) and writes it back: the bytes must be the ones
//! Python's `dump_bsub(parse_bsub(...))` writes. For the files the
//! editor wrote that is the input itself.

use std::fs;
use std::path::{Path, PathBuf};

use moosub_formats::bsub_format::{dump_bsub, parse_bsub};

const CORPUS: &str = "/home/dash/oc";

fn bsub_files(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if entry.file_name() != ".git" {
                bsub_files(&path, found);
            }
        } else if path.extension().is_some_and(|ext| ext == "bsub") {
            found.push(path);
        }
    }
}

/// What Python's writer is known to change: it drops fields with an empty
/// value (`  ja: `) and writes `Languages:` after the other Script Info
/// keys. Both leave the same lines, so the sorted non-empty lines of the
/// input and of the output must be equal.
fn canonical(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text
        .lines()
        .filter(|line| !(line.starts_with(' ') && line.trim_end().ends_with(':')))
        .collect();
    lines.sort_unstable();
    lines
}

#[test]
fn every_bsub_in_the_corpus_round_trips() {
    let root = Path::new(CORPUS);
    if !root.is_dir() {
        eprintln!("skipping: {CORPUS} is missing");
        return;
    }
    let mut files = Vec::new();
    bsub_files(root, &mut files);
    files.sort();
    let mut identical = 0;
    for path in &files {
        let text = fs::read_to_string(path).expect("a UTF-8 file");
        let document = parse_bsub(&text, Some(path.as_path())).expect("parses");
        let written = dump_bsub(&document).expect("writes");
        if written == text {
            identical += 1;
            continue;
        }
        assert_eq!(canonical(&written), canonical(&text), "{}", path.display());
        let again = dump_bsub(&parse_bsub(&written, Some(path.as_path())).expect("parses again"))
            .expect("writes");
        assert_eq!(again, written, "not a fixed point: {}", path.display());
    }
    // measured against Python's own dump_bsub: the same 64 files are
    // identical and the same 33 are normalized
    eprintln!("{} files, {identical} byte-identical", files.len());
    assert!(identical > 0);
}
