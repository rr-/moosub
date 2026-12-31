//! The spelling commands: changing the word lists for the word under the
//! cursor, `]s`/`[s` while editing, and the grid's `spellcheck_next` and
//! `spellcheck_previous`. With the spelling motions of the grid.
//!
//! Differences from Python: the checker is the editor's
//! [`SpellState`](crate::spellcheck::SpellState), made for the active
//! document when first needed; the inner word is found here, not by
//! `field_helpers.range_inner_word`, which is not ported yet.

use std::collections::HashMap;
use std::ops::Range;

use crate::cmd::ArgError;
use crate::cmd::problems::text_jump::{Finder, Match, jump_in_text};
use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Edit, Handler, Motion, MotionCx, ParseArgs, Registry,
    Spec, no_args,
};
use crate::document::Document;
use crate::document::languages::shows_neutral;
use crate::editor::{Editor, Overlay};
use crate::field_edit::FieldEdit;
use crate::spellcheck::{Scope, SpellChecker};

/// How a word is changed in a list.
#[derive(Clone, Copy)]
enum Verb {
    Add,
    MarkWrong,
    Remove,
}

impl Verb {
    fn done(self, word: &str) -> String {
        match self {
            Self::Add => format!("Added '{word}' as good"),
            Self::MarkWrong => format!("Marked '{word}' as wrong"),
            Self::Remove => format!("Forgot '{word}'"),
        }
    }
}

/// The class of a character for word motions: space, word, other.
fn class(character: char) -> u8 {
    if character.is_whitespace() {
        0
    } else if character.is_alphanumeric() || character == '_' {
        1
    } else {
        2
    }
}

/// The inner word at `cursor`: the run of same-class characters, and on
/// whitespace the word before, else the one after.
fn inner_word(buffer: &str, cursor: usize) -> Option<Range<usize>> {
    let characters: Vec<(usize, char)> = buffer.char_indices().collect();
    let mut at = characters.iter().rposition(|&(start, _)| start <= cursor)?;
    if class(characters[at].1) == 0 {
        at = characters[..at]
            .iter()
            .rposition(|&(_, character)| class(character) != 0)
            .or_else(|| {
                characters
                    .iter()
                    .position(|&(_, character)| class(character) != 0)
            })?;
    }
    let kind = class(characters[at].1);
    let first = characters[..at]
        .iter()
        .rposition(|&(_, character)| class(character) != kind)
        .map_or(0, |before| before + 1);
    let last = characters[at..]
        .iter()
        .position(|&(_, character)| class(character) != kind)
        .map_or(characters.len(), |after| at + after);
    let start = characters[first].0;
    let end = characters.get(last).map_or(buffer.len(), |&(end, _)| end);
    Some(start..end)
}

/// The inner word under the field editor's cursor.
fn word_under_cursor(edit: &FieldEdit) -> Option<String> {
    let range = inner_word(edit.buffer(), edit.cursor())?;
    Some(edit.buffer()[range].to_owned())
}

/// `spell_suggest`, vim's `z=`: a popup of the dictionary's suggestions
/// for the word under the cursor, `<enter>` putting the selected one in
/// its place (`spell_replace_word`).
#[derive(Default)]
struct Suggest;

command!(
    Suggest,
    AsEdit,
    "spell_suggest",
    "list spelling suggestions for the word under the cursor to replace it with"
);

impl ParseArgs for Suggest {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl Edit for Suggest {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        let Some(word) = editor.modal.field_edit.as_ref().and_then(word_under_cursor) else {
            editor.flash("No word under the cursor");
            return Ok(());
        };
        let mut spell = editor.services.spell.borrow_mut();
        let checker = spell.for_document(document);
        // the user asked: worth waiting for a dictionary still loading
        checker.wait_ready();
        let suggestions = checker.suggest(&word);
        drop(spell);
        if suggestions.is_empty() {
            editor.flash(format!("No suggestions for '{word}'"));
            return Ok(());
        }
        // a suggestion may have spaces: the rows have the mark column
        let rows = suggestions.iter().map(|word| format!("  {word}")).collect();
        let title = format!("Suggestions for '{word}'");
        editor.enter_overlay_mode(Overlay::new(title, rows).on_enter_row("spell_replace_word"));
        Ok(())
    }
}

/// `spell_replace_word TEXT`: closes the suggestions popup and puts
/// `TEXT` in place of the word under the cursor.
#[derive(Default)]
struct ReplaceWord;

command!(
    ReplaceWord,
    AsEdit,
    "spell_replace_word",
    "replace the word under the cursor (z='s choice)",
    hidden()
);

