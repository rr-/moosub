//! The command line's own commands.
//!
//! `cmdline_paste` (`<c-v>`) pastes a register's text (the unnamed one,
//! or the one typed before the key).
//!
//! `cmdline_complete` (`<tab>`) completes a command whose words are a
//! path ([`ArgCompletion`]) from the disk, as vim's `:e` does: the entries of
//! the typed directory, a directory ending in `/`, `~` standing for the
//! home directory, dotfiles only once a `.` is typed, and a space
//! escaped with a backslash so the path stays one word.

use std::borrow::Cow;
use std::fs;
use std::path::Path;

use crate::cmd::ArgError;
use crate::cmd::grid_motion::star_word;
use crate::cmd::util::expand_home;
use crate::cmd::{
    self, ArgCompletion, Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry,
    Spec, Top, TopLevel, ex, no_args,
};
use crate::command_line::{CURSOR_WORD, CommandLineState, SEARCH_PROMPTS};
use crate::registers::RegisterName;

/// The commands that edit the command line's own text
/// (`command_line_edit_commands.py`).
#[derive(Clone, Copy)]
pub(super) enum CmdlineEdit {
    Cancel,
    MoveLeft,
    MoveRight,
    MoveHome,
    MoveEnd,
    DeleteBackward,
    DeleteForward,
    MoveWordLeft,
    MoveWordRight,
    DeletePreviousWord,
    DeleteToStart,
    HistoryPrevious,
    HistoryNext,
    HistoryPreviousAny,
    HistoryNextAny,
}

impl CmdlineEdit {
    pub(super) const ALL: [(Self, &'static str, &'static str); 15] = [
        (
            Self::Cancel,
            "cmdline_cancel",
            "cancel the command line and return to the previous mode",
        ),
        (
            Self::MoveLeft,
            "cmdline_move_left",
            "move the command line cursor left",
        ),
        (
            Self::MoveRight,
            "cmdline_move_right",
            "move the command line cursor right",
        ),
        (
            Self::MoveHome,
            "cmdline_move_home",
            "move the command line cursor to the start",
        ),
        (
            Self::MoveEnd,
            "cmdline_move_end",
            "move the command line cursor to the end",
        ),
        (
            Self::DeleteBackward,
            "cmdline_delete_backward",
            "delete the character before the cursor",
        ),
        (
            Self::DeleteForward,
            "cmdline_delete_forward",
            "delete the character under the cursor",
        ),
        (
            Self::MoveWordLeft,
            "cmdline_move_word_left",
            "move the cursor one word left",
        ),
        (
            Self::MoveWordRight,
            "cmdline_move_word_right",
            "move the cursor one word right",
        ),
        (
            Self::DeletePreviousWord,
            "cmdline_delete_previous_word",
            "delete the word before the cursor",
        ),
        (
            Self::DeleteToStart,
            "cmdline_delete_to_start",
            "delete from the cursor to the start of the line",
        ),
        (
            Self::HistoryPrevious,
            "cmdline_history_previous",
            "recall the previous command line history entry",
        ),
        (
            Self::HistoryNext,
            "cmdline_history_next",
            "recall the next command line history entry",
        ),
        (
            Self::HistoryPreviousAny,
            "cmdline_history_previous_any",
            "recall the previous history entry, whatever has been typed",
        ),
        (
            Self::HistoryNextAny,
            "cmdline_history_next_any",
            "recall the next history entry, whatever has been typed",
        ),
    ];
}

impl CmdlineEdit {
    /// One edit of the line's text; the others do nothing here.
    fn edit(self, line: &mut CommandLineState) {
        match self {
            Self::MoveLeft => line.move_left(),
            Self::MoveRight => line.move_right(),
            Self::MoveHome => line.move_home(),
            Self::MoveEnd => line.move_end(),
            Self::DeleteBackward => line.delete_backward(),
            Self::DeleteForward => line.delete_forward(),
            Self::MoveWordLeft => line.move_word_left(),
            Self::MoveWordRight => line.move_word_right(),
            Self::DeletePreviousWord => line.delete_previous_word(),
            Self::DeleteToStart => line.delete_to_start(),
            Self::Cancel
            | Self::HistoryPrevious
            | Self::HistoryNext
            | Self::HistoryPreviousAny
            | Self::HistoryNextAny => {}
        }
    }
}

