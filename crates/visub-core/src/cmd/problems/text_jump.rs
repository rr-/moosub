//! Jumping the text cursor to the next (or previous) match of something,
//! on through the other lines: `]p` for problems, `]s` for misspellings.
//! Port of `bubblesub2/commands/text_jump.py`.
//!
//! Differences from Python: the matches are found first, from shared
//! borrows, and the jump made after, so the finders can use the editor's
//! caches; a match's start is a byte offset. Python sets
//! `editor.normal_field` and calls `sync_merged_edit` to open the edit on
//! the other line; here that is [`open_on_line`].

use std::collections::HashMap;
use std::rc::Rc;

use crate::cmd::field_base::open_on_line;
use crate::cmd::{CommandError, CommandResult, Cx};
use crate::document::Document;
use crate::editor::Editor;
use crate::field_edit::FieldName;

/// A match: where it starts in the text, and what to flash for it.
pub(super) struct Match {
    pub(super) start: usize,
    pub(super) message: Option<Rc<str>>,
}

/// What to look for, in the text being edited and in other lines.
pub(super) trait Finder {
    /// The matches in `text`, by position.
    fn in_text(&self, editor: &Editor, document: &Document, text: &str) -> Vec<Match>;

    /// The matches of the lines `order` names, by index; lines without
    /// any may be left out.
    fn in_lines(
        &self,
        editor: &Editor,
        document: &Document,
        order: &[usize],
    ) -> HashMap<usize, Vec<Match>>;

    /// The first of the lines `order` names that has matches, and them.
    /// Finders that can stop early do.
    fn first_in(
        &self,
        editor: &Editor,
        document: &Document,
        order: &[usize],
    ) -> Option<(usize, Vec<Match>)> {
        let mut found = self.in_lines(editor, document, order);
        order.iter().find_map(|&index| {
            let matches = found.remove(&index)?;
            (!matches.is_empty()).then_some((index, matches))
        })
    }
}

/// Where a jump lands.
enum Landing {
    /// Another match in the text being edited.
    Here {
        cursor: usize,
        message: Option<Rc<str>>,
    },
    /// A match on a line: this one again (`wrapped` round) or another.
    Line {
        index: usize,
        cursor: usize,
        message: Option<Rc<str>>,
        wrapped: bool,
    },
    Nothing,
}

/// Where the cursor may be in `buffer` and still be on a character.
fn last_character(buffer: &str) -> usize {
    buffer.char_indices().next_back().map_or(0, |(at, _)| at)
}

/// Finds where to jump, changing nothing.
fn find(
    editor: &Editor,
    document: &Document,
    finder: &dyn Finder,
    backward: bool,
    field: FieldName,
) -> Landing {
    let subs = &document.subs;
    let edit = editor.modal.field_edit.as_ref();
    if let Some(edit) = edit.filter(|edit| edit.field == field) {
        let matches = finder.in_text(editor, document, edit.buffer());
        let cursor = edit.cursor();
        let pick = if backward {
            matches.into_iter().rfind(|found| found.start < cursor)
        } else {
            matches.into_iter().find(|found| found.start > cursor)
        };
        if let Some(found) = pick {
            return Landing::Here {
                cursor: found.start.min(last_character(edit.buffer())),
                message: found.message,
            };
        }
    }
    let current = subs.current_sub().unwrap_or(0);
    let count = subs.count();
    let order: Vec<usize> = (1..=count)
        .map(|offset| {
            if backward {
                (current + count - offset % count) % count
            } else {
                (current + offset) % count
            }
        })
        .collect();
    if let Some((index, matches)) = finder.first_in(editor, document, &order) {
        let pick = if backward {
            matches.into_iter().next_back()
        } else {
            matches.into_iter().next()
        };
        if let Some(Match { start, message }) = pick {
            return Landing::Line {
                index,
                cursor: start,
                message,
                wrapped: index == current,
            };
        }
    }
    Landing::Nothing
}

/// The next match after the cursor in the text being edited, then the
/// first in the next line that has one (wrapping around to this line's),
/// cursor on it. Matches are in `field` (`None`: the one being edited,
/// the text when none is).
pub(super) fn jump_in_text(
    cx: &mut Cx<'_>,
    finder: &dyn Finder,
    backward: bool,
    nothing_found: &str,
    field: Option<FieldName>,
) -> CommandResult {
    let landing = {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        if document.subs.is_empty() {
            return Ok(());
        }
        let field = field
            .or_else(|| editor.modal.field_edit.as_ref().map(|edit| edit.field))
            .unwrap_or(FieldName::Text);
        (find(editor, document, finder, backward, field), field)
    };
    let (landing, field) = landing;
    match landing {
        Landing::Here { cursor, message } => {
            let editor = cx.editor_mut();
            if let Some(edit) = &mut editor.modal.field_edit {
                edit.set_cursor(cursor);
            }
            flash(editor, message);
        }
        Landing::Line {
            index,
            cursor,
            message,
            wrapped,
        } => {
            let in_place = wrapped
                && cx
                    .editor()
                    .modal
                    .field_edit
                    .as_ref()
                    .is_some_and(|edit| edit.field == field);
            if !in_place {
                open_on_line(cx, index, field)?;
            }
            let editor = cx.editor_mut();
            if let Some(edit) = &mut editor.modal.field_edit {
                edit.set_cursor(cursor.min(last_character(edit.buffer())));
            }
            let message = if wrapped && message.is_none() {
                Some(Rc::from("Search wrapped"))
            } else {
                message
            };
            flash(editor, message);
        }
        Landing::Nothing => cx.editor_mut().flash(nothing_found),
    }
    Ok(())
}

/// Python's `flash_message(None)` clears the message.
fn flash(editor: &mut Editor, message: Option<Rc<str>>) {
    match message {
        Some(message) => editor.flash(&*message),
        None => editor.clear_flash(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::testing;
    use crate::cmd::{ArgError, Argv, Edit, Handler, ParseArgs, Spec, no_args, run};

    /// A match far past the end of every line but the one being edited.
    struct PastTheEnd;

    impl Finder for PastTheEnd {
        fn in_text(&self, _: &Editor, _: &Document, _: &str) -> Vec<Match> {
            Vec::new()
        }

        fn in_lines(
            &self,
            _: &Editor,
            _: &Document,
            order: &[usize],
        ) -> HashMap<usize, Vec<Match>> {
            order
                .iter()
                .map(|&index| {
                    (
                        index,
                        vec![Match {
                            start: 99,
                            message: None,
                        }],
                    )
                })
                .collect()
        }
    }

    struct Jump;

    impl ParseArgs for Jump {
        type Args<'a> = ();

        fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
            no_args(argv)
        }
    }

    impl Edit for Jump {
        fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
            jump_in_text(cx, &PastTheEnd, false, "nothing", None)
        }
    }

    #[test]
    fn a_match_past_the_end_of_another_line_leaves_the_cursor_on_a_character() {
        let (mut core, mut registry) = testing::setup(2);
        registry
            .register(Spec::new("jump_past"), Handler::edit(Jump))
            .unwrap();
        let id = registry.resolve("jump_past").unwrap();
        run(&mut core, &registry, id, None, Argv::Strs(&[])).unwrap();
        let edit = core.editor.modal.field_edit.as_ref().unwrap();
        assert_eq!(edit.cursor(), last_character(edit.buffer()));
    }
}
