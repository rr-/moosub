//! Tests of the WYSIWYG export and the export parts of the burned-text
//! handling.

use moosub_document::burned::is_burned_in;
use moosub_document::document::{AssStyle, Document};
use moosub_formats::ass::{DumpOptions, parse_ass};
use moosub_formats::autobreak::{AutoBreak, TextMeasurer};
use moosub_formats::bsub_format::{dump_bsub, export_ass, parse_bsub};
use moosub_formats::includes::IncludeCache;

const LONG: &str = "Przypłynęłam taki kawał, a tu wcale nie jest ciekawie. Wracam do domu.";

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

fn style(name: &str, alignment: i32, margin_l: i32, margin_r: i32) -> String {
    format!(
        "Style: {name},Arial,40,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,\
         0,0,0,0,100,100,0,0,1,2,0,{alignment},{margin_l},{margin_r},15,1"
    )
}

fn event(style: &str, text: &str, margin_l: i32, margin_r: i32) -> String {
    format!("Dialogue: 0,0:00:01.00,0:00:02.00,{style},,{margin_l},{margin_r},0,,{text}")
}

fn plain(style: &str) -> String {
    event(style, "x", 0, 0)
}

fn source(styles: &[String], events: &[String], wrap: u8) -> Document {
    let text = format!(
        "[Script Info]\nPlayResX: 640\nPlayResY: 480\nWrapStyle: {wrap}\nLanguage: pl\n\n\
         [V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
         OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, \
         Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
         {}\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, \
         Effect, Text\n{}\n",
        styles.join("\n"),
        events.join("\n")
    );
    let mut document = parse_ass(&text, None).expect("parses");
    for line in document.subs.iter_mut() {
        line.texts = vec![("pl".to_owned(), std::mem::take(&mut line.text))];
    }
    document
}

fn export(document: &Document, language: &str, autobreak: bool) -> Vec<String> {
    let mut measurer = Tenfold;
    let mut breaker = AutoBreak::new(&mut measurer);
    let options = DumpOptions {
        autobreak: autobreak.then_some(&mut breaker as &mut dyn moosub_formats::ass::AutoBreaker),
        ..DumpOptions::default()
    };
    export_ass(document, language, &mut IncludeCache::new(), options)
        .expect("exports")
        .lines()
        .map(str::to_owned)
        .collect()
}

fn run(styles: &[String], events: &[String]) -> Vec<String> {
    export(&source(styles, events, 0), "pl", false)
}

fn style_margins(lines: &[String], name: &str) -> (String, String, String) {
    let row = lines
        .iter()
        .find(|l| l.starts_with(&format!("Style: {name},")))
        .expect("a style");
    let fields: Vec<&str> = row.split(',').collect();
    let n = fields.len();
    (
        fields[n - 4].to_owned(),
        fields[n - 3].to_owned(),
        fields[n - 2].to_owned(),
    )
}

fn event_margins(lines: &[String], index: usize) -> (String, String) {
    let row = lines
        .iter()
        .filter(|l| l.starts_with("Dialogue:"))
        .nth(index)
        .expect("an event");
    let fields: Vec<&str> = row.splitn(10, ',').collect();
    (fields[5].to_owned(), fields[6].to_owned())
}

fn pair(a: &str, b: &str, c: &str) -> (String, String, String) {
    (a.to_owned(), b.to_owned(), c.to_owned())
}

#[test]
fn an_export_always_has_wrap_style_2() {
    for wrap in [0, 1, 3] {
        let lines = export(
            &source(&[style("Default", 2, 10, 10)], &[plain("Default")], wrap),
            "pl",
            false,
        );
        assert!(lines.iter().any(|l| l == "WrapStyle: 2"));
        assert_eq!(
            lines.iter().filter(|l| l.starts_with("WrapStyle")).count(),
            1
        );
    }
}

#[test]
fn soft_breaks_are_exported_as_hard_ones() {
    let document = source(
        &[style("Default", 2, 10, 10)],
        &[event("Default", LONG, 0, 0)],
        0,
    );
    let lines = export(&document, "pl", true);
    let text = lines
        .iter()
        .find(|l| l.starts_with("Dialogue:"))
        .expect("an event");
    assert!(text.contains("\\N") && !text.contains("\\n"), "{text}");
}

#[test]
fn centred_styles_lose_equal_margins() {
    let styles: Vec<String> = [2, 5, 8]
        .iter()
        .map(|an| style(&format!("S{an}"), *an, 30, 30))
        .collect();
    let lines = run(&styles, &[plain("S2")]);
    for an in [2, 5, 8] {
        assert_eq!(
            style_margins(&lines, &format!("S{an}")),
            pair("0", "0", "15")
        );
    }
}