impl ParseArgs for CmdlineEdit {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl Edit for CmdlineEdit {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, (): ()) -> CommandResult {
        let editor = cx.editor_mut();
        let times = count.unwrap_or(1);
        match self {
            Self::Cancel => {
                editor.leave_command_line();
            }
            Self::HistoryPrevious | Self::HistoryNext => {
                for _ in 0..times {
                    editor.step_history(matches!(self, Self::HistoryPrevious));
                }
            }
            Self::HistoryPreviousAny | Self::HistoryNextAny => {
                for _ in 0..times {
                    editor.step_history_by(matches!(self, Self::HistoryPreviousAny), false);
                }
            }
            Self::MoveHome | Self::MoveEnd | Self::DeleteToStart => {
                if let Some(line) = editor.modal.command_line.as_mut() {
                    self.edit(line);
                }
            }
            _ => {
                if let Some(line) = editor.modal.command_line.as_mut() {
                    for _ in 0..times {
                        self.edit(line);
                    }
                }
            }
        }
        Ok(())
    }
}

/// Completes the word at the command line's cursor: ex command names
/// first, then what the named command offers for its words.
#[derive(Default)]
pub(super) struct CmdlineComplete;

command!(
    CmdlineComplete,
    AsEdit,
    "cmdline_complete",
    "complete the command line's current word",
    hidden
);

no_args!(CmdlineComplete);

impl Edit for CmdlineComplete {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        complete(cx, false);
        Ok(())
    }
}

/// `<s-tab>`: [`CmdlineComplete`] the other way round, the last match
/// first.
#[derive(Default)]
pub(super) struct CmdlineCompleteBackward;

command!(
    CmdlineCompleteBackward,
    AsEdit,
    "cmdline_complete_backward",
    "complete the command line's current word, cycling backward",
    hidden
);

no_args!(CmdlineCompleteBackward);

impl Edit for CmdlineCompleteBackward {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        complete(cx, true);
        Ok(())
    }
}

fn complete(cx: &mut Cx<'_>, backward: bool) {
    {
        let (document, editor, registry) = cx.parts();
        let languages = document
            .as_deref()
            .map_or_else(Vec::new, |document| document.languages.clone());
        let document_dir = document
            .and_then(|document| document.source_path.as_deref())
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        // out of the editor for the while, so the candidates can read it
        // a search completes nothing
        let Some(mut line) = editor.modal.command_line.take_if(|line| !line.is_search()) else {
            return;
        };
        let command_names = || {
            registry
                .ex_names()
                .into_iter()
                .map(|name| Cow::Owned(name.to_owned()))
                .collect()
        };
        line.complete(backward, |command, prefix| {
            let Some(name) = command else {
                return command_names();
            };
            let Ok(id) = registry.resolve_ex(name) else {
                return Vec::new();
            };
            let entry = registry.entry(id);
            let cwd = || std::env::current_dir().unwrap_or_default();
            match entry.spec.completion {
                ArgCompletion::None => entry.handler.arg_candidates(editor),
                ArgCompletion::FromCwd => path_candidates(prefix, &cwd()),
                ArgCompletion::FromDocument => {
                    path_candidates(prefix, &document_dir.clone().unwrap_or_else(cwd))
                }
                ArgCompletion::CommandName => command_names(),
                ArgCompletion::Languages => languages
                    .iter()
                    .cloned()
                    .map(Cow::Owned)
                    .chain(entry.handler.arg_candidates(editor))
                    .collect(),
            }
        });
        editor.modal.command_line = Some(line);
    }
}

