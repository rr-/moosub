//! Moving between, listing and fixing what problem checkers flag (see
//! [`crate::problems`]): `]p`/`[p`, `:lint` and `:fix`. Port of
//! `bubblesub2/commands/problem_commands.py`.
//!
//! Differences from Python:
//!
//! - `:lint` lists the problems in a popup, but the popup's own keys
//!   (`<enter>` to go to the line, `f` to apply the fix there) are not
//!   ported: no popup here handles keys of its own yet (the overlay is a
//!   plain list of rows, closed with a key). `:fix` and `gf` cover the
//!   fix; `]p` the going there.
//! - Problems come from the checkers registered on the editor's
//!   [`Problems`](crate::problems::Problems), which start with none.

use std::collections::HashMap;
use std::rc::Rc;

use crate::cmd::problems::text_jump::{Finder, Match, jump_in_text};
use crate::cmd::problems::{NO_PROBLEMS, line_problems, text_problems};
use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Edit, Handler, Motion, MotionCx, ParseArgs, Registry,
    Spec, no_args,
};
use crate::document::Document;
use crate::editor::{Editor, Overlay};
use crate::field_edit::FieldName;
use crate::problems::{Problem, apply_fixes};

/// How much of the text around a problem `:lint` shows, in characters.
const EXCERPT_RADIUS: usize = 18;

/// How often `:fix` runs over a line: a fix can uncover another
/// (`....` to `….` to `…`).
const FIX_ROUNDS: usize = 8;

fn describe(problems: &[Problem]) -> String {
    let first = &problems[0].message;
    match problems.len() {
        1 => first.to_string(),
        more => format!("{first} (+{} more)", more - 1),
    }
}

/// `problem_next` and `problem_previous`: the next (or previous) line
/// with a problem, wrapping around.
struct ProblemMotion {
    backward: bool,
}

impl ParseArgs for ProblemMotion {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Motion for ProblemMotion {
    fn target(
        &self,
        document: &Document,
        editor: &mut MotionCx<'_>,
        _: Option<u32>,
        (): (),
    ) -> Option<usize> {
        let found = line_problems(editor, document, 0..document.subs.count());
        let (Some(first), Some(last)) = (found.first(), found.last()) else {
            editor.flash(NO_PROBLEMS);
            return None;
        };
        let current = document.subs.current_sub().unwrap_or(0);
        let (index, problems) = if self.backward {
            found
                .iter()
                .rfind(|(index, _)| *index < current)
                .unwrap_or(last)
        } else {
            found
                .iter()
                .find(|(index, _)| *index > current)
                .unwrap_or(first)
        };
        editor.flash(describe(problems));
        Some(*index)
    }
}

/// What `]p` finds in the text being edited and in other lines.
struct Problematic;

fn matches(problems: &[Problem]) -> Vec<Match> {
    problems
        .iter()
        .map(|problem| Match {
            start: problem.start,
            message: Some(Rc::clone(&problem.message)),
        })
        .collect()
}

impl Finder for Problematic {
    fn in_text(&self, editor: &Editor, document: &Document, text: &str) -> Vec<Match> {
        matches(&text_problems(editor, document, text))
    }

