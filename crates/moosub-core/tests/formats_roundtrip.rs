//! Ports of `tests/bubblesub2/test_ass.py`, `test_bsub_format.py` and
//! `test_export.py`: what the readers and writers do with a document.

use std::path::Path;

use moosub_core::ass::{
    DumpOptions, ass_color_to_rgb_hex, dump_ass, parse_ass, rgb_hex_to_ass_color,
};
use moosub_core::bsub_format::{
    dump_bsub, export_ass, make_multilingual, parse_bsub, write_bsub_single,
};
use moosub_core::document::languages::{NOTE, apply_view};
use moosub_core::document::subtitle::LineKind;
use moosub_core::includes::IncludeCache;
use moosub_core::subtitle_files::{parse_subtitles, write_subtitles};

const SAMPLE_ASS: &str = r"[Script Info]
; generated comment
ScriptType: v4.00+
Title: Demo
Audio File: demo.mka

[V4+ Styles]
Format: Name, Fontname, Fontsize, Encoding
Style: Default,Arial,42,1
Style: Sign,Arial,40,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Comment: 0,0:00:00.00,0:00:01.00,Default,[chapter],0,0,0,,Intro
Dialogue: 1,0:00:01.23,0:00:04.56,Sign,Guide,12,34,56,shake,{TIME:1230,4560}Hello, world
Dialogue: 0,0:00:05.00,0:00:06.00,Default,,0,0,0,,Noted line{NOTE:check\Nthis}
Dialogue: 0,0:00:07.00,0:00:08.00,Default,,0,0,0,,Line one\NLine two
";

const BSUB: &str = r"[Script Info]
PlayResX: 640
PlayResY: 480
Language: pl_PL
Languages: ja, pl, en
Editing: pl
Side Column: ja

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,Arial,32.0,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100.0,100.0,0.0,0.0,1,2.0,0.0,2,20,20,20,1

[Events]

0:03:17.780 0:03:20.860 Default | Mako's Dad
  ja: 何度も知ってるんだから嫌になっちゃう
  pl: Słyszałam to już tyle razy,\Nże mam dość.
  en: I've heard it so many times I'm sick of it.
  note: keep it snappy

# 0:03:20.860 0:03:22.415 Default |  | layer=1 margin_v=40
  pl: Wracaj grzecznie do domu, Mako.
  effect: Scroll up;10;20

0:04:00.000 0:04:01.000 Other style
";

fn dump(document: &moosub_core::document::Document) -> String {
    dump_ass(
        document,
        &mut IncludeCache::default(),
        DumpOptions::default(),
    )
    .expect("dumps")
}

#[test]
fn parse_ass_populates_the_metadata_and_the_lines() {
    let document = parse_ass(SAMPLE_ASS, Some(Path::new("demo.ass"))).expect("parses");
    assert_eq!(document.source_path.as_deref(), Some(Path::new("demo.ass")));
    assert_eq!(
        document.script_info.get("ScriptType").map(String::as_str),
        Some("v4.00+")
    );
    assert_eq!(
        document.script_info.get("Title").map(String::as_str),
        Some("Demo")
    );
    assert_eq!(document.script_info_comments, ["; generated comment"]);
    assert_eq!(
        document.style_format,
        ["Name", "Fontname", "Fontsize", "Encoding"]
    );
    let names: Vec<&str> = document.styles.iter().map(|s| &*s.name).collect();
    assert_eq!(names, ["Default", "Sign"]);
    assert_eq!(document.event_format.len(), 10);
    assert_eq!(document.subs.count(), 4);
    assert_eq!(document.subs.current_sub(), Some(0));

    let lines = document.subs.lines();
    assert_eq!(lines[0].kind, LineKind::Comment);
    assert_eq!(
        (lines[0].actor.as_str(), lines[0].text.as_str()),
        ("[chapter]", "Intro")
    );
    let hello = &lines[1];
    assert_eq!(hello.kind, LineKind::Dialogue);
    assert_eq!(
        (hello.layer, hello.start_time_ms, hello.end_time_ms),
        (1, 1230, 4560)
    );
    assert_eq!((&*hello.style, hello.actor.as_str()), ("Sign", "Guide"));
    assert_eq!(
        (hello.margin_l, hello.margin_r, hello.margin_v),
        (12, 34, 56)
    );
    assert_eq!(hello.extras().effect, "shake");
    assert_eq!(
        (hello.text.as_str(), hello.note.as_str()),
        ("Hello, world", "")
    );
    assert_eq!(
        (lines[2].text.as_str(), lines[2].note.as_str()),
        ("Noted line", "check\nthis")
    );
    assert_eq!(lines[3].text, "Line one\nLine two");
}