impl ParseArgs for ReplaceWord {
    type Args<'a> = &'a str;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<&'a str, ArgError> {
        match (argv.get(0), argv.len()) {
            (Some(text), 1) => Ok(text),
            _ => Err(ArgError::Invalid("expected the replacement".to_owned())),
        }
    }
}

impl Edit for ReplaceWord {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, text: &str) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        if editor.modal.overlay.is_some() {
            editor.exit_overlay_mode();
        }
        let Some(edit) = editor.modal.field_edit.as_mut() else {
            return Ok(());
        };
        let Some(range) = inner_word(edit.buffer(), edit.cursor()) else {
            return Ok(());
        };
        let start = range.start;
        edit.replace_range(range, text);
        edit.set_cursor(start);
        edit.commit(&mut document.subs);
        Ok(())
    }
}

/// A command changing a word list.
struct WordCommand {
    scope: Scope,
    verb: Verb,
}

impl ParseArgs for WordCommand {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl Edit for WordCommand {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        let Some(edit) = &editor.modal.field_edit else {
            return Ok(());
        };
        let Some(word) = word_under_cursor(edit) else {
            return Ok(());
        };
        let mut spell = editor.services.spell.borrow_mut();
        let checker = spell.for_document(document);
        let changed = match self.verb {
            Verb::Add => checker.add_word(&word, self.scope),
            Verb::MarkWrong => checker.mark_wrong(&word, self.scope),
            Verb::Remove => checker.remove_word(&word, self.scope),
        };
        drop(spell);
        match changed {
            Err(error) => editor.flash(format!("Cannot write the word list: {error}")),
            Ok(false) => editor.flash("Save the file first"),
            Ok(true) => editor.flash(format!("{} ({})", self.verb.done(&word), self.scope.name())),
        }
        Ok(())
    }
}

/// What `]s` finds: misspelled words, none in lines showing no language.
struct Misspelled;

fn matches(checker: &SpellChecker, text: &str) -> Vec<Match> {
    checker
        .find_misspellings(text)
        .into_iter()
        .map(|(start, _)| Match {
            start,
            message: None,
        })
        .collect()
}

impl Finder for Misspelled {
    /// Checks no line past the first with a misspelling.
    fn first_in(
        &self,
        editor: &Editor,
        document: &Document,
        order: &[usize],
    ) -> Option<(usize, Vec<Match>)> {
        let mut spell = editor.services.spell.borrow_mut();
        let checker = spell.for_document(document);
        order.iter().find_map(|&index| {
            let line = document.subs.line(index);
            // a neutral text is in no language to check it in
            if shows_neutral(line) {
                return None;
            }
            let found = matches(checker, &line.text);
            (!found.is_empty()).then_some((index, found))
        })
    }

    fn in_text(&self, editor: &Editor, document: &Document, text: &str) -> Vec<Match> {
        matches(
            editor.services.spell.borrow_mut().for_document(document),
            text,
        )
    }

    fn in_lines(
        &self,
        editor: &Editor,
        document: &Document,
        order: &[usize],
    ) -> HashMap<usize, Vec<Match>> {
        let mut spell = editor.services.spell.borrow_mut();
        let checker = spell.for_document(document);
        order
            .iter()
            .map(|&index| {
                let line = document.subs.line(index);
                // a neutral text is in no language to check it in
                let found = if shows_neutral(line) {
                    Vec::new()
                } else {
                    matches(checker, &line.text)
                };
                (index, found)
            })
            .collect()
    }
}

/// `]s` and `[s` while editing: the next misspelled word in this line,
/// then the first in the next line that has one (wrapping around), cursor
/// on it.
#[derive(Default)]
struct JumpMisspelled<const BACKWARD: bool>;

command!(
    JumpMisspelled<false>,
    AsEdit,
    "spell_next_misspelled",
    "move the cursor to the next misspelled word, on to the next lines"
);
command!(
    JumpMisspelled<true>,
    AsEdit,
    "spell_previous_misspelled",
    "move the cursor to the previous misspelled word, back to earlier lines"
);

impl<const BACKWARD: bool> ParseArgs for JumpMisspelled<BACKWARD> {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl<const BACKWARD: bool> Edit for JumpMisspelled<BACKWARD> {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let nothing = {
            let (document, editor, _) = cx.parts();
            let document = document.ok_or(CommandError::NoDocument)?;
            editor
                .services
                .spell
                .borrow_mut()
                .for_document(document)
                .nothing_found_message()
        };
        jump_in_text(cx, &Misspelled, BACKWARD, &nothing, None)
    }
}

