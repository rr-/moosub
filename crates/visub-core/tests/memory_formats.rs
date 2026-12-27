//! Memory budgets of the formats: parsing a 10k-line .bsub, writing it as
//! .bsub and as ASS, and autobreak on a line that needs no break. Each budget is the value
//! measured (in a comment) plus modest headroom.

use std::fmt::Write;

use visub_core::ass::{DumpOptions, parse_ass, write_ass};
use visub_core::autobreak::{Plan, TextMeasurer};
use visub_core::bsub_format::{parse_bsub, write_bsub};
use visub_core::document::subtitle::LineExtras;
use visub_core::document::{AssStyle, Document};
use visub_core::includes::IncludeCache;

mod common;

install!();

const LINES: usize = 10_000;

fn bsub_text() -> String {
    let mut text = String::from(
        "[Script Info]\nPlayResX: 640\nPlayResY: 480\nLanguages: ja, en\nEditing: en\n\
         Side Column: ja\n\n[Events]\n",
    );
    for i in 0..LINES {
        let (s, e) = (i * 2, i * 2 + 1);
        writeln!(
            text,
            "\n0:{:02}:{:02}.000 0:{:02}:{:02}.500 Default | Mako\n  ja: 何度も知ってる {i}\n  \
             en: I've heard it so many times, line {i}\n  note: keep it snappy",
            s / 60 % 60,
            s % 60,
            e / 60 % 60,
            e % 60
        )
        .expect("writes to a string");
    }
    text
}

/// What the document itself keeps per line: the struct, its strings, the
/// `texts` buffer and its strings, and the extras box when there is one,
/// as the allocator sees them.
fn own_bytes(document: &Document) -> usize {
    document
        .subs
        .iter()
        .map(|line| {
            size_of_val(line)
                + line.text.capacity()
                + line.note.capacity()
                + line.actor.capacity()
                + line.texts.capacity() * size_of::<(String, String)>()
                + line.extras.as_ref().map_or(0, |_| size_of::<LineExtras>())
                + line
                    .texts
                    .iter()
                    .map(|(k, v)| k.capacity() + v.capacity())
                    .sum::<usize>()
        })
        .sum()
}

#[test]
fn parsing_a_bsub_costs_little_beyond_what_the_document_keeps() {
    let text = bsub_text();
    let (document, usage) = common::measure(|| parse_bsub(&text, None).expect("parses"));
    let kept = own_bytes(&document);
    let per_line = usage.retained / LINES;
    eprintln!("parse: {usage:?}, document's own {kept}, {per_line} B/line retained");
    assert_eq!(document.subs.count(), LINES);
    // measured: retained 3_178_741 B (317 B/line) against 2_697_780 B the
    // document's own strings and structs take (118%), peak 3_179_113 B,
    // 60_027 allocations (6 per line)
    // retained is the document: the strings and one struct per line
    assert!(
        usage.retained <= kept + kept / 4,
        "{usage:?} against {kept}"
    );
    // the peak is the retained plus a few reused scratch buffers
    assert!(
        usage.peak <= usage.retained + usage.retained / 20 + 64 * 1024,
        "{usage:?}"
    );
}

#[test]
fn writing_allocates_only_the_output_buffer() {
    let document = parse_bsub(&bsub_text(), None).expect("parses");
    let mut out = String::with_capacity(4 * 1024 * 1024);
    let ((), usage) = common::measure(|| write_bsub(&mut out, &document).expect("writes"));
    eprintln!("write: {usage:?}, output {} bytes", out.len());
    assert!(
        out.capacity() == 4 * 1024 * 1024,
        "the buffer was big enough"
    );
    // the header's few strings, not per line: O(1) in the line count
    // measured: 2 allocations, peak 166 B for a 1.4 MB output
    assert!(usage.allocations <= 8, "{usage:?}");
    assert!(usage.peak <= 1024, "{usage:?}");
}

struct Tenfold;

