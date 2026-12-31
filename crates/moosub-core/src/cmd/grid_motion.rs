//! Grid motions.
//!
//! `spellcheck_next` and
//! `spellcheck_previous` are in `problems`, with the other spelling
//! commands. `search_next` and `search_previous` also land the text
//! cursor on the match in text normal mode (see [`search`]).

mod jumps;
mod marks;
mod search;

pub(crate) use search::star_word;

use crate::cmd::ArgError;
use crate::cmd::grid_motion::search::{SearchStep, SearchWord};
use crate::cmd::{
    Argv, CommandError, Handler, Motion, MotionCx, ParseArgs, Registry, Spec, no_args,
};
use crate::document::Document;
use crate::document::SubsNamespace;
use crate::document::subs_query::{current_or_default, resolved_selection_start};
use crate::editor::Editor;

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    let plain = |name: &str, description: &str, target: PlainTarget| {
        (
            Spec::new(name).describe(description),
            Handler::motion(Plain(target)),
        )
    };
    // the line a jump leaves goes on the jump list
    let jumping = |(spec, handler): (Spec, Handler)| (spec.jumps(), handler);
    registry.register_all([
        plain(
            "goto_selection_start",
            "move to the start of the current selection",
            |subs, _, _| resolved_selection_start(subs),
        ),
        jumping(plain(
            "goto_first",
            "move to the first subtitle line, or the line at the given count",
            |subs, _, count| Some(count.map_or(0, |_| goto_absolute(subs, count))),
        )),
        jumping(plain(
            "goto_absolute",
            "move to the subtitle line at the given count, or the last line",
            |subs, _, count| Some(goto_absolute(subs, count)),
        )),
        jumping(plain(
            "goto_percent",
            "move to the subtitle line the given count percent through the document",
            |subs, _, count| count.map(|percent| goto_percent(subs, percent)),
        )),
        plain(
            "viewport_top",
            "move to the top of the visible viewport",
            |subs, editor, _| Some(viewport_top(subs, editor)),
        ),
        plain(
            "viewport_middle",
            "move to the middle of the visible viewport",
            |subs, editor, _| Some(viewport_middle(subs, editor)),
        ),
        plain(
            "viewport_bottom",
            "move to the bottom of the visible viewport",
            |subs, editor, _| Some(viewport_bottom(subs, editor)),
        ),
        plain(
            "half_page_down",
            "scroll down by half a viewport",
            |subs, editor, _| Some(scroll(subs, editor, half_page(editor), true)),
        ),
        plain(
            "half_page_up",
            "scroll up by half a viewport",
            |subs, editor, _| Some(scroll(subs, editor, half_page(editor), false)),
        ),
        plain(
            "scroll_line_down",
            "scroll the viewport down by count lines, the cursor kept in view (vim's <c-e>)",
            |subs, editor, count| Some(scroll_lines(subs, editor, count, true)),
        ),
        plain(
            "scroll_line_up",
            "scroll the viewport up by count lines, the cursor kept in view (vim's <c-y>)",
            |subs, editor, count| Some(scroll_lines(subs, editor, count, false)),
        ),
        plain(
            "page_down",
            "scroll down by a full viewport",
            |subs, editor, _| Some(scroll(subs, editor, page(editor), true)),
        ),
        plain(
            "page_up",
            "scroll up by a full viewport",
            |subs, editor, _| Some(scroll(subs, editor, page(editor), false)),
        ),
    ])?;
    registry.add::<SearchStep<false>>()?;
    registry.add::<SearchStep<true>>()?;
    registry.add::<SearchWord>()?;
    registry.add::<GotoSilence>()?;
    registry.add::<marks::Mark>()?;
    registry.add::<marks::GotoMark<false>>()?;
    registry.add::<marks::GotoMark<true>>()?;
    registry.add::<marks::Change<false>>()?;
    registry.add::<marks::Change<true>>()?;
    registry.add::<jumps::Jump<false>>()?;
    registry.add::<jumps::Jump<true>>()?;
    Ok(())
}