/// The paths `prefix` (a path as typed, spaces escaped) completes to:
/// the entries of its directory, relative to `base`, whose names start
/// with what follows its last `/`, sorted, directories with a `/` after.
fn path_candidates(prefix: &str, base: &Path) -> Vec<Cow<'static, str>> {
    let typed = unescape(prefix);
    if typed == "~" {
        return vec![Cow::Borrowed("~/")];
    }
    let (dir, start) = typed
        .rsplit_once('/')
        .map_or(("", typed.as_str()), |(dir, start)| {
            (&typed[..=dir.len()], start)
        });
    let listed = if dir.is_empty() {
        base.to_path_buf()
    } else {
        base.join(expand_home(dir))
    };
    let Ok(entries) = fs::read_dir(&listed) else {
        return Vec::new();
    };
    let mut found: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let hidden = name.starts_with('.') && !start.starts_with('.');
            if hidden || !name.starts_with(start) {
                return None;
            }
            // a link to a directory counts as one
            let slash = if entry.path().is_dir() { "/" } else { "" };
            Some(format!("{dir}{name}{slash}"))
        })
        .collect();
    found.sort_unstable();
    found
        .into_iter()
        .map(|path| Cow::Owned(escape(&path)))
        .collect()
}

/// A path as one command-line word: spaces, quotes and backslashes
/// escaped, as [`ex::split_words`] reads them back.
fn escape(path: &str) -> String {
    let mut word = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_whitespace() || matches!(c, '\\' | '\'' | '"') {
            word.push('\\');
        }
        word.push(c);
    }
    word
}

/// The path a word spells: [`escape`] undone.
fn unescape(word: &str) -> String {
    let mut path = String::with_capacity(word.len());
    let mut chars = word.chars();
    while let Some(c) = chars.next() {
        path.push(if c == '\\' {
            chars.next().unwrap_or(c)
        } else {
            c
        });
    }
    path
}

/// `<c-v>` on the command line: pastes the register's text.
#[derive(Default)]
pub(super) struct CmdlinePaste;

command!(
    CmdlinePaste,
    AsEdit,
    "cmdline_paste",
    "paste the clipboard into the command line",
    hidden
);

no_args!(CmdlinePaste);

impl Edit for CmdlinePaste {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let editor = cx.editor_mut();
        let text = editor.register_content().text().to_owned();
        let Some(line) = editor.modal.command_line.as_mut() else {
            return Ok(());
        };
        line.insert_text(&text);
        Ok(())
    }
}

/// `<c-r>{reg}` on the command line (after `await_char`): the register's
/// text, as typed (a linewise one without its newline). `<c-r><c-w>`
/// takes the word under the field's cursor, as `*` picks it.
#[derive(Default)]
pub(super) struct CmdlineRegister;

command!(
    CmdlineRegister,
    AsEdit,
    "cmdline_register",
    "type a register's text, or <c-w> the word under the cursor, into the command line",
    hidden
);

impl ParseArgs for CmdlineRegister {
    type Args<'a> = Option<RegisterName>;

    fn parse(&self, argv: Argv<'_>) -> Result<Option<RegisterName>, ArgError> {
        match (argv.get(0), argv.len()) {
            (Some(CURSOR_WORD), 1) => Ok(None),
            (Some(word), 1) => RegisterName::parse(word)
                .map(Some)
                .ok_or_else(|| ArgError::Invalid(format!("no register {word}"))),
            _ => Err(ArgError::Invalid("expected a register's name".to_owned())),
        }
    }
}

