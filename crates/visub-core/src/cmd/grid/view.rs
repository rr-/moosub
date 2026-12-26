//! The grid's commands that move what is shown, not the cursor:
//! `scroll_grid`, `scroll_cursor` (vim's `zt`, `zz`, `zb`) and the
//! waveform's zoom and scroll, which are only settings.

use crate::cmd::grid::args::{number, words};
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Spec, no_args};
use crate::document::SubtitleLine;
use crate::document::languages::{column_keys, text_of};
use crate::settings::Settings;

pub(super) fn commands() -> [(Spec, Handler); 5] {
    [
        (
            Spec::new("scroll_grid")
                .describe("scroll the grid's visible window without moving the cursor"),
            Handler::edit(ScrollGrid),
        ),
        (
            Spec::new("scroll_cursor").describe(
                "scroll the grid so the current subtitle is at the top, middle or bottom",
            ),
            Handler::edit(ScrollCursor),
        ),
        (
            Spec::new("zoom_waveform").describe("zoom the waveform view by a relative time span"),
            Handler::edit(ZoomWaveform),
        ),
        (
            Spec::new("reset_waveform_zoom")
                .describe("reset the waveform view's zoom and scroll to the defaults"),
            Handler::edit(ResetWaveformZoom),
        ),
        (
            Spec::new("scroll_waveform")
                .describe("scroll the waveform by a fraction of its visible span"),
            Handler::edit(ScrollWaveform),
        ),
    ]
}

/// `scroll_grid DELTA`: the mouse wheel over the grid, the one move of
/// the view that does not follow the cursor.
struct ScrollGrid;

impl ParseArgs for ScrollGrid {
    type Args<'a> = isize;

    fn parse(&self, argv: Argv<'_>) -> Result<isize, String> {
        number(words(argv, [], 1)?.required(0, "a delta")?)
    }
}

impl Edit for ScrollGrid {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, delta: isize) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let count = document.ok_or(CommandError::NoDocument)?.subs.count();
        let max_top = count.saturating_sub(editor.viewport.height);
        let top = editor
            .viewport
            .top
            .saturating_add_signed(delta)
            .min(max_top);
        editor.set_viewport_top(top);
        Ok(())
    }
}

/// Where `scroll_cursor` puts the current line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Top,
    Middle,
    Bottom,
}

/// How many grid rows `line` takes: its text or note, or with `keys`
/// (every language shown) any of them, whichever has more lines. Port of
/// `events/viewport_sync.py`'s `line_units`.
fn line_units(line: &SubtitleLine, keys: Option<&[&str]>) -> usize {
    let rows = |text: &str| 1 + text.matches('\n').count();
    match keys {
        Some(keys) if !keys.is_empty() => keys
            .iter()
            .map(|key| rows(text_of(line, key)))
            .max()
            .unwrap_or(1),
        _ => rows(&line.text).max(rows(&line.note)),
    }
}

/// `scroll_cursor --top|--middle|--bottom`, keeping `scrolloff` lines of
/// context.
struct ScrollCursor;

impl ParseArgs for ScrollCursor {
    type Args<'a> = Place;

    fn parse(&self, argv: Argv<'_>) -> Result<Place, String> {
        let words = words(argv, ["--top", "--middle", "--bottom"], 0)?;
        Ok(match words.one_of(&[0, 1, 2], true)? {
            Some(0) => Place::Top,
            Some(1) => Place::Middle,
            _ => Place::Bottom,
        })
    }
}

impl Edit for ScrollCursor {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, place: Place) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        let subs = &document.subs;
        let Some(cursor) = subs.current_sub().filter(|_| !subs.is_empty()) else {
            return Ok(());
        };
        let height = editor.viewport.height;
        let scrolloff = usize::try_from(editor.settings.scrolloff).unwrap_or(0);
        let context = scrolloff.min(height.saturating_sub(1) / 2);
        if place == Place::Top {
            editor.set_viewport_top(cursor.saturating_sub(context));
            return Ok(());
        }
        let keys = column_keys(document);
        let units = |index: usize| line_units(subs.line(index), keys.as_deref());
        // fill the room above the line (in grid rows: a subtitle can take
        // several), leaving `context` subtitles below it at the bottom
        let own = units(cursor);
        let mut room = if place == Place::Middle {
            height.saturating_sub(own) / 2
        } else {
            let below_end = subs.count().min(cursor + 1 + context);
            let below: usize = (cursor + 1..below_end).map(units).sum();
            height.saturating_sub(own + below)
        };
        let mut top = cursor;
        while top > 0 && room >= units(top - 1) {
            room -= units(top - 1);
            top -= 1;
        }
        editor.set_viewport_top(top);
        Ok(())
    }
}

/// `zoom_waveform DELTA --seconds|--centiseconds`.
struct ZoomWaveform;

impl ParseArgs for ZoomWaveform {
    type Args<'a> = i64;

    /// The span change in ms.
    fn parse(&self, argv: Argv<'_>) -> Result<i64, String> {
        let words = words(argv, ["--seconds", "--centiseconds"], 1)?;
        let delta: i64 = number(words.required(0, "a delta")?)?;
        let step = if words.one_of(&[0, 1], true)? == Some(0) {
            1000
        } else {
            10
        };
        Ok(delta.saturating_mul(step))
    }
}