/// `spellcheck_next` and `spellcheck_previous`: the next (or previous)
/// line with a misspelling, wrapping around.
#[derive(Default)]
struct SpellcheckMotion<const BACKWARD: bool>;

command!(
    SpellcheckMotion<false>,
    AsMotion,
    "spellcheck_next",
    "move to the next subtitle line with a misspelled word"
);
command!(
    SpellcheckMotion<true>,
    AsMotion,
    "spellcheck_previous",
    "move to the previous subtitle line with a misspelled word"
);

impl<const BACKWARD: bool> ParseArgs for SpellcheckMotion<BACKWARD> {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl<const BACKWARD: bool> Motion for SpellcheckMotion<BACKWARD> {
    fn target(
        &self,
        document: &Document,
        editor: &mut MotionCx<'_>,
        _: Option<u32>,
        (): (),
    ) -> Option<usize> {
        let count = document.subs.count();
        let current = document.subs.current_sub().unwrap_or(0);
        let order: Vec<usize> = (1..=count)
            .map(|offset| {
                if BACKWARD {
                    (current + count - offset % count) % count
                } else {
                    (current + offset) % count
                }
            })
            .collect();
        let target = Misspelled
            .first_in(editor, document, &order)
            .map(|(index, _)| index);
        let Some(target) = target else {
            let message = editor
                .services
                .spell
                .borrow_mut()
                .for_document(document)
                .nothing_found_message();
            editor.flash(message);
            return None;
        };
        if target == current {
            editor.flash("Search wrapped: only misspelling");
        } else {
            editor.clear_flash();
        }
        Some(target)
    }
}

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    let word = |name: &str, description: &str, scope, verb| {
        (
            Spec::new(name)
                .describe(description)
                .hidden()
                .requires_count(),
            Handler::edit(WordCommand { scope, verb }),
        )
    };
    registry.register_all([
        word(
            "spell_add_word",
            "always accept the word under the cursor in this project",
            Scope::Project,
            Verb::Add,
        ),
        word(
            "spell_add_word_global",
            "always accept the word under the cursor, in every project",
            Scope::Global,
            Verb::Add,
        ),
        word(
            "spell_mark_wrong",
            "always flag the word under the cursor in this project",
            Scope::Project,
            Verb::MarkWrong,
        ),
        word(
            "spell_mark_wrong_global",
            "always flag the word under the cursor, in every project",
            Scope::Global,
            Verb::MarkWrong,
        ),
        word(
            "spell_remove_word",
            "forget the word under the cursor in this project's lists",
            Scope::Project,
            Verb::Remove,
        ),
        word(
            "spell_remove_word_global",
            "forget the word under the cursor in the global lists",
            Scope::Global,
            Verb::Remove,
        ),
        word(
            "spell_ignore_word",
            "accept the word under the cursor until moosub quits",
            Scope::Session,
            Verb::Add,
        ),
    ])?;
    registry.add::<Suggest>()?;
    registry.add::<ReplaceWord>()?;
    registry.add::<JumpMisspelled<false>>()?;
    registry.add::<JumpMisspelled<true>>()?;
    registry.add::<SpellcheckMotion<false>>()?;
    registry.add::<SpellcheckMotion<true>>()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::cmd::testing::{self, ex};
    use crate::cmd::{CommandId, run};
    use crate::field_edit::{FieldEdit, FieldName};
    use crate::input::dispatch_key;
    use crate::session::Core;
    use crate::test_support::TempDir;

    /// `lines` in a document whose dictionary knows `hello` and `world`;
    /// the word lists are in `dir`.
    fn machine(dir: &TempDir, lines: &[&str]) -> (Core, Registry) {
        let (mut core, registry) = testing::setup(lines.len());
        let dicts = dir.path().join("dicts");
        fs::create_dir_all(&dicts).unwrap();
        fs::write(dicts.join("en_US.aff"), "SET UTF-8\n").unwrap();
        fs::write(dicts.join("en_US.dic"), "2\nhello\nworld\n").unwrap();
        let document = &mut core.documents.active_mut().unwrap().document;
        for (index, text) in lines.iter().enumerate() {
            document.subs.line_mut(index).text = (*text).to_owned();
        }
        document.subs.set_current(Some(0));
        {
            let mut spell = core.editor.services.spell.borrow_mut();
            spell.dictionary_dirs = vec![dicts];
            spell.global_dir = Some(dir.path().join("global"));
            spell.for_document(document).wait_ready();
        }
        (core, registry)
    }

