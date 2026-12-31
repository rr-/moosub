//! `gq` and `gw`: break the text of a subtitle into rows again, as the
//! autobreak setting would at export, with the editor's measurer. vim
//! formats lines to `textwidth`; a subtitle is its line, and the room
//! it has is its style's.

use std::ops::Range;

use crate::autobreak::SOFT_BREAK;
use crate::cmd::ArgError;
use crate::cmd::field::commit_to;
use crate::cmd::field_base::enter_normal;
use crate::cmd::field_base::spec;
use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Edit, FieldOperator, Handler, ParseArgs, Registry, Spec,
};
use crate::field_edit::{FieldEdit, FieldName};
use crate::includes::IncludeCache;
use crate::state::VimMode;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<FormatLine>()?;
    Ok(())
}

pub(super) fn all() -> [(Spec, Handler); 2] {
    [
        (
            spec(
                "field_format",
                "break the rows of the subtitles a motion covers again to fit, \
                 the cursor going to the last",
            ),
            Handler::field_operator(Format { keep: false }),
        ),
        (
            spec(
                "field_format_keep",
                "break the rows of the subtitles a motion covers again to fit, \
                 the cursor staying put",
            ),
            Handler::field_operator(Format { keep: true }),
        ),
    ]
}

/// `gq` and `gw`, whatever the range: the subtitle's rows are the unit.
struct Format {
    keep: bool,
}

impl ParseArgs for Format {
    type Args<'a> = ();

    fn parse(&self, _: Argv<'_>) -> Result<(), ArgError> {
        Ok(())
    }
}

impl FieldOperator for Format {
    fn run(&self, cx: &mut Cx<'_>, _: Range<usize>, _: Option<u32>, (): ()) -> CommandResult {
        let Some(edit) = cx.editor().modal.field_edit.as_ref() else {
            return Ok(());
        };
        let at = edit.subtitle_index;
        format_subtitles(cx, at, at, self.keep)
    }

    fn run_lines(&self, cx: &mut Cx<'_>, first: usize, last: usize, (): ()) -> CommandResult {
        format_subtitles(cx, first, last, self.keep)
    }
}

/// `gqq`, `gqgq`, `gww`, `gwgw`: the current subtitle and `count - 1`
/// below it.
#[derive(Default)]
struct FormatLine;

command!(
    FormatLine,
    AsEdit,
    "field_format_line",
    "break the rows of the current subtitle (and count-1 below it) again to fit",
    hidden,
    requires_count
);

impl ParseArgs for FormatLine {
    /// Whether the cursor stays put (`--keep`).
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        match (argv.get(0), argv.len()) {
            (None, 0) => Ok(false),
            (Some("--keep"), 1) => Ok(true),
            _ => Err(ArgError::Invalid("expected --keep or nothing".to_owned())),
        }
    }
}

impl Edit for FormatLine {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, keep: bool) -> CommandResult {
        let Some(edit) = cx.editor().modal.field_edit.as_ref() else {
            return Ok(());
        };
        let first = edit.subtitle_index;
        let below = usize::try_from(count.unwrap_or(1).max(1) - 1).unwrap_or(usize::MAX);
        format_subtitles(cx, first, first.saturating_add(below), keep)
    }
}

/// `text` with each run of whitespace outside override tags one space and
/// none at either end; what is between `{` and `}` is left as typed (a
/// `{` with no `}` after it is text).
fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '{'
            && let Some(close) = rest.find('}')
        {
            if space && !out.is_empty() {
                out.push(' ');
            }
            space = false;
            out.push_str(&rest[..=close]);
            rest = &rest[close + 1..];
            continue;
        }
        if c.is_whitespace() {
            space = true;
        } else {
            if space && !out.is_empty() {
                out.push(' ');
            }
            space = false;
            out.push(c);
        }
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Breaks the text of subtitles `first..=last` (clamped) again: their
/// hand breaks go, then the room they have decides the rows.
fn format_subtitles(cx: &mut Cx<'_>, first: usize, last: usize, keep: bool) -> CommandResult {
    let field = cx.editor().modal.normal_field;
    let cursor = cx
        .editor()
        .modal
        .field_edit
        .as_ref()
        .map_or(0, FieldEdit::cursor);
    commit_to(cx, VimMode::TextNormal)?;
    if field != FieldName::Text {
        cx.editor_mut().flash("only the text can be formatted");
        return Ok(());
    }
    let (document, editor, _) = cx.parts();
    let document = document.ok_or(CommandError::NoDocument)?;
    if document.subs.is_empty() {
        return Ok(());
    }
    let last = last.min(document.subs.count() - 1);
    let first = first.min(last);
    let lines: Vec<_> = (first..=last)
        .map(|index| {
            let mut line = document.subs.line(index).duplicate();
            line.text = collapse_whitespace(&line.text);
            line
        })
        .collect();
    let Some(broken) =
        editor
            .services
            .measurer
            .soft_break_lines(document, &mut IncludeCache::new(), &lines)
    else {
        editor.flash("no measurer to fit the text with");
        return Ok(());
    };
    let mut last_row = 0;
    for (index, (line, broken)) in (first..=last).zip(lines.iter().zip(broken)) {
        let text = broken.map_or_else(|| line.text.clone(), |text| text.replace(SOFT_BREAK, "\n"));
        if document.subs.line(index).text != text {
            document.subs.line_mut(index).text.clone_from(&text);
        }
        last_row = text.rfind('\n').map_or(0, |at| at + 1);
    }
    let landed = if keep { first.min(last) } else { last };
    document.subs.set_current(Some(landed));
    enter_normal(cx, true);
    if let Some(edit) = cx.editor_mut().modal.field_edit.as_mut() {
        let at = if keep { cursor } else { last_row };
        let at = at.min(edit.buffer().len());
        edit.set_cursor(at);
        edit.clamp_cursor_for_normal_mode();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::collapse_whitespace;

    #[test]
    fn whitespace_collapses_outside_override_tags_only() {
        let cases = [
            (
                "  a 
 b	 c  ",
                "a b c",
            ),
            (r"{\fn Arial  Bold}a  b", r"{\fn Arial  Bold}a b"),
            (r"a   {\i1}  b {\fn  X} ", r"a {\i1} b {\fn  X}"),
            ("a {open  b", "a {open b"),
            ("", ""),
        ];
        for (text, expected) in cases {
            assert_eq!(collapse_whitespace(text), expected, "{text:?}");
        }
    }
}