    fn in_lines(
        &self,
        editor: &Editor,
        document: &Document,
        order: &[usize],
    ) -> HashMap<usize, Vec<Match>> {
        line_problems(editor, document, order.iter().copied())
            .into_iter()
            .map(|(index, problems)| (index, matches(&problems)))
            .collect()
    }
}

/// `]p` while editing text: the next problem in this line, then the
/// first in the next line that has one (wrapping around), cursor on it.
struct ProblemInText {
    backward: bool,
}

impl ParseArgs for ProblemInText {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Edit for ProblemInText {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        jump_in_text(
            cx,
            &Problematic,
            self.backward,
            NO_PROBLEMS,
            Some(FieldName::Text),
        )
    }
}

/// `text` around `problem`, `…` where it is cut, hand breaks as `⏎`.
fn excerpt(text: &str, problem: &Problem) -> String {
    let chars: Vec<char> = text.chars().collect();
    let start = text[..problem.start]
        .chars()
        .count()
        .saturating_sub(EXCERPT_RADIUS);
    let end = (text[..problem.end].chars().count() + EXCERPT_RADIUS).min(chars.len());
    let body: String = chars[start..end]
        .iter()
        .map(|&character| if character == '\n' { '⏎' } else { character })
        .collect();
    format!(
        "{}{body}{}",
        if start > 0 { "…" } else { "" },
        if end < chars.len() { "…" } else { "" }
    )
}

/// `:lint`: every problem in the document, one row each.
struct Lint;

impl ParseArgs for Lint {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Edit for Lint {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let Some(document) = document.map(|document| &*document) else {
            editor.flash("No active document");
            return Ok(());
        };
        let found = line_problems(editor, document, 0..document.subs.count());
        let mut rows: Vec<String> = found
            .iter()
            .flat_map(|(index, problems)| {
                let text = &document.subs.line(*index).text;
                problems.iter().map(move |problem| {
                    format!(
                        "{:>4}  {}{}  {}",
                        index + 1,
                        problem.message,
                        if problem.fix.is_some() { "  [fix]" } else { "" },
                        excerpt(text, problem)
                    )
                })
            })
            .collect();
        let title = format!("Problems ({})", rows.len());
        if rows.is_empty() {
            rows.push(NO_PROBLEMS.to_owned());
        }
        editor.enter_overlay_mode(Overlay::new(title, rows));
        Ok(())
    }
}

/// `:fix`: the checkers' safe fixes on the current line or selection.
struct Fix;

impl ParseArgs for Fix {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Edit for Fix {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        let (mut total, mut new_texts) = (0, Vec::new());
        for index in document.subs.target_indices() {
            let original = &document.subs.line(index).text;
            let mut text = original.clone();
            for _ in 0..FIX_ROUNDS {
                let found: Rc<[Problem]> = text_problems(editor, document, &text);
                let (fixed, applied) = apply_fixes(&text, found.iter());
                if applied == 0 {
                    break;
                }
                total += applied;
                text = fixed;
            }
            if text != *original {
                new_texts.push((index, text));
            }
        }
        if new_texts.is_empty() {
            editor.flash("nothing to fix");
            return Ok(());
        }
        editor.field_edit = None;
        let lines = new_texts.len();
        for (index, text) in new_texts {
            document.subs.line_mut(index).text = text;
        }
        cx.run("enter_mode", None, Argv::Strs(&["normal"]))?;
        let plural = |n: usize, many: &'static str| if n == 1 { "" } else { many };
        cx.editor_mut().flash(format!(
            "{total} fix{} on {lines} line{}",
            plural(total, "es"),
            plural(lines, "s")
        ));
        Ok(())
    }
}

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([
        (
            Spec::new("problem_next").describe("move to the next subtitle line with a problem"),
            Handler::motion(ProblemMotion { backward: false }),
        ),
        (
            Spec::new("problem_previous")
                .describe("move to the previous subtitle line with a problem"),
            Handler::motion(ProblemMotion { backward: true }),
        ),
        (
            Spec::new("problem_next_in_text")
                .describe("move the cursor to the next problem, on to the next lines"),
            Handler::edit(ProblemInText { backward: false }),
        ),
        (
            Spec::new("problem_previous_in_text")
                .describe("move the cursor to the previous problem, back to earlier lines"),
            Handler::edit(ProblemInText { backward: true }),
        ),
        (
            Spec::new("lint").describe("list every problem the checkers find"),
            Handler::edit(Lint),
        ),
        (
            Spec::new("fix")
                .takes_range()
                .describe("apply the problem checkers' safe fixes to the current line or selection (:%fix for all)"),
            Handler::edit(Fix),
        ),
    ])
}