impl Edit for CmdlineRegister {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, name: Option<RegisterName>) -> CommandResult {
        let editor = cx.editor_mut();
        let text = match name {
            Some(name) => editor
                .registers
                .get(name)
                .text()
                .trim_end_matches('\n')
                .replace('\n', " "),
            None => editor
                .modal
                .field_edit
                .as_ref()
                .and_then(|edit| {
                    let word = star_word(edit.buffer(), edit.cursor())?;
                    Some(edit.buffer()[word].to_owned())
                })
                .unwrap_or_default(),
        };
        if let Some(line) = editor.modal.command_line.as_mut() {
            line.insert_text(&text);
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct CmdlineExecute;

command!(
    CmdlineExecute,
    AsTopLevel,
    "cmdline_execute",
    "run the command line",
    hidden
);

no_args!(CmdlineExecute);

impl TopLevel for CmdlineExecute {
    fn run(&self, top: Top<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let editor = &mut top.core.editor;
        let (prompt, count) = editor
            .modal
            .command_line
            .as_ref()
            .map_or((None, None), |line| (Some(line.prompt), line.count));
        let Some(line) = editor.leave_command_line() else {
            return Ok(());
        };
        if !prompt.is_some_and(|prompt| SEARCH_PROMPTS.contains(&prompt)) {
            editor.remember_command(&line);
            return ex::execute(top.core, top.registry, line.trim());
        }
        // Python's `_execute_search`: from where the cursor is. As in vim,
        // blanks are part of the query, and an empty one is the last
        // search again, in the new direction.
        if top.core.documents.active().is_none() {
            return Ok(());
        }
        if line.is_empty() {
            if editor.search.query.is_empty() {
                return Err(CommandError::Failed(
                    "No previous regular expression".to_owned(),
                ));
            }
        } else {
            editor.remember_search(&line);
            editor.search.query = line;
        }
        editor.search.backward = prompt == Some("?");
        let id = top.registry.resolve_ex("search_next")?;
        cmd::run(top.core, top.registry, id, count, Argv::NONE)
    }
}

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<CmdlineExecute>()?;
    registry.add::<CmdlineComplete>()?;
    registry.add::<CmdlineCompleteBackward>()?;
    registry.add::<CmdlinePaste>()?;
    registry.add::<CmdlineRegister>()?;
    registry.register_all(CmdlineEdit::ALL.map(|(edit, name, description)| {
        (
            Spec::new(name).hidden().describe(description),
            Handler::edit(edit),
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::Registry;
    use crate::cmd::testing::{setup, texts};
    use crate::keymap::CommandCatalog;
    use crate::session::Core;
    use crate::state::VimMode;
    use crate::test_support::TempDir;

    /// Types `text` on a fresh command line, then runs `keys` on it.
    fn on_command_line(
        core: &mut Core,
        registry: &Registry,
        text: &str,
        keys: &[&str],
    ) -> CommandResult {
        core.editor.enter_command_line();
        let line = core.editor.modal.command_line.as_mut().unwrap();
        line.insert_text(text);
        for key in keys {
            let id = registry.resolve(key).unwrap();
            cmd::run(core, registry, id, None, Argv::NONE)?;
        }
        Ok(())
    }

    fn prompt(core: &Core) -> &str {
        core.editor.modal.command_line.as_ref().unwrap().buffer()
    }

    #[test]
    fn tab_completes_names_and_words_and_cycles() {
        let (mut core, registry) = setup(1);
        let complete = ["cmdline_complete"];
        let cases = [
            ("ent", &complete[..], "enter_mode"),
            ("set scrollo", &complete, "set scrolloff"),
            ("enter_mode vis", &complete, "enter_mode visual"),
            // :help and :keys take a command's name
            ("help enter_m", &complete, "help enter_mode"),
            ("keys enter_m", &complete, "keys enter_mode"),
            ("red", &complete, "red"),
            ("red", &[complete[0]; 2], "redo"),
            ("red", &[complete[0]; 3], "red"),
            // hidden commands are neither offered nor asked for words
            ("cmdline_ex", &complete, "cmdline_ex"),
            ("relative x", &complete, "relative x"),
        ];
        for (typed, keys, expected) in cases {
            on_command_line(&mut core, &registry, typed, keys).unwrap();
            assert_eq!(prompt(&core), expected, "{typed} {keys:?}");
        }
    }

    #[test]
    fn tab_completes_paths_from_the_disk() {
        let temp = TempDir::new();
        let root = temp.path();
        fs::create_dir(root.join("sub dir")).unwrap();
        fs::create_dir(root.join(".hidden")).unwrap();
        for name in ["a.moo", "b.ass", "sub dir/c.moo"] {
            fs::write(root.join(name), "").unwrap();
        }
        let listed = |prefix| path_candidates(prefix, root);
        assert_eq!(listed(""), ["a.moo", "b.ass", "sub\\ dir/"]);
        assert_eq!(listed("s"), ["sub\\ dir/"]);
        assert_eq!(listed("sub\\ dir/"), ["sub\\ dir/c.moo"]);
        assert_eq!(listed("."), [".hidden/"]);
        assert_eq!(listed("nope/"), Vec::<Cow<'_, str>>::new());
        assert_eq!(listed("~"), ["~/"]);
        let absolute = format!("{}/a", root.display());
        assert_eq!(listed(&absolute), [format!("{}/a.moo", root.display())]);

        // on the command line, as typed: :e then <tab>, twice
        let (mut core, registry) = setup(1);
        let typed = format!("e {}/sub", root.display());
        on_command_line(&mut core, &registry, &typed, &["cmdline_complete"]).unwrap();
        assert_eq!(prompt(&core), format!("e {}/sub\\ dir/", root.display()));
        let words = ex::split_words(prompt(&core)).unwrap();
        assert_eq!(words[1], format!("{}/sub dir/", root.display()));
    }

    #[test]
    fn escape_and_unescape_round_trip() {
        let path = r#"it's "a" b\c"#;
        assert_eq!(escape(path), r#"it\'s\ \"a\"\ b\\c"#);
        assert_eq!(unescape(&escape(path)), path);
    }

    #[test]
    fn paste_inserts_the_register_text() {
        let (mut core, registry) = setup(1);
        on_command_line(&mut core, &registry, "e ", &["cmdline_paste"]).unwrap();
        assert_eq!(prompt(&core), "e ");
        core.editor.registers.set_unnamed("file.moo", false);
        core.editor.enter_command_line();
        on_command_line(&mut core, &registry, "e ", &["cmdline_paste"]).unwrap();
        assert_eq!(prompt(&core), "e file.moo");
    }

    #[test]
    fn register_and_cursor_word_insert_their_text() {
        let (mut core, registry) = setup(1);
        core.editor.registers.set_unnamed("file.moo\n", true);
        on_command_line(&mut core, &registry, "e ", &[]).unwrap();
        let id = registry.resolve("cmdline_register").unwrap();
        cmd::run(&mut core, &registry, id, None, Argv::Strs(&["\""])).unwrap();
        assert_eq!(prompt(&core), "e file.moo");
        let bad = cmd::run(&mut core, &registry, id, None, Argv::Strs(&["~"]));
        assert!(bad.is_err());
    }

    #[test]
    fn the_command_line_executes_and_remembers() {
        let (mut core, registry) = setup(2);
        let id = |name| registry.resolve(name).unwrap();
        cmd::run(
            &mut core,
            &registry,
            id("enter_mode"),
            None,
            Argv::Strs(&["command_line"]),
        )
        .unwrap();
        core.editor
            .modal
            .command_line
            .as_mut()
            .unwrap()
            .insert_text("1d ");
        cmd::run(
            &mut core,
            &registry,
            id("cmdline_execute"),
            None,
            Argv::NONE,
        )
        .unwrap();
        assert_eq!(texts(&core), ["1"]);
        assert_eq!(core.editor.modal.mode, VimMode::Normal);
        assert_eq!(core.editor.command_history, ["1d "]);
        assert!(
            registry
                .check_args("enter_mode", &["overlay".to_owned()])
                .is_err()
        );
    }
}
