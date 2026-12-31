//! The field motions, through [`cmd::motion_range`] and [`cmd::navigate`]:
//! the motion cases, the keys spelled as the commands `bindings.txt` binds
//! them to, and an operator's result as the text left when its range is cut
//! out.

use std::ops::Range;

use crate::cmd::ArgError;
use crate::cmd::{
    self, Argv, CommandError, CommandId, CommandResult, Cx, FieldOperator, Handler, ParseArgs,
    Registry, Spec, no_args, testing,
};
use crate::field_edit::{CursorAt, FieldEdit, FieldName};
use crate::keymap::CommandCatalog;
use crate::session::Core;
use crate::state::VimMode;

/// Does nothing: stands in for an operator a motion spans differently
/// under (`field_change`), or one only the range matters for.
struct Noop;

impl ParseArgs for Noop {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl FieldOperator for Noop {
    fn run(&self, _: &mut Cx<'_>, _: Range<usize>, _: Option<u32>, (): ()) -> CommandResult {
        Ok(())
    }
}

/// One line whose text field is being edited, holding `text`, the cursor
/// at byte `cursor`, in text normal mode.
fn setup(text: &str, cursor: usize) -> (Core, Registry) {
    let (mut core, mut registry) = testing::setup(1);
    for name in ["field_change", "noop"] {
        if registry.resolve(name).is_none() {
            registry
                .register(Spec::new(name).hidden(), Handler::field_operator(Noop))
                .unwrap();
        }
    }
    let subs = &mut core.documents.active_mut().unwrap().document.subs;
    let mut edit = FieldEdit::start(subs, FieldName::Text, true, CursorAt::End).unwrap();
    edit.insert_text(text);
    edit.set_cursor(cursor);
    core.editor.modal.field_edit = Some(edit);
    core.editor.modal.mode = VimMode::TextNormal;
    (core, registry)
}

fn id(registry: &Registry, name: &str) -> CommandId {
    registry.resolve(name).unwrap()
}

fn edit(core: &mut Core) -> &mut FieldEdit {
    core.editor.modal.field_edit.as_mut().unwrap()
}

fn cursor(core: &Core) -> usize {
    core.editor.modal.field_edit.as_ref().unwrap().cursor()
}

/// The range `motion` (with `words`) spans for `operator`.
fn range(
    core: &Core,
    registry: &Registry,
    operator: Option<&str>,
    count: Option<u32>,
    motion: &str,
    words: &[&str],
) -> Option<Range<usize>> {
    let operator = operator.map(|name| id(registry, name));
    let motion = id(registry, motion);
    cmd::motion_range(core, registry, motion, operator, count, Argv::Strs(words)).unwrap()
}

/// The buffer with what `motion` spans for `operator` cut out; the
/// buffer as is when it spans nothing.
fn cut(
    core: &Core,
    registry: &Registry,
    operator: Option<&str>,
    count: Option<u32>,
    motion: &str,
    words: &[&str],
) -> String {
    let mut text = core
        .editor
        .modal
        .field_edit
        .as_ref()
        .unwrap()
        .buffer()
        .to_owned();
    if let Some(spanned) = range(core, registry, operator, count, motion, words) {
        text.replace_range(spanned, "");
    }
    text
}

/// Moves by `motion`, returning the cursor after.
fn go(
    core: &mut Core,
    registry: &Registry,
    count: Option<u32>,
    motion: &str,
    words: &[&str],
) -> usize {
    let motion = id(registry, motion);
    assert_eq!(
        cmd::navigate(core, registry, motion, count, Argv::Strs(words)),
        Ok(true)
    );
    cursor(core)
}

/// Where `f` (or `F`) and then `character` land.
fn find(
    core: &mut Core,
    registry: &Registry,
    count: Option<u32>,
    direction: &str,
    character: char,
) -> usize {
    go(core, registry, count, "find", &[direction]);
    assert!(edit(core).handle_find(character));
    cursor(core)
}

/// Where `character` first is after the start of `text` (`0 f c`).
fn after_start(text: &str, character: char) -> usize {
    text.char_indices()
        .skip(1)
        .find(|&(_, found)| found == character)
        .unwrap()
        .0
}

#[test]
fn word_and_find_motions_move_the_cursor() {
    let (mut core, registry) = setup("one, two three", 0);
    assert_eq!(go(&mut core, &registry, None, "word", &["1"]), 3);
    assert_eq!(go(&mut core, &registry, None, "big_word", &["-1"]), 0);
    assert_eq!(find(&mut core, &registry, None, "1", 't'), 5);
    assert_eq!(find(&mut core, &registry, None, "-1", 'o'), 0);
}

#[test]
fn a_find_respects_its_count() {
    let (mut core, registry) = setup("f a f b f", 0);
    assert_eq!(find(&mut core, &registry, Some(2), "1", 'f'), 8);
}

#[test]
fn a_word_motion_respects_its_count() {
    let (mut core, registry) = setup("one two three", 0);
    assert_eq!(go(&mut core, &registry, Some(2), "word", &["1"]), 8);
}

#[test]
fn up_and_down_move_between_rows_keeping_the_column() {
    let (mut core, registry) = setup("abc\nde\nfghi", 7);
    assert_eq!(go(&mut core, &registry, None, "up", &[]), 4);
    assert_eq!(go(&mut core, &registry, None, "up", &[]), 0);
    assert_eq!(go(&mut core, &registry, None, "down", &[]), 4);
    edit(&mut core).set_cursor(10);
    assert_eq!(go(&mut core, &registry, None, "up", &[]), 6);
    assert_eq!(go(&mut core, &registry, None, "down", &[]), 10);
    assert_eq!(go(&mut core, &registry, Some(9), "up", &[]), 3);
}

#[test]
fn end_lands_on_the_last_character_in_normal_mode() {
    let (mut core, registry) = setup("abc\ndef", 0);
    assert_eq!(go(&mut core, &registry, None, "end", &[]), 2);
    core.editor.modal.mode = VimMode::TextInsert;
    assert_eq!(go(&mut core, &registry, None, "end", &[]), 3);
    assert_eq!(go(&mut core, &registry, None, "home", &[]), 0);
}

#[test]
fn char_moves_stay_on_the_line() {
    let (mut core, registry) = setup("abc\ndef", 0);
    for _ in 0..4 {
        go(&mut core, &registry, None, "char", &["1"]);
    }
    assert_eq!(cursor(&core), 2);
    edit(&mut core).set_cursor(4);
    assert_eq!(go(&mut core, &registry, None, "char", &["-1"]), 4);
    core.editor.modal.mode = VimMode::TextInsert;
    edit(&mut core).set_cursor(0);
    assert_eq!(go(&mut core, &registry, Some(4), "char", &["1"]), 3);
}

#[test]
fn char_in_normal_mode_stays_on_an_empty_line() {
    let (mut core, registry) = setup("abc\n\ndef", 4);
    assert_eq!(go(&mut core, &registry, None, "char", &["1"]), 4);
}

#[test]
fn char_spans_count_characters_across_lines() {
    let (core, registry) = setup("ab\ncd", 1);
    assert_eq!(
        range(&core, &registry, None, Some(3), "char", &["1"]),
        Some(1..4)
    );
    assert_eq!(
        range(&core, &registry, None, Some(9), "char", &["-1"]),
        Some(0..1)
    );
    let (core, registry) = setup("ab", 2);
    assert_eq!(range(&core, &registry, None, None, "char", &["1"]), None);
}

#[test]
fn delete_find_forward() {
    let cases: [(Option<u32>, &str, &str); 4] = [
        (None, "find", "bXc"),
        (Some(2), "find", "c"),
        (None, "till", "XbXc"),
        (Some(2), "till", "Xc"),
    ];
    let (core, registry) = setup("aXbXc", 0);
    for (count, motion, expected) in cases {
        let text = cut(&core, &registry, Some("noop"), count, motion, &["1", "X"]);
        assert_eq!(text, expected, "{count:?} {motion}");
    }
}

#[test]
fn delete_find_backward_leaves_the_cursors_character() {
    // F and T are exclusive in vim: the cursor's c stays
    let cases: [(Option<u32>, &str, &str); 4] = [
        (None, "find", "aXbc"),
        (Some(2), "find", "ac"),
        (None, "till", "aXbXc"),
        (Some(2), "till", "aXc"),
    ];
    let (core, registry) = setup("aXbXc", 4);
    for (count, motion, expected) in cases {
        let text = cut(&core, &registry, Some("noop"), count, motion, &["-1", "X"]);
        assert_eq!(text, expected, "{count:?} {motion}");
    }
}

#[test]
fn a_find_without_its_character_or_target_spans_nothing() {
    let (core, registry) = setup("aXbXc", 0);
    assert_eq!(range(&core, &registry, None, None, "find", &["1"]), None);
    assert_eq!(
        range(&core, &registry, None, None, "find", &["1", "q"]),
        None
    );
    assert_eq!(
        range(&core, &registry, None, Some(3), "find", &["1", "X"]),
        None
    );
}

#[test]
fn an_operator_on_a_find_makes_it_the_last_find() {
    let (mut core, registry) = setup("aXbXcX", 0);
    let [noop, find] = ["noop", "find"].map(|name| id(&registry, name));
    let words = Argv::Strs(&["1", "X"]);
    let applied = cmd::apply_field_operator(&mut core, &registry, noop, find, None, words);
    assert_eq!(applied, Ok(true));
    assert_eq!(go(&mut core, &registry, None, "repeat_find", &[]), 1);
    assert_eq!(go(&mut core, &registry, None, "repeat_find", &[]), 3);
}

#[test]
fn de_from_a_blank_deletes_to_the_end_of_the_next_word() {
    let (core, registry) = setup("First subtitle", 5);
    let text = cut(&core, &registry, Some("noop"), None, "word_end", &["1"]);
    assert_eq!(text, "First");
}

#[test]
fn cw_leaves_the_blank_after_the_word_and_dw_does_not() {
    let (core, registry) = setup("foo bar baz", 0);
    let change = cut(&core, &registry, Some("field_change"), None, "word", &["1"]);
    assert_eq!(change, " bar baz");
    let delete = cut(&core, &registry, Some("noop"), None, "word", &["1"]);
    assert_eq!(delete, "bar baz");
    let change = cut(
        &core,
        &registry,
        Some("field_change"),
        Some(2),
        "big_word",
        &["1"],
    );
    assert_eq!(change, " baz");
}

#[test]
fn cb_spans_back_to_the_start_of_the_previous_word() {
    let (core, registry) = setup("foo bar baz", 4);
    let text = cut(
        &core,
        &registry,
        Some("field_change"),
        None,
        "word",
        &["-1"],
    );
    assert_eq!(text, "bar baz");
}

#[test]
fn ge_and_g_big_e_move_to_the_end_of_the_previous_word() {
    for motion in ["word_end", "big_word_end"] {
        let (mut core, registry) = setup("abc def", 4);
        assert_eq!(
            go(&mut core, &registry, None, motion, &["-1"]),
            2,
            "{motion}"
        );
    }
}

#[test]
fn word_ends_move_forward_and_span_the_last_character() {
    let (mut core, registry) = setup("ab,cd ef", 0);
    assert_eq!(go(&mut core, &registry, None, "word_end", &["1"]), 1);
    assert_eq!(go(&mut core, &registry, None, "word_end", &["1"]), 2);
    edit(&mut core).set_cursor(0);
    assert_eq!(go(&mut core, &registry, None, "big_word_end", &["1"]), 4);
    edit(&mut core).set_cursor(7);
    assert_eq!(
        range(&core, &registry, None, None, "word_end", &["1"]),
        Some(7..8)
    );
}

#[test]
fn insert_mode_words_cross_punctuation() {
    let (mut core, registry) = setup("a,b c", 0);
    core.editor.modal.mode = VimMode::TextInsert;
    assert_eq!(go(&mut core, &registry, None, "word", &["1"]), 3);
    assert_eq!(go(&mut core, &registry, None, "word", &["-1"]), 0);
    core.editor.modal.mode = VimMode::TextNormal;
    assert_eq!(go(&mut core, &registry, None, "word", &["1"]), 1);
}

#[test]
fn ciw_spans_the_word_under_the_cursor() {
    let (core, registry) = setup("foo bar", 6);
    let text = cut(
        &core,
        &registry,
        Some("field_change"),
        None,
        "inner_word",
        &[],
    );
    assert_eq!(text, "foo ");
}

#[test]
fn word_text_objects() {
    let cases = [
        ("foo bar baz", "around_word", "foo baz"),
        ("foo bar,baz qux", "around_big_word", "foo qux"),
        ("foo bar,baz qux", "inner_big_word", "foo  qux"),
        ("foo bar,baz qux", "inner_word", "foo ,baz qux"),
        ("foo bar", "around_word", "foo"),
    ];
    for (text, motion, expected) in cases {
        let (core, registry) = setup(text, 4);
        let cut_out = cut(&core, &registry, None, None, motion, &[]);
        assert_eq!(cut_out, expected, "{motion}");
    }
}

#[test]
fn a_word_object_on_blanks_takes_the_blanks() {
    let (core, registry) = setup("foo   bar", 4);
    let inner = range(&core, &registry, None, None, "inner_word", &[]);
    assert_eq!(inner, Some(3..6));
    let (core, registry) = setup("   bar", 1);
    let inner = range(&core, &registry, None, None, "inner_word", &[]);
    assert_eq!(inner, Some(0..3));
    let (core, registry) = setup("   ", 1);
    let inner = range(&core, &registry, None, None, "inner_word", &[]);
    assert_eq!(inner, Some(0..3));
}

/// A text, the character `0 f` puts the cursor on, the motion and its
/// words, and the text with the range cut out.
type Delimited = (
    &'static str,
    Option<char>,
    &'static str,
    &'static [&'static str],
    &'static str,
);