impl Edit for ZoomWaveform {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, delta_ms: i64) -> CommandResult {
        let delta_ms = delta_ms.saturating_mul(i64::from(count.unwrap_or(1)));
        let settings = &mut cx.editor_mut().settings;
        settings.edit(|settings| settings.waveform_span_ms += delta_ms);
        Ok(())
    }
}

struct ResetWaveformZoom;

impl ParseArgs for ResetWaveformZoom {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Edit for ResetWaveformZoom {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let defaults = Settings::default();
        cx.editor_mut().settings.edit(|settings| {
            settings.waveform_span_ms = defaults.waveform_span_ms;
            settings.waveform_scroll_offset_ms = defaults.waveform_scroll_offset_ms;
        });
        Ok(())
    }
}

/// `scroll_waveform FRACTION`: by that much of the visible span.
struct ScrollWaveform;

impl ParseArgs for ScrollWaveform {
    type Args<'a> = f64;

    fn parse(&self, argv: Argv<'_>) -> Result<f64, String> {
        let fraction: f64 = number(words(argv, [], 1)?.required(0, "a fraction")?)?;
        if fraction.is_finite() {
            Ok(fraction)
        } else {
            Err(format!("not a finite number: {fraction}"))
        }
    }
}

impl Edit for ScrollWaveform {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, fraction: f64) -> CommandResult {
        let fraction = fraction * f64::from(count.unwrap_or(1));
        cx.editor_mut().settings.edit(|settings| {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_precision_loss,
                reason = "a span of ms times a small fraction, rounded as Python's round()"
            )]
            let delta = (settings.waveform_span_ms as f64 * fraction).round_ties_even() as i64;
            settings.waveform_scroll_offset_ms += delta;
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::grid::testing::ex;
    use crate::cmd::testing::setup;
    use crate::document::{Selection, SubsNamespace};
    use crate::session::Core;

    fn subs(core: &mut Core) -> &mut SubsNamespace {
        &mut core.documents.active_mut().unwrap().document.subs
    }

    // test_grid_commands.py

    #[test]
    fn scroll_grid_moves_the_view_but_not_the_cursor() {
        let (mut core, registry) = setup(10);
        core.editor.viewport.height = 3;
        subs(&mut core).selection = Some(Selection::range(0, 0));
        ex(&mut core, &registry, "scroll_grid 2");
        assert_eq!(core.editor.viewport.top, 2);
        assert_eq!(subs(&mut core).current_sub(), Some(0));
        assert!(subs(&mut core).selection.is_some());
    }

    #[test]
    fn scroll_grid_clamps_to_the_document() {
        let (mut core, registry) = setup(10);
        core.editor.viewport.height = 3;
        ex(&mut core, &registry, "scroll_grid -5");
        assert_eq!(core.editor.viewport.top, 0);
        ex(&mut core, &registry, "scroll_grid 100");
        assert_eq!(core.editor.viewport.top, 7);
    }

    #[test]
    fn scroll_cursor_puts_the_line_at_the_top_middle_or_bottom() {
        // height 10, scrolloff 2, the cursor on line 20 of 40
        for (flag, top) in [("--top", 18), ("--middle", 16), ("--bottom", 13)] {
            let (mut core, registry) = setup(40);
            core.editor.viewport.height = 10;
            core.editor.settings.edit(|settings| settings.scrolloff = 2);
            subs(&mut core).set_current(Some(20));
            ex(&mut core, &registry, &format!("scroll_cursor {flag}"));
            assert_eq!(core.editor.viewport.top, top, "{flag}");
        }
    }

    #[test]
    fn scroll_cursor_counts_the_rows_a_line_takes() {
        let (mut core, registry) = setup(40);
        core.editor.viewport.height = 10;
        core.editor.settings.edit(|settings| settings.scrolloff = 0);
        subs(&mut core).set_current(Some(20));
        subs(&mut core).line_mut(19).text = "a\nb\nc".to_owned();
        ex(&mut core, &registry, "scroll_cursor --bottom");
        // 20 takes a row, 19 three, then 18 to 13 one each
        assert_eq!(core.editor.viewport.top, 13);
    }

    #[test]
    fn the_waveform_zooms_scrolls_and_resets() {
        let (mut core, registry) = setup(1);
        let span = core.editor.settings.waveform_span_ms;
        ex(&mut core, &registry, "2zoom_waveform 1 --seconds");
        ex(&mut core, &registry, "zoom_waveform -50 --centiseconds");
        assert_eq!(core.editor.settings.waveform_span_ms, span + 1500);
        ex(&mut core, &registry, "scroll_waveform 0.5");
        assert_eq!(
            core.editor.settings.waveform_scroll_offset_ms,
            span / 2 + 750
        );
        ex(&mut core, &registry, "reset_waveform_zoom");
        assert_eq!(core.editor.settings.waveform_span_ms, span);
        assert_eq!(core.editor.settings.waveform_scroll_offset_ms, 0);
        // the span has a floor
        ex(&mut core, &registry, "zoom_waveform -1000 --seconds");
        assert_eq!(core.editor.settings.waveform_span_ms, 100);
    }
}