// test_problems.py
#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::testing::{self, ex, texts};
    use crate::cmd::{CommandId, run};
    use crate::field_edit::FieldEdit;
    use crate::problems::{LineChecker, LineContext, TextChecker};
    use crate::session::Core;

    /// Flags `...`, fixed by `…`.
    struct Ellipsis;

    impl TextChecker for Ellipsis {
        fn check(&self, text: &str, _: &str, found: &mut Vec<Problem>) {
            for (start, _) in text.match_indices("...") {
                found.push(Problem::new(start, start + 3, "bad ellipsis").with_fix("…"));
            }
        }
    }

    fn machine(lines: &[&str]) -> (Core, Registry) {
        let (mut core, registry) = testing::setup(lines.len());
        let subs = &mut core.documents.active_mut().unwrap().document.subs;
        for (index, text) in lines.iter().enumerate() {
            subs.line_mut(index).text = (*text).to_owned();
        }
        subs.set_current(Some(0));
        core.editor
            .problems
            .borrow_mut()
            .register_text_checker("ellipsis", Rc::new(Ellipsis));
        (core, registry)
    }

    fn id(registry: &Registry, name: &str) -> CommandId {
        registry.resolve(name).unwrap()
    }

    fn go(core: &mut Core, registry: &Registry, name: &str) {
        run(core, registry, id(registry, name), None, Argv::Strs(&[])).unwrap();
    }

    fn current(core: &Core) -> usize {
        core.documents
            .active()
            .unwrap()
            .document
            .subs
            .current_sub()
            .unwrap()
    }

    fn edit_text(core: &mut Core) {
        let subs = &core.documents.active().unwrap().document.subs;
        let text = subs.line(0).text.clone();
        core.editor.field_edit = Some(FieldEdit::new(FieldName::Text, 0, text, 0));
    }

    fn cursor(core: &Core) -> usize {
        core.editor.field_edit.as_ref().unwrap().cursor()
    }

    #[test]
    fn the_grid_motion_moves_between_lines_with_problems_and_wraps() {
        let (mut core, registry) = machine(&["x a...", "ok", "b...", "ok"]);
        go(&mut core, &registry, "problem_next");
        assert_eq!(current(&core), 2);
        assert_eq!(core.editor.flash.as_deref(), Some("bad ellipsis"));
        go(&mut core, &registry, "problem_next");
        assert_eq!(current(&core), 0);
        go(&mut core, &registry, "problem_previous");
        assert_eq!(current(&core), 2);
    }

    #[test]
    fn no_problems_says_so() {
        let (mut core, registry) = machine(&["ok", "fine"]);
        go(&mut core, &registry, "problem_next");
        assert_eq!(current(&core), 0);
        assert_eq!(core.editor.flash.as_deref(), Some("no problems"));
    }

    #[test]
    fn a_line_with_several_problems_says_how_many_more() {
        let (mut core, registry) = machine(&["ok", "a... b..."]);
        go(&mut core, &registry, "problem_next");
        assert_eq!(core.editor.flash.as_deref(), Some("bad ellipsis (+1 more)"));
    }

    #[test]
    fn in_text_the_cursor_goes_to_the_problem() {
        let (mut core, registry) = machine(&["one... two..."]);
        edit_text(&mut core);
        go(&mut core, &registry, "problem_next_in_text");
        assert_eq!(cursor(&core), 3);
        go(&mut core, &registry, "problem_next_in_text");
        assert_eq!(cursor(&core), 10);
        go(&mut core, &registry, "problem_previous_in_text");
        assert_eq!(cursor(&core), 3);
    }

    #[test]
    fn fix_applies_safe_fixes_in_one_undo_step() {
        let (mut core, registry) = machine(&["a...", "b...", "dont"]);
        ex(&mut core, &registry, "%fix");
        assert_eq!(texts(&core), ["a…", "b…", "dont"]);
        assert_eq!(core.editor.flash.as_deref(), Some("2 fixes on 2 lines"));
        ex(&mut core, &registry, "undo");
        assert_eq!(texts(&core), ["a...", "b...", "dont"]);
    }

    #[test]
    fn fix_without_a_range_fixes_the_current_line() {
        let (mut core, registry) = machine(&["a...", "b..."]);
        ex(&mut core, &registry, "fix");
        assert_eq!(texts(&core), ["a…", "b..."]);
        ex(&mut core, &registry, "fix");
        assert_eq!(core.editor.flash.as_deref(), Some("nothing to fix"));
    }

    #[test]
    fn lint_lists_problems_with_their_lines_and_fixes() {
        let (mut core, registry) = machine(&["ok", "ok", "x... y"]);
        ex(&mut core, &registry, "lint");
        let overlay = core.editor.overlay.as_ref().unwrap();
        assert_eq!(overlay.title, "Problems (1)");
        assert!(overlay.rows[0].starts_with("   3  bad ellipsis  [fix]  x... y"));
    }

    /// Says how many scene cuts it was shown.
    struct CutCount;

    impl LineChecker for CutCount {
        fn check(&self, context: &LineContext<'_>, found: &mut Vec<Problem>) {
            let message = format!("{} cuts", context.scene_changes_ms.len());
            found.push(Problem::new(0, 1, message));
        }
    }

    #[test]
    fn lint_shows_the_checkers_the_videos_scene_cuts() {
        let (mut core, registry) = machine(&["ok"]);
        core.editor
            .problems
            .borrow_mut()
            .register_line_checker("cuts", Rc::new(CutCount));
        core.editor.media.set_scene_cuts(&[500, 900]);
        ex(&mut core, &registry, "lint");
        let rows = &core.editor.overlay.as_ref().unwrap().rows;
        assert!(rows.iter().any(|row| row.contains("2 cuts")), "{rows:?}");
    }

    #[test]
    fn lint_without_problems_has_an_empty_row() {
        let (mut core, registry) = machine(&["ok"]);
        ex(&mut core, &registry, "lint");
        let overlay = core.editor.overlay.as_ref().unwrap();
        assert_eq!(overlay.title, "Problems (0)");
        assert_eq!(overlay.rows, ["no problems"]);
    }

    #[test]
    fn an_excerpt_shows_the_surroundings_and_marks_the_cuts() {
        let text = format!("{}...{}\nz", "a".repeat(30), "b".repeat(30));
        let problem = Problem::new(30, 33, "m");
        let shown = excerpt(&text, &problem);
        assert!(shown.starts_with('…') && shown.ends_with('…'), "{shown}");
        assert_eq!(shown.chars().count(), 2 + 18 + 3 + 18);
        assert_eq!(excerpt("a\nb...", &Problem::new(3, 6, "m")), "a⏎b...");
    }
}