#[test]
#[expect(clippy::too_many_lines, reason = "one row per case")]
fn delimited_text_objects() {
    let cases: &[Delimited] = &[
        (
            "foo(bar)baz",
            None,
            "inner_delimited",
            &["(", ")"],
            "foo()baz",
        ),
        (
            "foo(bar)baz",
            None,
            "around_delimited",
            &["(", ")"],
            "foobaz",
        ),
        (
            "foo[bar]baz",
            None,
            "inner_delimited",
            &["[", "]"],
            "foo[]baz",
        ),
        (
            "foo[bar]baz",
            None,
            "around_delimited",
            &["[", "]"],
            "foobaz",
        ),
        (
            "foo{bar}baz",
            None,
            "inner_delimited",
            &["{", "}"],
            "foo{}baz",
        ),
        (
            "foo{bar}baz",
            None,
            "around_delimited",
            &["{", "}"],
            "foobaz",
        ),
        (
            "foo(a(bar)b)baz",
            Some('r'),
            "inner_delimited",
            &["(", ")"],
            "foo(a()b)baz",
        ),
        ("foo\"bar\"baz", None, "inner_quote", &["\""], "foo\"\"baz"),
        ("foo\"bar\"baz", None, "around_quote", &["\""], "foobaz"),
        ("foo'bar'baz", None, "inner_quote", &["'"], "foo''baz"),
        ("foo'bar'baz", None, "around_quote", &["'"], "foobaz"),
        (
            "foo \"bar\" baz \"qux\" end",
            None,
            "around_quote",
            &["\""],
            "foo baz \"qux\" end",
        ),
        (
            "foo<bar>baz",
            None,
            "inner_delimited",
            &["<", ">"],
            "foo<>baz",
        ),
        (
            "foo<bar>baz",
            None,
            "around_delimited",
            &["<", ">"],
            "foobaz",
        ),
        (
            "a <b<c>d> e",
            Some('c'),
            "inner_delimited",
            &["<", ">"],
            "a <b<>d> e",
        ),
        (
            "foo „bar” baz",
            None,
            "inner_delimited",
            &["„“", "”"],
            "foo „” baz",
        ),
        (
            "foo „bar” baz",
            None,
            "around_delimited",
            &["„“", "”"],
            "foo  baz",
        ),
        (
            "foo “bar” baz",
            Some('a'),
            "inner_delimited",
            &["„“", "”"],
            "foo “” baz",
        ),
        (
            "„a “b” c”",
            Some('b'),
            "inner_delimited",
            &["„“", "”"],
            "„a “” c”",
        ),
        (
            "foo «bar» baz",
            None,
            "inner_delimited",
            &["«", "»"],
            "foo «» baz",
        ),
        (
            "foo «bar» baz",
            None,
            "around_delimited",
            &["«", "»"],
            "foo  baz",
        ),
    ];
    for &(text, on, motion, words, expected) in cases {
        let at = on.map_or(0, |character| after_start(text, character));
        let (core, registry) = setup(text, at);
        let cut_out = cut(&core, &registry, Some("noop"), None, motion, words);
        assert_eq!(cut_out, expected, "{text} {motion} {words:?}");
    }
}