#[test]
fn dump_ass_round_trips_through_a_reparse() {
    let original = parse_ass(SAMPLE_ASS, Some(Path::new("demo.ass"))).expect("parses");
    let reparsed = parse_ass(&dump(&original), None).expect("parses again");
    assert_eq!(reparsed.script_info, original.script_info);
    assert_eq!(reparsed.script_info_comments, original.script_info_comments);
    assert_eq!(reparsed.style_format, original.style_format);
    assert_eq!(reparsed.styles, original.styles);
    assert_eq!(reparsed.event_format, original.event_format);
    assert!(reparsed.subs.iter().eq(original.subs.iter()));
}

#[test]
fn saving_again_adds_no_blank_lines() {
    let text = "[Script Info]\nTitle: x\n\n\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize\n\
        Style: Default,Arial,20\n\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, \
        MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,Hi\n\n\
        [Aegisub Project Garbage]\nActive Line: 0\n\n";
    let once = dump(&parse_ass(text, None).expect("parses"));
    assert_eq!(dump(&parse_ass(&once, None).expect("parses")), once);
    assert!(!once.contains("\n\n\n"));
    assert_eq!(once.matches("\n\n").count(), 3); // one between each of the four sections
}

#[test]
fn a_note_keeps_its_tags_out_of_libass_reach() {
    let mut document = parse_ass(SAMPLE_ASS, Some(Path::new("demo.ass"))).expect("parses");
    document.subs.line_mut(2).note = "{\\an8}50% off}\nnext".to_owned();
    let written = dump(&document);
    let line = written
        .lines()
        .find(|l| l.contains("Noted line"))
        .expect("the line");
    assert_eq!(
        line.split_once("{NOTE:").expect("a note").1,
        "%7B%5Can8%7D50%25 off%7D\\Nnext}"
    );
}

#[test]
fn a_note_with_tags_round_trips() {
    let mut document = parse_ass(SAMPLE_ASS, Some(Path::new("demo.ass"))).expect("parses");
    let note = "{\\an8}Mako, look here.\n100%7B, \\N literally}";
    document.subs.line_mut(2).note = note.to_owned();
    let reparsed = parse_ass(&dump(&document), None).expect("parses again");
    assert_eq!(reparsed.subs.line(2).text, "Noted line");
    assert_eq!(reparsed.subs.line(2).note, note);
}

#[test]
fn colors_drop_their_alpha() {
    for (ass, hex) in [
        ("&H00FFFFFF", "FFFFFF"),
        ("&H000000FF", "FF0000"),
        ("&H00202020", "202020"),
        ("&H7F202020", "202020"),
    ] {
        assert_eq!(ass_color_to_rgb_hex(ass), hex, "{ass}");
    }
}

#[test]
fn rgb_hex_keeps_the_previous_alpha_and_round_trips() {
    assert_eq!(
        rgb_hex_to_ass_color("ff0000", "&H7F0000FF").as_deref(),
        Ok("&H7F0000FF")
    );
    assert_eq!(
        rgb_hex_to_ass_color("#00FF00", "&H0000FF00").as_deref(),
        Ok("&H0000FF00")
    );
    let original = "&H1A2030FF";
    let hex = ass_color_to_rgb_hex(original);
    assert_eq!(
        rgb_hex_to_ass_color(&hex, original).as_deref(),
        Ok(original)
    );
}

#[test]
fn bad_hex_is_rejected() {
    for bad in ["GGGGGG", "FFFFFFF", "FF", ""] {
        assert!(rgb_hex_to_ass_color(bad, "&H00FFFFFF").is_err(), "{bad:?}");
    }
}

#[test]
fn css_shorthand_expands() {
    for (short, long) in [
        ("f80", "FF8800"),
        ("#F80", "FF8800"),
        ("000", "000000"),
        ("fff", "FFFFFF"),
    ] {
        assert_eq!(
            rgb_hex_to_ass_color(short, "&H00000000"),
            rgb_hex_to_ass_color(long, "&H00000000"),
            "{short}"
        );
    }
}

#[test]
fn a_bsub_file_reads_back_as_it_was_written() {
    assert_eq!(
        dump_bsub(&parse_bsub(BSUB, None).expect("parses")).expect("dumps"),
        BSUB
    );
}

#[test]
fn times_are_written_with_milliseconds_and_read_with_fewer_digits() {
    let document = parse_bsub(&BSUB.replace("0:03:17.780", "0:03:17.78"), None).expect("parses");
    assert_eq!(document.subs.line(0).start_time_ms, 197_780);
    assert!(
        dump_bsub(&document)
            .expect("dumps")
            .contains("0:03:17.780 0:03:20.860")
    );
}