#[test]
fn other_styles_keep_their_margins() {
    for (alignment, l, r) in [
        (1, 20, 20),
        (3, 20, 20),
        (6, 20, 20),
        (9, 20, 20),
        (2, 10, 40),
    ] {
        let lines = run(&[style("S", alignment, l, r)], &[plain("S")]);
        assert_eq!(
            style_margins(&lines, "S"),
            pair(&l.to_string(), &r.to_string(), "15")
        );
    }
}

#[test]
fn a_style_a_line_aligns_elsewhere_keeps_its_margins() {
    let lines = run(
        &[style("S", 2, 30, 30)],
        &[event("S", "{\\an4}left", 0, 0), plain("S")],
    );
    assert_eq!(style_margins(&lines, "S"), pair("30", "30", "15"));
}

#[test]
fn a_lines_equal_margins_go_when_its_style_has_none() {
    let lines = run(
        &[style("S", 2, 0, 0)],
        &[event("S", "x", 25, 25), event("S", "x", 25, 5)],
    );
    assert_eq!(event_margins(&lines, 0), ("0".to_owned(), "0".to_owned()));
    assert_eq!(event_margins(&lines, 1), ("25".to_owned(), "5".to_owned()));
}

#[test]
fn a_line_keeps_margins_that_position_it() {
    let lines = run(
        &[
            style("S", 2, 0, 0),
            style("Side", 6, 0, 0),
            style("Odd", 2, 10, 30),
        ],
        &[
            event("S", "{\\an7}x", 25, 25),
            event("Side", "x", 25, 25),
            event("Odd", "x", 25, 25),
        ],
    );
    for index in 0..3 {
        assert_eq!(
            event_margins(&lines, index),
            ("25".to_owned(), "25".to_owned())
        );
    }
}

#[test]
fn the_saved_document_is_not_touched_by_an_export() {
    let document = source(&[style("S", 2, 30, 30)], &[event("S", "x", 5, 5)], 0);
    export(&document, "pl", false);
    assert_eq!(
        (document.styles[0].margin_l, document.styles[0].margin_r),
        (30, 30)
    );
    assert_eq!(
        document.script_info.get("WrapStyle").map(String::as_str),
        Some("0")
    );
}

const BURNED: &str = "[Script Info]
Languages: ja, pl, en
Editing: pl
Side Column: ja
Burned In ja: [series title], [karaoke]
Burned In en: [english sign]

[Events]

0:00:01.000 0:00:02.000 Default | [series title]
  ja: 魔法のマコちゃん
  pl: Mała syrenka Mako
  en: Little Mermaid Mako

0:00:03.000 0:00:04.000 Karaoke | [karaoke]
  all: mako nee mako

0:00:03.000 0:00:04.000 Default | [karaoke]
  ja: マコ ねえ マコ
  pl: Mako, hej, Mako
  en: Mako, hey, Mako

0:00:05.000 0:00:06.000 Default | [karaoke]
  ja: エンディング
  pl: Zakończenie
  en: Ending
  burned: -

0:00:07.000 0:00:08.000 Default | [english sign]
  ja: 看板
  pl: Szyld
  en: Sign

0:00:09.000 0:00:10.000 Default | Mako
  ja: こんにちは
  pl: Dzień dobry
  en: Hello

# 0:00:00.000 0:00:00.000 Default | [chapter]
  ja: オープニング
  pl: Opening
  en: Opening
";

fn texts(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter(|l| l.starts_with("Dialogue:") || l.starts_with("Comment:"))
        .map(|l| l.splitn(10, ',').nth(9).expect("a text").to_owned())
        .collect()
}

#[test]
fn each_language_leaves_out_what_the_video_shows_in_it() {
    let document = parse_bsub(BURNED, None).expect("parses");
    assert_eq!(
        texts(&export(&document, "ja", false)),
        [
            "mako nee mako",
            "エンディング",
            "看板",
            "こんにちは",
            "オープニング"
        ]
    );
    assert_eq!(
        texts(&export(&document, "en", false)),
        [
            "Little Mermaid Mako",
            "mako nee mako",
            "Mako, hey, Mako",
            "Ending",
            "Hello",
            "Opening"
        ]
    );
    assert_eq!(texts(&export(&document, "pl", false)).len(), 7);
}

#[test]
fn a_line_without_its_own_text_in_the_language_stays() {
    let document = parse_bsub(BURNED, None).expect("parses");
    assert!(!is_burned_in(&document, document.subs.line(1), "ja"));
    assert!(is_burned_in(&document, document.subs.line(0), "ja"));
}

#[test]
fn the_burned_field_round_trips() {
    let document = parse_bsub(BURNED, None).expect("parses");
    let again = parse_bsub(&dump_bsub(&document).expect("dumps"), None).expect("parses");
    assert_eq!(again.subs.line(3).extras().burned, "-");
    assert!(again.subs.iter().eq(document.subs.iter()));
    assert_eq!(
        again.script_info.get("Burned In ja").map(String::as_str),
        Some("[series title], [karaoke]")
    );
}