impl TextMeasurer for Tenfold {
    fn width(
        &mut self,
        _document: &Document,
        _styles: &[AssStyle],
        _style: &str,
        text: &str,
    ) -> i64 {
        10 * i64::try_from(text.chars().count()).unwrap()
    }
}

#[test]
fn autobreak_on_a_line_that_needs_no_break_allocates_nothing() {
    let document = parse_ass(
        "[Script Info]\nPlayResX: 640\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, \
         Alignment, MarginL, MarginR\nStyle: Default,Arial,20,2,20,20\n\n[Events]\nFormat: Layer, \
         Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
         Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,A short line, fits {\\i1}fine{\\i0} here\n",
        None,
    )
    .expect("parses");
    let mut includes = IncludeCache::new();
    let mut plan = Plan::new(&document, &mut includes, &mut Tenfold);
    let line = document.subs.line(0);
    // the regexes and the model are built on first use
    let _ = plan.soft_break(&document, &mut Tenfold, line);
    let (broken, usage) = common::measure(|| plan.soft_break(&document, &mut Tenfold, line));
    eprintln!("autobreak: {usage:?}");
    assert_eq!(broken, None);
    // measured: 0 allocations (once the tagged word's scratch is warm)
    assert_eq!(usage.allocations, 0, "{usage:?}");
}

fn ass_text() -> String {
    let mut text = String::from(
        "[Script Info]\nPlayResX: 640\nPlayResY: 480\n\n[V4+ Styles]\nFormat: Name, Fontname, \
         Fontsize, Alignment, MarginL, MarginR\nStyle: Default,Arial,20,2,20,20\n\n[Events]\n\
         Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
    );
    for i in 0..LINES {
        let (s, e) = (i * 2, i * 2 + 1);
        writeln!(
            text,
            "Dialogue: 0,0:{:02}:{:02}.00,0:{:02}:{:02}.50,Default,Mako,0,0,0,,I've heard it so \
             many times, line {i}",
            s / 60 % 60,
            s % 60,
            e / 60 % 60,
            e % 60
        )
        .expect("writes to a string");
    }
    text
}

#[test]
fn writing_ass_allocates_nothing_per_line() {
    let document = parse_ass(&ass_text(), None).expect("parses");
    let mut out = String::with_capacity(4 * 1024 * 1024);
    let mut includes = IncludeCache::new();
    let ((), usage) = common::measure(|| {
        write_ass(&mut out, &document, &mut includes, DumpOptions::default()).expect("writes");
    });
    let kept = own_bytes(&document);
    eprintln!(
        "write ass: {usage:?}, output {} bytes, document's own {kept}",
        out.len()
    );
    assert_eq!(out.matches("\nDialogue: ").count(), LINES);
    assert!(
        out.capacity() == 4 * 1024 * 1024,
        "the buffer was big enough"
    );
    // with no includes, scripts, autobreak or export each line goes
    // straight from the document to the output: the header's few strings
    // measured: 3 allocations, peak 160 B for a 0.93 MB output (the
    // document keeps 2.26 MB)
    assert!(usage.allocations <= 8, "{usage:?}");
    assert!(usage.peak <= 1024, "{usage:?}");
}

#[test]
fn exporting_ass_keeps_one_small_record_per_line() {
    let document = parse_ass(&ass_text(), None).expect("parses");
    let mut out = String::with_capacity(4 * 1024 * 1024);
    let mut includes = IncludeCache::new();
    let options = DumpOptions {
        export: true,
        ..DumpOptions::default()
    };
    let ((), usage) = common::measure(|| {
        write_ass(&mut out, &document, &mut includes, options).expect("writes");
    });
    eprintln!("export ass: {usage:?}");
    // the lines are still written from the document, never copied; each
    // event is a line reference, a soft-text index and its margins
    // measured: 19 allocations (the events, the changed styles and Script
    // Info), peak 280_676 B: 28 B per line
    assert!(usage.allocations <= 32, "{usage:?}");
    assert!(usage.peak <= LINES * 32 + 4096, "{usage:?}");
}
