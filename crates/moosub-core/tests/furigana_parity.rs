//! Readings against Python's: the sample sentences in
//! `tests/data/furigana_samples.json` were read by the reference
//! `furigana()` (fugashi and unidic-lite), and vibrato with the same
//! dictionary must give the same rubies. Needs the downloaded dictionary:
//! the cache's copy (under `XDG_CACHE_HOME`) is used, and without it the
//! tests skip, so an offline `cargo test` passes.
//!
//! `MOOSUB_FURIGANA_CORPUS` names a bigger corpus of the same shape (every
//! Japanese note of a real project, made by the same Python): then the
//! share of texts that match is printed, and at least 99% must.
#![cfg(feature = "furigana")]

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Instant;

use moosub_core::config::Paths;
use moosub_core::furigana::{Furigana, Ruby};
use moosub_core::furigana_dict::{self, SharedMorphology, Status, dictionary_path};
use serde_json::Value;

/// Loads the dictionary once for the test binary; false when there is none.
fn dictionary() -> bool {
    static LOADED: OnceLock<bool> = OnceLock::new();
    *LOADED.get_or_init(load)
}

fn load() -> bool {
    let Some(paths) = Paths::discover() else {
        return false;
    };
    let path = dictionary_path(paths.cache_dir());
    if !path.is_file() {
        eprintln!("skipped: no dictionary at {}", path.display());
        return false;
    }
    furigana_dict::configure(paths.cache_dir());
    assert!(
        furigana_dict::load_present() || furigana_dict::status() == Status::Ready,
        "{:?}",
        furigana_dict::status()
    );
    true
}

/// Rubies as `(start, end, reading)`.
type Rubies = Vec<(usize, usize, String)>;

/// `(text, rubies)` of a corpus, with Python's character offsets.
fn corpus(path: &std::path::Path) -> Vec<(String, Rubies)> {
    let json: Value =
        serde_json::from_slice(&std::fs::read(path).expect("readable")).expect("json");
    json.as_array()
        .expect("an array")
        .iter()
        .map(|entry| {
            let rubies = entry["rubies"]
                .as_array()
                .expect("rubies")
                .iter()
                .map(|ruby| {
                    (
                        usize::try_from(ruby[0].as_u64().expect("start")).expect("fits"),
                        usize::try_from(ruby[1].as_u64().expect("end")).expect("fits"),
                        ruby[2].as_str().expect("reading").to_owned(),
                    )
                })
                .collect();
            (entry["text"].as_str().expect("text").to_owned(), rubies)
        })
        .collect()
}

/// Rust's byte offsets as Python's character offsets.
fn in_characters(text: &str, rubies: &[Ruby]) -> Rubies {
    let characters = |bytes: usize| text[..bytes].chars().count();
    rubies
        .iter()
        .map(|ruby| {
            (
                characters(ruby.start),
                characters(ruby.end),
                ruby.reading.clone(),
            )
        })
        .collect()
}

fn mismatches(path: &std::path::Path) -> (usize, Vec<String>) {
    let mut furigana = Furigana::new(SharedMorphology);
    let texts = corpus(path);
    let mut wrong = Vec::new();
    for (text, expected) in &texts {
        let got = in_characters(text, &furigana.readings(text));
        if &got != expected {
            wrong.push(format!("{text}: {got:?} != {expected:?}"));
        }
    }
    (texts.len(), wrong)
}

#[test]
fn the_sample_sentences_read_as_python_reads_them() {
    if !dictionary() {
        return;
    }
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/furigana_samples.json");
    let (total, wrong) = mismatches(&path);
    assert!(total > 0 && wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_whole_projects_notes_read_as_python_reads_them() {
    let Some(path) = std::env::var_os("MOOSUB_FURIGANA_CORPUS").map(PathBuf::from) else {
        return;
    };
    if !dictionary() {
        return;
    }
    let started = Instant::now();
    let (total, wrong) = mismatches(&path);
    let share = 100.0 * f64::from(u32::try_from(total - wrong.len()).expect("fits"))
        / f64::from(u32::try_from(total).expect("fits"));
    eprintln!(
        "{} of {total} match ({share:.3}%), {:?}",
        total - wrong.len(),
        started.elapsed()
    );
    for line in wrong.iter().take(25) {
        eprintln!("  {line}");
    }
    assert!(share >= 99.0, "{share}% match");
}