#[test]
fn delimiters_under_the_cursor_belong_to_their_pair() {
    let words: &[&str] = &["(", ")"];
    let (core, registry) = setup("(a(b)c)", 4);
    let inner = range(&core, &registry, None, None, "inner_delimited", words);
    assert_eq!(inner, Some(3..4));
    let (core, registry) = setup("(a(b)c)", 2);
    let around = range(&core, &registry, None, None, "around_delimited", words);
    assert_eq!(around, Some(2..5));
}

#[test]
fn a_text_object_without_a_pair_spans_nothing() {
    let words: &[&str] = &["(", ")"];
    let (mut core, registry) = setup("foo bar baz", 0);
    let inner = range(&core, &registry, None, None, "inner_delimited", words);
    assert_eq!(inner, None);
    let quote = range(&core, &registry, None, None, "inner_quote", &["\""]);
    assert_eq!(quote, None);
    let inner = id(&registry, "inner_delimited");
    assert_eq!(
        cmd::navigate(&mut core, &registry, inner, None, Argv::Strs(words)),
        Ok(false)
    );
}

#[test]
fn quote_pairs_stay_on_the_cursors_line() {
    let (core, registry) = setup("\"a\nb\"", 4);
    let inner = range(&core, &registry, None, None, "inner_quote", &["\""]);
    assert_eq!(inner, None);
    let (core, registry) = setup("x \"a\"  \nb", 0);
    let around = range(&core, &registry, None, None, "around_quote", &["\""]);
    assert_eq!(around, Some(2..7));
}