/// A motion's one number argument (`relative 1`, `goto_silence -1`).
fn parse_delta(argv: Argv<'_>) -> Result<isize, ArgError> {
    match (argv.get(0), argv.len()) {
        (Some(word), 1) => word
            .parse()
            .map_err(|_| ArgError::NotANumber(word.to_owned())),
        _ => Err(ArgError::Invalid("expected one number".to_owned())),
    }
}

/// Where a motion without arguments goes in a document with lines.
type PlainTarget = fn(&SubsNamespace, &mut MotionCx<'_>, Option<u32>) -> Option<usize>;

/// A motion without arguments; it goes nowhere in an empty document.
struct Plain(PlainTarget);

impl ParseArgs for Plain {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl Motion for Plain {
    fn target(
        &self,
        document: &Document,
        editor: &mut MotionCx<'_>,
        count: Option<u32>,
        (): (),
    ) -> Option<usize> {
        let subs = &document.subs;
        if subs.is_empty() {
            return None;
        }
        (self.0)(subs, editor, count)
    }
}

/// `G`: line `count` (from 1), or the last line without one.
fn goto_absolute(subs: &SubsNamespace, count: Option<u32>) -> usize {
    match count {
        None => subs.count() - 1,
        Some(count) => subs.clamp_index((count as usize).saturating_sub(1)),
    }
}

/// `N%`: the line `percent` percent through the document, rounded up as
/// vim's (`(N * lines + 99) / 100`, from 1), at most the last.
fn goto_percent(subs: &SubsNamespace, percent: u32) -> usize {
    let lines = subs.count();
    let percent = percent.min(100) as usize;
    (percent.saturating_mul(lines).saturating_add(99) / 100)
        .max(1)
        .min(lines)
        - 1
}

/// The `scrolloff` margin, at most half the viewport.
fn scrolloff(editor: &Editor) -> usize {
    let setting = usize::try_from(editor.settings.scrolloff).unwrap_or(0);
    setting.min(editor.viewport.height.saturating_sub(1) / 2)
}

/// How many lines the viewport shows, from its top to the end.
fn visible(subs: &SubsNamespace, editor: &Editor) -> usize {
    let viewport = &editor.viewport;
    viewport
        .height
        .min(subs.count().saturating_sub(viewport.top))
}

fn viewport_top(subs: &SubsNamespace, editor: &Editor) -> usize {
    subs.clamp_index(editor.viewport.top + scrolloff(editor))
}

fn viewport_middle(subs: &SubsNamespace, editor: &Editor) -> usize {
    let offset = visible(subs, editor).saturating_sub(1) / 2;
    subs.clamp_index(editor.viewport.top + offset)
}

fn viewport_bottom(subs: &SubsNamespace, editor: &Editor) -> usize {
    let end = editor.viewport.top + visible(subs, editor);
    subs.clamp_index(end.saturating_sub(1 + scrolloff(editor)))
}

/// `<c-d>` and `<c-u>`'s step.
fn half_page(editor: &Editor) -> usize {
    (editor.viewport.height / 2).max(1)
}

/// `<pagedown>` and `<pageup>`'s step: one line of the old page stays.
fn page(editor: &Editor) -> usize {
    editor.viewport.height.saturating_sub(1).max(1)
}

/// Scrolls the viewport `count` lines (one by default) down or up, as
/// far as it goes, and moves the cursor only as far as keeps it in view,
/// `scrolloff` lines from the edges, as vim's `<c-e>` and `<c-y>`.
fn scroll_lines(
    subs: &SubsNamespace,
    editor: &mut MotionCx<'_>,
    count: Option<u32>,
    down: bool,
) -> usize {
    let step = count.map_or(1, |count| count as usize);
    let viewport = &editor.viewport;
    let (top, height) = (viewport.top, viewport.height.max(1));
    let top = if down {
        (top + step)
            .min(subs.count().saturating_sub(height))
            .max(top)
    } else {
        top.saturating_sub(step)
    };
    editor.set_viewport_top(top);
    let margin = scrolloff(editor);
    let low = if top == 0 { 0 } else { top + margin };
    let high = if top + height >= subs.count() {
        subs.count().saturating_sub(1)
    } else {
        (top + height).saturating_sub(1 + margin)
    };
    subs.clamp_index(current_or_default(subs).clamp(low, high.max(low)))
}

/// Scrolls the viewport `step` lines down (or up), as far as it goes, and
/// moves the cursor as far.
fn scroll(subs: &SubsNamespace, editor: &mut MotionCx<'_>, step: usize, down: bool) -> usize {
    let viewport = &editor.viewport;
    let current = current_or_default(subs);
    if down {
        let last_top = subs.count().saturating_sub(viewport.height);
        editor.set_viewport_top((viewport.top + step).min(last_top));
        subs.clamp_index(current + step)
    } else {
        editor.set_viewport_top(viewport.top.saturating_sub(step));
        current.saturating_sub(step)
    }
}

/// `goto_silence N`: the first line after a gap, the next one (`N`
/// positive) or the previous, wrapping round; a count skips gaps.
#[derive(Default)]
struct GotoSilence;

command!(
    GotoSilence,
    AsMotion,
    "goto_silence",
    "move to the next or previous gap between subtitle lines"
);

impl ParseArgs for GotoSilence {
    type Args<'a> = isize;

    fn parse(&self, argv: Argv<'_>) -> Result<isize, ArgError> {
        parse_delta(argv)
    }
}

impl Motion for GotoSilence {
    fn target(
        &self,
        document: &Document,
        _: &mut MotionCx<'_>,
        count: Option<u32>,
        delta: isize,
    ) -> Option<usize> {
        let subs = &document.subs;
        let lines = subs.lines();
        let current = current_or_default(subs);
        let skip = count.unwrap_or(1).max(1) as usize - 1;
        // the first line of each group a gap goes before
        let group_starts = (1..lines.len())
            .filter(|&index| lines[index - 1].end_time_ms < lines[index].start_time_ms);
        let ahead = |start: usize| {
            if delta > 0 {
                start > current
            } else {
                start < current
            }
        };
        let mut candidates = group_starts.clone().filter(|&start| ahead(start)).count();
        let wrapped = candidates == 0;
        if wrapped {
            candidates = group_starts.clone().count();
        }
        if candidates == 0 {
            return None;
        }
        let nth = if delta > 0 {
            skip % candidates
        } else {
            candidates - 1 - skip % candidates
        };
        group_starts
            .filter(|&start| wrapped || ahead(start))
            .nth(nth)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::changes::Topic;
    use crate::cmd::testing::setup;
    use crate::cmd::{Argv, Registry};
    use crate::document::{Selection, SubsNamespace, SubtitleLine};
    use crate::input::dispatch_key;
    use crate::keymap::{BUNDLED_BINDINGS, Keymap, load_keymap_overlay};
    use crate::session::Core;
    use crate::state::VimMode;

    /// A core with `lines` lines and the bundled bindings of the commands
    /// ported so far.
    struct Machine {
        core: Core,
        registry: Registry,
    }

    impl Machine {
        fn new(lines: usize) -> Self {
            let (mut core, registry) = setup(lines);
            let mut keymap = Keymap::new();
            load_keymap_overlay(&mut keymap, BUNDLED_BINDINGS, "bindings.txt", &registry);
            core.editor.keymap = Arc::new(keymap);
            Self { core, registry }
        }

        /// One line per `(text, start, end)`.
        fn timed(lines: &[(&str, i64, i64)]) -> Self {
            let mut machine = Self::new(0);
            *machine.subs_mut() = SubsNamespace::new(
                lines
                    .iter()
                    .map(|&(text, start_time_ms, end_time_ms)| SubtitleLine {
                        start_time_ms,
                        end_time_ms,
                        ..SubtitleLine::with_text(text)
                    })
                    .collect(),
            );
            machine
        }

        fn with_texts(lines: &[&str]) -> Self {
            Self::timed(&lines.iter().map(|&text| (text, 0, 0)).collect::<Vec<_>>())
        }

        /// Types `keys`, one token per space-separated word.
        fn press(&mut self, keys: &str) {
            for key in keys.split(' ') {
                dispatch_key(&mut self.core, &self.registry, key).unwrap();
            }
        }

        /// Runs command `name` as a key binding would.
        fn run(&mut self, name: &str, count: Option<u32>, argv: &[&str]) {
            let id = self.registry.resolve(name).unwrap();
            crate::cmd::run(&mut self.core, &self.registry, id, count, Argv::Strs(argv)).unwrap();
        }

        fn subs(&self) -> &SubsNamespace {
            &self.core.documents.active().unwrap().document.subs
        }

        fn subs_mut(&mut self) -> &mut SubsNamespace {
            &mut self.core.documents.active_mut().unwrap().document.subs
        }

        fn current(&self) -> Option<usize> {
            self.subs().current_sub()
        }

        fn set_current(&mut self, index: usize) {
            self.subs_mut().set_current(Some(index));
        }

        fn flash(&self) -> Option<&str> {
            self.core.editor.flash.as_deref()
        }
    }

    #[test]
    fn gg_goes_to_the_first_subtitle() {
        let mut m = Machine::new(6);
        m.subs_mut().selection = Some(Selection::range(4, 2));
        m.set_current(4);
        m.press("g g");
        assert_eq!(m.current(), Some(0));
    }

    #[test]
    fn g_goes_to_the_counted_subtitle_or_the_last() {
        let mut m = Machine::new(6);
        m.press("5 G");
        assert_eq!(m.current(), Some(4));
        m.press("3 0 G");
        assert_eq!(m.current(), Some(5));
        m.press("g g G");
        assert_eq!(m.current(), Some(5));
    }

    #[test]
    fn goto_selection_start_goes_to_the_selections_first_line() {
        let mut m = Machine::new(6);
        m.subs_mut().selection = Some(Selection::range(4, 2));
        m.set_current(4);
        m.run("goto_selection_start", None, &[]);
        assert_eq!(m.current(), Some(2));
    }

    #[test]
    fn gg_with_a_count_goes_to_that_line() {
        let mut m = Machine::new(5);
        m.run("goto_first", Some(3), &[]);
        assert_eq!(m.current(), Some(2));
        m.run("goto_first", None, &[]);
        assert_eq!(m.current(), Some(0));
    }

    #[test]
    fn motions_go_nowhere_in_an_empty_document() {
        let mut m = Machine::new(0);
        for name in [
            "goto_first",
            "goto_absolute",
            "goto_percent",
            "viewport_bottom",
            "page_down",
        ] {
            m.run(name, None, &[]);
            assert_eq!(m.current(), None, "{name}");
        }
        m.run("goto_silence", None, &["1"]);
        assert_eq!(m.current(), None);
    }

    #[test]
    fn z_enter_z_minus_and_capital_m_move_the_view() {
        let mut m = Machine::new(20);
        m.core.editor.viewport.height = 5;
        m.core
            .editor
            .settings
            .edit(|settings| settings.scrolloff = 0);
        m.set_current(10);
        m.press("z <enter>");
        assert_eq!(m.core.editor.viewport.top, 10);
        m.press("z -");
        assert_eq!(m.core.editor.viewport.top, 6);
        m.press("M");
        assert_eq!(m.current(), Some(m.core.editor.viewport.top + 2));
    }

    #[test]
    fn pagedown_and_pageup_scroll_by_a_viewport() {
        // vim's <c-f> and <c-b> too
        for (down, up) in [("<pagedown>", "<pageup>"), ("<c-f>", "<c-b>")] {
            let mut m = Machine::new(20);
            m.core.editor.viewport.height = 5;
            m.set_current(0);
            m.press(down);
            assert_eq!(
                (m.current(), m.core.editor.viewport.top),
                (Some(4), 4),
                "{down}"
            );
            m.press(up);
            assert_eq!(
                (m.current(), m.core.editor.viewport.top),
                (Some(0), 0),
                "{up}"
            );
        }
    }

    #[test]
    fn viewport_motions_go_to_its_top_middle_or_bottom() {
        // (motion, viewport top, current, scrolloff, expected)
        let cases = [
            ("viewport_top", 5, 9, 0, 5),
            ("viewport_middle", 4, 4, 0, 8),
            ("viewport_bottom", 5, 5, 0, 14),
            ("viewport_top", 4, 4, 2, 6),
            ("viewport_bottom", 4, 4, 2, 11),
            // the viewport runs past the end: its last line is the bottom
            ("viewport_bottom", 15, 15, 0, 19),
            ("viewport_middle", 15, 15, 0, 17),
        ];
        for (motion, top, current, scrolloff, expected) in cases {
            let mut m = Machine::new(20);
            m.core.editor.viewport.height = 10;
            m.core
                .editor
                .settings
                .edit(|settings| settings.scrolloff = scrolloff);
            m.core.editor.viewport.top = top;
            m.set_current(current);
            m.run(motion, None, &[]);
            assert_eq!(m.current(), Some(expected), "{motion} {top} {scrolloff}");
        }
    }

    #[test]
    fn half_pages_scroll_the_viewport_and_move_the_cursor() {
        // (lines, key, viewport top, current, expected current, expected top)
        let cases = [
            (20, "<c-d>", 0, 2, 7, 5),
            (20, "<c-u>", 10, 12, 7, 5),
            // clamped at the document's end: 8 lines fit in a view of 10
            (8, "<c-d>", 0, 5, 7, 0),
            // clamped at its start
            (20, "<c-u>", 2, 2, 0, 0),
        ];
        for (lines, key, top, current, expected, expected_top) in cases {
            let mut m = Machine::new(lines);
            m.core.editor.viewport.height = 10;
            m.core.editor.viewport.top = top;
            m.set_current(current);
            m.press(key);
            assert_eq!(
                (m.current(), m.core.editor.viewport.top),
                (Some(expected), expected_top),
                "{key} from {current}"
            );
        }
    }

    #[test]
    fn scrolling_in_visual_mode_tells_the_view() {
        let mut m = Machine::new(20);
        m.core.editor.viewport.height = 10;
        m.press("v");
        m.core.editor.changes.take();
        m.press("<c-d>");
        assert_eq!(m.core.editor.viewport.top, 5);
        assert!(m.core.editor.changes.take().contains(Topic::VIEWPORT));
    }

    /// Gaps after lines 1 and 3: the groups start at 2 and 4.
    fn silences() -> Machine {
        Machine::timed(&[
            ("line 0", 0, 4000),
            ("line 1", 4000, 8000),
            ("line 2", 10000, 14000),
            ("line 3", 14000, 18000),
            ("line 4", 20000, 24000),
        ])
    }

    #[test]
    fn silence_navigation_goes_to_the_next_or_previous_group() {
        let cases = [
            (0, "}", 2),
            (0, "} }", 4),
            (4, "}", 2), // wraps to the first group
            (1, "}", 2),
            (4, "{", 2),
            (2, "{", 4), // wraps to the last group
            (3, "{", 2),
            (0, "2 }", 4), // a count skips groups
            (0, "2 {", 2), // wraps, then counts back from the last
            (0, "] g", 2),
            (3, "[ g", 2),
        ];
        for (start, keys, expected) in cases {
            let mut m = silences();
            m.set_current(start);
            m.press(keys);
            assert_eq!(m.current(), Some(expected), "{keys} from {start}");
        }
    }

    #[test]
    fn silence_navigation_needs_a_gap() {
        let mut m = Machine::timed(&[("a", 0, 1000), ("b", 1000, 2000)]);
        m.set_current(1);
        m.press("}");
        assert_eq!(m.current(), Some(1));
    }

    fn searching(query: &str) -> Machine {
        let mut m =
            Machine::with_texts(&["line 0", "line 1", "line 2", "line 3", "line 4", "line 5"]);
        query.clone_into(&mut m.core.editor.search.query);
        m
    }

    #[test]
    fn n_jumps_to_the_next_match_and_wraps() {
        let mut m = searching("line");
        m.set_current(2);
        for expected in [3, 4, 5, 0] {
            m.press("n");
            assert_eq!(m.current(), Some(expected));
        }
        assert_eq!(m.flash(), Some("search hit BOTTOM, continuing at TOP"));
        m.press("n");
        assert_eq!(m.flash(), None);
    }

    #[test]
    fn search_previous_jumps_to_the_previous_match_and_wraps() {
        let mut m = searching("line");
        m.set_current(2);
        for expected in [1, 0, 5] {
            m.run("search_previous", None, &[]);
            assert_eq!(m.current(), Some(expected));
        }
        assert_eq!(m.flash(), Some("search hit TOP, continuing at BOTTOM"));
    }

    #[test]
    fn a_backward_search_turns_n_and_n_around() {
        let mut m = searching("line");
        m.core.editor.search.backward = true;
        m.set_current(2);
        m.press("n");
        assert_eq!(m.current(), Some(1));
        m.press("N");
        assert_eq!(m.current(), Some(2));
    }

    #[test]
    fn the_only_match_says_the_search_wrapped() {
        for name in ["search_next", "search_previous"] {
            let mut m = searching("line 3");
            m.set_current(3);
            m.run(name, None, &[]);
            assert_eq!(m.current(), Some(3));
            assert_eq!(m.flash(), Some("Search wrapped: only match"), "{name}");
        }
    }

    #[test]
    fn n_finds_a_match_only_in_the_actor() {
        let mut m = searching("narrator");
        m.subs_mut().line_mut(3).actor = "Narrator".into();
        m.set_current(0);
        m.press("n");
        assert_eq!(m.current(), Some(3));
    }

    #[test]
    fn the_fields_searched_follow_the_flags() {
        let mut m = searching("narrator");
        m.subs_mut().line_mut(3).actor = "Narrator".into();
        m.subs_mut().line_mut(4).text = "the narrator".into();
        m.set_current(0);
        // (flags, expected)
        for (flags, expected) in [
            (&[][..], 3),
            (&["--text"][..], 4),
            (&["--actor"][..], 3),
            (&["--all"][..], 3),
        ] {
            m.set_current(0);
            m.run("search_next", None, flags);
            assert_eq!(m.current(), Some(expected), "{flags:?}");
        }
    }

    #[test]
    fn without_search_all_columns_only_the_active_column_is_searched() {
        let mut m = searching("narrator");
        m.subs_mut().line_mut(3).actor = "Narrator".into();
        m.subs_mut().line_mut(4).text = "the narrator".into();
        m.core
            .editor
            .settings
            .edit(|settings| settings.search_all_columns = false);
        m.set_current(0);
        m.press("n");
        assert_eq!(m.current(), Some(4));
        // a suffix picks its column all the same
        "narrator/@a".clone_into(&mut m.core.editor.search.query);
        m.set_current(0);
        m.press("n");
        assert_eq!(m.current(), Some(3));
    }

    #[test]
    fn a_bare_at_flips_search_all_columns_and_n_keeps_it() {
        let mut m = searching("narrator/@");
        m.subs_mut().line_mut(3).actor = "Narrator".into();
        m.subs_mut().line_mut(4).text = "the narrator".into();
        m.set_current(0);
        // on by default: the bare `@` keeps it to the text column
        m.press("n");
        assert_eq!(m.current(), Some(4));
        m.set_current(0);
        m.press("n");
        assert_eq!(m.current(), Some(4));
        // off: the bare `@` looks in every column
        m.core
            .editor
            .settings
            .edit(|settings| settings.search_all_columns = false);
        m.set_current(0);
        m.press("n");
        assert_eq!(m.current(), Some(3));
    }

    #[test]
    fn a_bad_column_suffix_flashes_what_is_valid() {
        let mut m = searching("narrator/@x");
        m.set_current(1);
        m.press("n");
        assert_eq!(m.current(), Some(1));
        assert!(m.flash().is_some_and(|flash| flash.contains("@a actor")));
    }

    #[test]
    fn a_line_offset_lands_on_the_subtitle_beyond_the_match_and_n_keeps_it() {
        let mut m = Machine::with_texts(&["a", "foo", "b", "c", "foo", "d"]);
        "foo/+1".clone_into(&mut m.core.editor.search.query);
        m.set_current(0);
        m.press("n");
        assert_eq!(m.current(), Some(2));
        m.press("n");
        assert_eq!(m.current(), Some(5));
        m.press("N");
        assert_eq!(m.current(), Some(2));
    }

    #[test]
    fn an_end_offset_lands_the_text_cursor_on_the_last_character() {
        let mut m = Machine::with_texts(&["x foo bar foo"]);
        "foo/e".clone_into(&mut m.core.editor.search.query);
        m.press("<enter>");
        m.press("0 n");
        assert_eq!(m.core.editor.modal.field_edit.as_ref().unwrap().cursor(), 4);
        m.press("n");
        assert_eq!(
            m.core.editor.modal.field_edit.as_ref().unwrap().cursor(),
            12
        );
        "foo/s-1".clone_into(&mut m.core.editor.search.query);
        m.press("0 n");
        assert_eq!(m.core.editor.modal.field_edit.as_ref().unwrap().cursor(), 1);
    }

    #[test]
    fn no_match_flashes_and_stays() {
        let mut m = searching("zzz");
        m.set_current(1);
        m.press("n");
        assert_eq!(m.current(), Some(1));
        assert_eq!(m.flash(), Some("No matches: zzz"));
    }

    #[test]
    fn n_without_a_query_does_nothing() {
        let mut m = searching("");
        m.set_current(2);
        m.press("n");
        assert_eq!((m.current(), m.flash()), (Some(2), None));
    }

    #[test]
    fn n_searches_the_lines_as_they_are_now() {
        let mut m = searching("unique");
        m.set_current(0);
        m.press("n");
        assert_eq!(m.current(), Some(0));
        m.subs_mut().line_mut(3).text = "unique subtitle".into();
        m.press("n");
        assert_eq!(m.current(), Some(3));
    }

    #[test]
    fn a_count_steps_over_each_match_in_the_text() {
        // two matches in line 1: 2n from line 0 stops on its second
        let mut m = Machine::with_texts(&["bar foo", "foo foo", "baz"]);
        "foo".clone_into(&mut m.core.editor.search.query);
        m.set_current(2);
        m.press("2 n");
        assert_eq!(m.current(), Some(1));
        m.press("3 n");
        assert_eq!(m.current(), Some(1));
    }

    #[test]
    fn timing_mode_steps_through_search_matches() {
        for (key, expected) in [("<c-n>", 3), ("<c-p>", 1), ("N", 1)] {
            let mut m = searching("line");
            m.set_current(2);
            m.press("T");
            m.press(key);
            assert_eq!(m.core.editor.modal.mode, VimMode::Timing, "{key}");
            assert_eq!(m.current(), Some(expected), "{key}");
        }
    }
}