    fn id(registry: &Registry, name: &str) -> CommandId {
        registry.resolve(name).unwrap()
    }

    fn go(core: &mut Core, registry: &Registry, name: &str) {
        run(core, registry, id(registry, name), None, Argv::Strs(&[])).unwrap();
    }

    fn edit_text(core: &mut Core, cursor: usize) {
        let subs = &core.documents.active().unwrap().document.subs;
        let text = subs.line(subs.current_sub().unwrap()).text.clone();
        core.editor.modal.field_edit = Some(FieldEdit::new(
            FieldName::Text,
            subs.current_sub().unwrap(),
            text,
            cursor,
        ));
    }

    fn cursor(core: &Core) -> usize {
        core.editor.modal.field_edit.as_ref().unwrap().cursor()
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

    #[test]
    fn the_inner_word_is_the_run_under_the_cursor() {
        for (buffer, cursor, word) in [
            ("wrooong text", 0, Some("wrooong")),
            ("wrooong text", 9, Some("text")),
            ("don't", 1, Some("don")),
            ("a  b", 2, Some("a")),
            ("  b", 0, Some("b")),
            ("a, b", 1, Some(",")),
            ("héllo wörld", 8, Some("wörld")),
            ("   ", 1, None),
            ("", 0, None),
        ] {
            let found = inner_word(buffer, cursor).map(|range| &buffer[range]);
            assert_eq!(found, word, "{buffer:?} at {cursor}");
        }
    }

    #[test]
    fn a_word_command_on_an_unsaved_document_flashes_and_changes_nothing() {
        let dir = TempDir::new();
        let (mut core, registry) = machine(&dir, &["wrooong text"]);
        edit_text(&mut core, 0);
        go(&mut core, &registry, "spell_add_word");
        assert_eq!(core.editor.flash.as_deref(), Some("Save the file first"));
        let spell = core.editor.services.spell.borrow();
        assert!(spell.get().unwrap().project_path().is_none());
    }

    #[test]
    fn a_global_word_is_accepted_and_forgotten_again() {
        let dir = TempDir::new();
        let (mut core, registry) = machine(&dir, &["wrooong text"]);
        edit_text(&mut core, 3);
        go(&mut core, &registry, "spell_add_word_global");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Added 'wrooong' as good (global)")
        );
        let flagged = |core: &Core| {
            core.editor
                .services
                .spell
                .borrow()
                .get()
                .unwrap()
                .find_misspellings("wrooong")
                .len()
        };
        assert_eq!(flagged(&core), 0);
        go(&mut core, &registry, "spell_remove_word_global");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Forgot 'wrooong' (global)")
        );
        assert_eq!(flagged(&core), 1);
        go(&mut core, &registry, "spell_mark_wrong_global");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Marked 'wrooong' as wrong (global)")
        );
    }

    #[test]
    fn an_ignored_word_is_accepted_without_a_file() {
        let dir = TempDir::new();
        let (mut core, registry) = machine(&dir, &["wrooong text"]);
        edit_text(&mut core, 0);
        go(&mut core, &registry, "spell_ignore_word");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Added 'wrooong' as good (this session)")
        );
        let spell = core.editor.services.spell.borrow();
        assert!(spell.get().unwrap().find_misspellings("wrooong").is_empty());
    }

    #[test]
    fn a_suggestion_picked_replaces_the_word() {
        let dir = TempDir::new();
        let (mut core, registry) = machine(&dir, &["hello wurld!"]);
        edit_text(&mut core, 8);
        go(&mut core, &registry, "spell_suggest");
        let overlay = core.editor.modal.overlay.as_ref().unwrap();
        assert_eq!(overlay.title, "Suggestions for 'wurld'");
        assert_eq!(overlay.rows.first().map(String::as_str), Some("  world"));
        dispatch_key(&mut core, &registry, "<enter>").unwrap();
        assert!(core.editor.modal.overlay.is_none());
        assert_eq!(
            core.editor.modal.field_edit.as_ref().unwrap().buffer(),
            "hello world!"
        );
        let subs = &core.documents.active().unwrap().document.subs;
        assert_eq!(subs.line(0).text, "hello world!");
    }

    #[test]
    fn a_word_without_suggestions_says_so() {
        let dir = TempDir::new();
        let (mut core, registry) = machine(&dir, &["qqqqqqqqqqqq"]);
        edit_text(&mut core, 0);
        go(&mut core, &registry, "spell_suggest");
        assert!(core.editor.modal.overlay.is_none());
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("No suggestions for 'qqqqqqqqqqqq'")
        );
    }

    #[test]
    fn a_saved_document_keeps_its_project_words_beside_it() {
        let dir = TempDir::new();
        let (mut core, registry) = machine(&dir, &["wrooong text"]);
        let saved = dir.path().join("sub.bsub");
        core.documents.active_mut().unwrap().document.source_path = Some(saved);
        edit_text(&mut core, 0);
        go(&mut core, &registry, "spell_add_word");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Added 'wrooong' as good (project)")
        );
        let spell = core.editor.services.spell.borrow();
        let path = spell.get().unwrap().project_path().unwrap();
        assert!(fs::read_to_string(path).unwrap().contains("wrooong"));
    }

    #[test]
    fn next_misspelled_moves_to_the_next_bad_word_in_the_line() {
        let dir = TempDir::new();
        let (mut core, registry) = machine(&dir, &["hello wrooong hello baaad"]);
        edit_text(&mut core, 0);
        go(&mut core, &registry, "spell_next_misspelled");
        assert_eq!(cursor(&core), "hello ".len());
        go(&mut core, &registry, "spell_next_misspelled");
        assert_eq!(cursor(&core), "hello wrooong hello ".len());
        go(&mut core, &registry, "spell_previous_misspelled");
        assert_eq!(cursor(&core), "hello ".len());
    }

    #[test]
    fn the_first_line_with_a_misspelling_is_the_one_found() {
        let dir = TempDir::new();
        let (core, _) = machine(&dir, &["hello", "wrooong", "baaad", "world"]);
        let (index, found) = Misspelled
            .first_in(
                &core.editor,
                &core.documents.active().unwrap().document,
                &[0, 1, 2, 3],
            )
            .unwrap();
        assert_eq!((index, found.len()), (1, 1));
    }

    #[test]
    fn misspellings_are_followed_on_to_later_lines_and_wrap() {
        let dir = TempDir::new();
        let (mut core, registry) = machine(&dir, &["hello wrooong", "0", "world baaad", "1"]);
        edit_text(&mut core, 0);
        go(&mut core, &registry, "spell_next_misspelled");
        go(&mut core, &registry, "spell_next_misspelled");
        assert_eq!((current(&core), cursor(&core)), (2, "world ".len()));
        go(&mut core, &registry, "spell_next_misspelled");
        assert_eq!((current(&core), cursor(&core)), (0, "hello ".len()));
        go(&mut core, &registry, "spell_previous_misspelled");
        assert_eq!((current(&core), cursor(&core)), (2, "world ".len()));
    }

    #[test]
    fn the_only_misspelling_wraps_to_itself() {
        let dir = TempDir::new();
        let (mut core, registry) = machine(&dir, &["wrooong hello", "hello", "world"]);
        edit_text(&mut core, 8);
        go(&mut core, &registry, "spell_next_misspelled");
        assert_eq!((current(&core), cursor(&core)), (0, 0));
        assert_eq!(core.editor.flash.as_deref(), Some("Search wrapped"));
    }

    #[test]
    fn with_nothing_misspelled_it_says_so() {
        let dir = TempDir::new();
        let (mut core, registry) = machine(&dir, &["hello", "world", "hello"]);
        edit_text(&mut core, 0);
        go(&mut core, &registry, "spell_next_misspelled");
        let message = core
            .editor
            .services
            .spell
            .borrow()
            .get()
            .unwrap()
            .nothing_found_message();
        assert_eq!(core.editor.flash.as_deref(), Some(message.as_str()));
        assert_eq!(cursor(&core), 0);
    }

    #[test]
    fn the_grid_motions_find_the_misspelled_lines() {
        let dir = TempDir::new();
        let (mut core, registry) = machine(&dir, &["hello", "wrooong", "hello", "baaad"]);
        go(&mut core, &registry, "spellcheck_next");
        assert_eq!(current(&core), 1);
        go(&mut core, &registry, "spellcheck_next");
        assert_eq!(current(&core), 3);
        go(&mut core, &registry, "spellcheck_next");
        assert_eq!(current(&core), 1);
        go(&mut core, &registry, "spellcheck_previous");
        assert_eq!(current(&core), 3);
    }

    #[test]
    fn the_only_misspelled_line_says_it_wrapped() {
        let dir = TempDir::new();
        let (mut core, registry) = machine(&dir, &["hello", "wrooong", "hello"]);
        ex(&mut core, &registry, "2");
        go(&mut core, &registry, "spellcheck_next");
        assert_eq!(current(&core), 1);
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Search wrapped: only misspelling")
        );
    }
}