#[test]
fn a_text_object_selects_in_visual_mode_and_jumps_otherwise() {
    let (mut core, registry) = setup("foo bar baz", 5);
    assert_eq!(go(&mut core, &registry, None, "inner_word", &[]), 4);
    assert_eq!(edit(&mut core).selection(), None);
    core.editor.modal.mode = VimMode::TextVisual;
    assert_eq!(go(&mut core, &registry, None, "around_word", &[]), 7);
    assert_eq!(edit(&mut core).selection(), Some(4..8));
}

#[test]
fn multibyte_text_objects_span_whole_characters() {
    let text = "żółw (ćma) ąę";
    let (core, registry) = setup(text, text.find('m').unwrap());
    let inner = cut(&core, &registry, None, None, "inner_delimited", &["(", ")"]);
    assert_eq!(inner, "żółw () ąę");
    assert_eq!(
        cut(&core, &registry, None, None, "inner_word", &[]),
        "żółw () ąę"
    );
    let (core, registry) = setup(text, 0);
    assert_eq!(
        cut(&core, &registry, None, None, "around_word", &[]),
        "(ćma) ąę"
    );
}

#[test]
fn semicolon_and_comma_repeat_the_last_find() {
    let (mut core, registry) = setup("aXbXcX", 0);
    assert_eq!(find(&mut core, &registry, None, "1", 'X'), 1);
    assert_eq!(go(&mut core, &registry, None, "repeat_find", &[]), 3);
    assert_eq!(
        go(&mut core, &registry, None, "repeat_find_opposite", &[]),
        1
    );
    // the , went back once; ; still goes the way f went
    assert_eq!(go(&mut core, &registry, None, "repeat_find", &[]), 3);
}