#[test]
fn events_carry_every_language_and_their_own_fields() {
    let document = parse_bsub(BSUB, None).expect("parses");
    let [first, second, third] = document.subs.lines() else {
        panic!("three lines")
    };
    assert_eq!(first.actor, "Mako's Dad");
    assert_eq!(
        first.text_in("pl"),
        "Słyszałam to już tyle razy,\nże mam dość."
    );
    assert!(first.text_in("en").starts_with("I've heard"));
    assert_eq!(first.text_in(NOTE), "keep it snappy");
    assert_eq!(second.kind, LineKind::Comment);
    assert_eq!(
        (second.actor.as_str(), second.layer, second.margin_v),
        ("", 1, 40)
    );
    assert_eq!(second.end_time_ms, 202_415);
    assert_eq!(second.extras().effect, "Scroll up;10;20");
    assert_eq!(&*third.style, "Other style");
    assert_eq!(third.entries().count(), 0);
}

#[test]
fn the_edited_language_is_the_text_and_the_side_column_the_note() {
    let mut document = parse_bsub(BSUB, None).expect("parses");
    let view = document.view.as_ref().expect("a view");
    assert_eq!((view.0.as_str(), view.1.as_str()), ("pl", "ja"));
    assert!(document.subs.line(0).text.starts_with("Słyszałam"));
    assert!(document.subs.line(0).note.starts_with("何度も"));

    apply_view(
        &mut document,
        std::sync::Arc::new(("en".to_owned(), NOTE.to_owned())),
    );
    assert!(document.subs.line(0).text.starts_with("I've heard"));
    assert_eq!(document.subs.line(0).note, "keep it snappy");
    assert_eq!(
        dump_bsub(&document).expect("dumps"),
        BSUB.replace(
            "Editing: pl\nSide Column: ja",
            "Editing: en\nSide Column: note"
        )
    );
}

#[test]
fn saving_an_ass_document_as_bsub_makes_its_notes_japanese() {
    let mut document = parse_ass(
        "[Script Info]\nLanguage: pl_PL\n\n[Events]\nFormat: Layer, Start, End, Style, Name, \
         MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,\
         Cześć{NOTE:こんにちは}\n",
        None,
    )
    .expect("parses");
    let mut out = String::new();
    write_subtitles(
        &mut out,
        &document,
        Path::new("01.bsub"),
        &mut IncludeCache::default(),
        DumpOptions::default(),
    )
    .expect("writes");
    assert!(out.contains("  ja: こんにちは\n  pl: Cześć\n"), "{out}");
    assert!(document.view.is_none()); // the .ass one is left be
    let reopened = parse_subtitles(out.as_bytes(), Path::new("01.bsub")).expect("reads");
    let view = reopened.view.as_ref().expect("a view");
    assert_eq!((view.0.as_str(), view.1.as_str()), ("pl", "ja"));
    assert_eq!(reopened.subs.line(0).text, "Cześć");
    document.subs.set_lines([]);
}

#[test]
fn a_multilingual_document_is_not_saved_as_ass() {
    let document = parse_bsub(BSUB, None).expect("parses");
    let mut out = String::new();
    let saved = write_subtitles(
        &mut out,
        &document,
        Path::new("plain.ass"),
        &mut IncludeCache::default(),
        DumpOptions::default(),
    );
    assert!(saved.is_err());
    assert!(out.is_empty());
}

#[test]
fn export_writes_only_that_language() {
    let document = parse_bsub(BSUB, None).expect("parses");
    let text = export_ass(
        &document,
        "en",
        &mut IncludeCache::default(),
        DumpOptions::default(),
    )
    .expect("exports");
    let exported = parse_ass(&text, None).expect("parses");
    let texts: Vec<&str> = exported.subs.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        texts,
        ["I've heard it so many times I'm sick of it.", "", ""]
    );
    assert!(exported.subs.iter().all(|l| l.note.is_empty()));
    assert_eq!(
        exported.script_info.get("Language").map(String::as_str),
        Some("en")
    );
}

#[test]
fn a_single_language_document_is_written_as_bsub_without_a_copy() {
    let document = parse_ass(SAMPLE_ASS, None).expect("parses");
    let mut copy = parse_ass(SAMPLE_ASS, None).expect("parses");
    make_multilingual(&mut copy);
    let mut written = String::new();
    write_bsub_single(&mut written, &document).expect("writes");
    assert_eq!(written, dump_bsub(&copy).expect("dumps"));
    assert!(document.view.is_none());
}

#[test]
fn a_leading_byte_order_mark_is_ignored() {
    for (sample, name) in [(SAMPLE_ASS, "demo.ass"), (BSUB, "demo.bsub")] {
        let bytes = [&b"\xef\xbb\xbf"[..], sample.as_bytes()].concat();
        let with_bom = parse_subtitles(&bytes, Path::new(name)).expect("parses");
        let without = parse_subtitles(sample.as_bytes(), Path::new(name)).expect("parses");
        assert_eq!(with_bom.script_info, without.script_info, "{name}");
        assert!(with_bom.extra_sections.get("").is_none(), "{name}");
        assert_eq!(with_bom.subs.count(), without.subs.count(), "{name}");
        assert!(!dump(&with_bom).starts_with('\u{feff}'), "{name}");
    }
}
