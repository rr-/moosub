//! Memory budgets for the export of a document (round "problems2").
//!
//! Exporting a language of a 10k-line document reads the file once, turns
//! the document into that language's form in place and writes the ASS:
//! it holds the document, a small index and the output, but no second
//! copy of the document. Each budget sits a little above the number
//! measured when it was written (noted beside it).

mod common;

use std::fmt::Write;
use std::fs;
use std::path::PathBuf;

use visub_core::ass::DumpOptions;
use visub_core::bsub_format::export_ass;
use visub_core::export::export;
use visub_core::includes::IncludeCache;
use visub_core::settings::Settings;
use visub_core::subtitle_files::load_subtitles;

install!();

const LINES: usize = 10_000;

fn workdir() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("memory_problems2");
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_bsub(path: &PathBuf) {
    let mut text = String::from("[Script Info]\nLanguages: ja, pl, en\nEditing: pl\n\n[Events]\n");
    for index in 0..LINES {
        let start = index * 2000;
        let time = |ms: usize| {
            format!(
                "{}:{:02}:{:02}.{:03}",
                ms / 3_600_000,
                ms / 60_000 % 60,
                ms / 1000 % 60,
                ms % 1000
            )
        };
        write!(
            text,
            "\n{} {} Default\n  ja: 第{index:05}話の台詞、少し長めに\n  pl: Linia nr {index:05}, trochę dłuższa\n  en: Line number {index:05}, somewhat longer\n",
            time(start),
            time(start + 1500),
        )
        .unwrap();
    }
    fs::write(path, text).unwrap();
}

#[test]
fn exporting_a_language_copies_no_line_of_the_document() {
    let dir = workdir();
    let path = dir.join("big.bsub");
    write_bsub(&path);
    let settings = Settings {
        autobreak: false,
        ..Settings::default()
    };

    // what the document alone weighs, and what the file is
    let size = usize::try_from(fs::metadata(&path).unwrap().len()).unwrap();
    let (document, load) = common::measure(|| load_subtitles(&path).unwrap());
    let (one, first) =
        common::measure(|| export(&path, &["en"], &dir, &settings, None, None, None).unwrap());
    let output = usize::try_from(fs::metadata(&one[0]).unwrap().len()).unwrap();
    assert!(output > 800_000, "the output is not the document: {output}");

    // every language, parsed again from the one read of the file
    let (all, run) = common::measure(|| {
        export(
            &path,
            &["ja", "pl", "en"],
            &dir,
            &settings,
            None,
            None,
            None,
        )
        .unwrap()
    });
    assert_eq!(all.len(), 3);

    // the peak is the file's bytes (kept for the next language) and the
    // document they become, plus a little: the single-language form is the
    // document edited in place, and a later language adds nothing
    assert!(
        run.peak <= size + load.retained + 600_000,
        "{run:?} vs {load:?}"
    ); // measured 5708682 B = 1590058 + 3710857 + 407767
    assert!(
        run.peak <= first.peak + first.peak / 50,
        "{run:?} vs {first:?}"
    ); // 5668634 B
    assert!(run.retained <= 1_000, "{run:?}"); // measured 522 B
    // three parses and three single-language forms, a few allocations a line each
    assert!(run.allocations <= 230_000, "{run:?}"); // measured 210168

    // building each language's document from a copy, as export_ass does
    let (_, copying) = common::measure(|| {
        let document = load_subtitles(&path).unwrap();
        export_ass(
            &document,
            "en",
            &mut IncludeCache::new(),
            DumpOptions::default(),
        )
        .unwrap()
        .len()
    });
    assert!(
        copying.peak >= run.peak + 1_500_000,
        "{copying:?} vs {run:?}"
    ); // measured 7460126 B
    drop(document);
}