#[test]
fn semicolon_after_a_till_goes_on_to_the_next_match() {
    let (mut core, registry) = setup("aXbXcX", 0);
    go(&mut core, &registry, None, "till", &["1"]);
    assert!(edit(&mut core).handle_find('X'));
    assert_eq!(cursor(&core), 0);
    assert_eq!(go(&mut core, &registry, None, "repeat_find", &[]), 2);
    assert_eq!(go(&mut core, &registry, None, "repeat_find", &[]), 4);
    assert_eq!(
        go(&mut core, &registry, None, "repeat_find_opposite", &[]),
        2
    );
}

#[test]
fn repeat_find_spans_like_the_find_it_repeats() {
    let (mut core, registry) = setup("aXbXcX", 0);
    let repeat = id(&registry, "repeat_find");
    assert_eq!(
        cmd::navigate(&mut core, &registry, repeat, None, Argv::NONE),
        Ok(false)
    );
    assert_eq!(
        range(&core, &registry, None, None, "repeat_find", &[]),
        None
    );
    go(&mut core, &registry, None, "till", &["1"]);
    assert!(edit(&mut core).handle_find('X'));
    assert_eq!(cursor(&core), 0);
    let once = range(&core, &registry, None, None, "repeat_find", &[]);
    assert_eq!(once, Some(0..3));
    let twice = range(&core, &registry, None, Some(2), "repeat_find", &[]);
    assert_eq!(twice, Some(0..3));
}

