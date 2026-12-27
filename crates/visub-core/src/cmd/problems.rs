//! Moving between, listing and fixing what problem checkers flag, and
//! the spelling commands: ports of `bubblesub2/commands/text_jump.py`,
//! `problem_commands.py` and `spell_commands.py`, one submodule each,
//! plus `spellcheck_next` and `spellcheck_previous` of
//! `grid_motions.py`, which are spelling's. Each says how it differs
//! from Python.

mod problem;
mod spell;
mod text_jump;

use std::rc::Rc;

use crate::cmd::{CommandError, Registry};
use crate::document::Document;
use crate::editor::Editor;
use crate::problems::{Environment, Problem, checking_language};

/// What to flash when nothing is flagged.
const NO_PROBLEMS: &str = "no problems";

/// Everything the checkers find in the `wanted` lines of `document`, by
/// index (see [`Problems::line_problems`](crate::problems::Problems)).
///
/// The checkers get the document's own styles and Script Info and no
/// video's scene cuts or frame times: the session doesn't keep them yet.
fn line_problems(
    editor: &Editor,
    document: &Document,
    wanted: impl Iterator<Item = usize> + Clone,
) -> Vec<(usize, Rc<[Problem]>)> {
    let language = checking_language(document);
    let environment = Environment::of(document, &language).at_version(editor.content_version);
    editor
        .problems
        .borrow_mut()
        .line_problems(document.subs.lines(), wanted, &environment)
}

/// What the text checkers find in `text` alone.
fn text_problems(editor: &Editor, document: &Document, text: &str) -> Rc<[Problem]> {
    editor
        .problems
        .borrow_mut()
        .text_problems(text, &checking_language(document))
}

/// Adds this module's commands to `registry`.
pub(crate) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    problem::register(registry)?;
    spell::register(registry)
}