#[test]
fn percent_moves_to_the_matching_bracket_and_spans_both() {
    let (mut core, registry) = setup("a{bc}d", 1);
    let percent = "matching_delimiter";
    assert_eq!(cut(&core, &registry, None, None, percent, &[]), "ad");
    assert_eq!(go(&mut core, &registry, None, percent, &[]), 4);
    assert_eq!(cut(&core, &registry, None, None, percent, &[]), "ad");
    assert_eq!(go(&mut core, &registry, None, percent, &[]), 1);
    // off a bracket, the first one after the cursor on its line
    let (mut core, registry) = setup("a (b) c\n(d)", 0);
    assert_eq!(cut(&core, &registry, None, None, percent, &[]), " c\n(d)");
    assert_eq!(go(&mut core, &registry, None, percent, &[]), 4);
    let (mut core, registry) = setup("a (b c) d", 4);
    assert_eq!(cut(&core, &registry, None, None, percent, &[]), "a c) d");
    assert_eq!(go(&mut core, &registry, None, percent, &[]), 2);
    let percent = id(&registry, percent);
    for (text, cursor) in [("(a(b)", 0), ("a c\n(d)", 0)] {
        let (mut core, registry) = setup(text, cursor);
        assert_eq!(
            cmd::navigate(&mut core, &registry, percent, None, Argv::NONE),
            Ok(false),
            "{text}"
        );
    }
}

#[test]
fn linewise_ranges() {
    // (the motion, its count, the text left)
    let cases = [
        ("down", None, "a"),
        ("up", None, "c"),
        ("line", None, "a\nc"),
        ("down", Some(5), "a"),
        ("up", Some(5), "c"),
    ];
    for (motion, count, expected) in cases {
        let (core, registry) = setup("a\nb\nc", 2);
        let cut_out = cut(&core, &registry, None, count, motion, &[]);
        assert_eq!(cut_out, expected, "{motion}");
    }
    let (core, registry) = setup("one", 1);
    assert_eq!(cut(&core, &registry, None, None, "line", &[]), "");
}

#[test]
fn line_goes_to_the_first_non_blank_count_minus_one_rows_down() {
    let (mut core, registry) = setup("a\n  b", 0);
    let line = id(&registry, "line");
    assert_eq!(
        cmd::navigate(&mut core, &registry, line, Some(2), Argv::NONE),
        Ok(true)
    );
    assert_eq!(core.editor.modal.field_edit.as_ref().unwrap().cursor(), 4);
}

#[test]
fn g_underscore_goes_to_the_subtitles_last_non_blank() {
    let (mut core, registry) = setup("ab \ncd  ", 0);
    assert_eq!(
        range(&core, &registry, None, None, "field_last_non_blank", &[]),
        Some(0..6)
    );
    assert_eq!(
        go(&mut core, &registry, None, "field_last_non_blank", &[]),
        5
    );
    let (mut core, registry) = setup("ab \ncd  ", 0);
    assert_eq!(go(&mut core, &registry, None, "last_non_blank", &[]), 1);
}

#[test]
fn home_and_end_span_to_the_line_edges() {
    let (core, registry) = setup("abc\ndef", 5);
    assert_eq!(range(&core, &registry, None, None, "home", &[]), Some(4..5));
    assert_eq!(range(&core, &registry, None, None, "end", &[]), Some(5..7));
    let (core, registry) = setup("abc", 0);
    assert_eq!(range(&core, &registry, None, None, "home", &[]), None);
}

#[test]
fn bad_words_are_refused_when_a_binding_loads() {
    let (mut core, registry) = setup("", 0);
    let bad: [(&str, &[&str]); 6] = [
        ("char", &["2"]),
        ("word", &[]),
        ("find", &["1", "ab"]),
        ("inner_delimited", &["("]),
        ("inner_quote", &["\"\""]),
        ("home", &["1"]),
    ];
    for (motion, words) in bad {
        let words: Vec<String> = words.iter().map(|&word| word.to_owned()).collect();
        let checked = registry.check_args(motion, &words);
        assert!(checked.is_err(), "{motion} {words:?}");
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let navigated = cmd::navigate(
            &mut core,
            &registry,
            id(&registry, motion),
            None,
            Argv::Strs(&words),
        );
        assert!(
            matches!(navigated, Err(CommandError::Args { .. })),
            "{motion} {words:?}"
        );
    }
}
