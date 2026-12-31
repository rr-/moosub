//! What the window shows while no document is open: the few commands a
//! newcomer needs first, with the keys the keymap gives them, and the
//! files opened lately.
//!
//! The text is made here rather than in a frontend so it follows the
//! keymap (a user who rebinds the cheat sheet sees the new key) and so it
//! can be tested without a window. Frontends only lay it out.

use crate::editor::Editor;
use crate::keymap::{Binding, Mode, spell_key};

/// How many recent files the start screen lists; `:oldfiles` has them all.
pub const START_RECENT_FILES: usize = 9;

/// The commands the start screen offers: the command, what to type for it
/// when no key runs it, and what it does.
const HINTS: [(&str, &str, &str); 6] = [
    ("e", ":e PATH", "open a subtitle file"),
    (
        "tutor",
        ":tutor",
        "a hands-on tour of the keys, a few minutes long",
    ),
    (
        "oldfiles",
        ":oldfiles",
        "pick one of the files opened lately",
    ),
    (
        "palette",
        ":palette",
        "find a command by name, key or description",
    ),
    (
        "cheat_sheet",
        ":cheat_sheet",
        "the keys of the current mode",
    ),
    ("help", ":help", "every command, or :help NAME for one"),
];

/// One line of the start screen's list of commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartHint {
    /// The key that runs it in normal mode, or the ex command to type.
    pub keys: String,
    pub what: &'static str,
}

/// The start screen's commands, each with the first key that runs it with
/// no arguments in normal mode (or in every mode), else its ex form.
pub fn start_hints(editor: &Editor) -> Vec<StartHint> {
    HINTS
        .iter()
        .map(|&(command, typed, what)| StartHint {
            keys: bound_key(editor, command).unwrap_or_else(|| typed.to_owned()),
            what,
        })
        .collect()
}

/// The newest recent files, newest first.
pub fn start_recent_files(editor: &Editor) -> impl Iterator<Item = &str> {
    editor
        .recent_files
        .iter()
        .rev()
        .take(START_RECENT_FILES)
        .map(String::as_str)
}

fn bound_key(editor: &Editor, command: &str) -> Option<String> {
    let mut keys: Vec<String> = editor
        .keymap
        .iter()
        .filter(|binding| matches!(binding.mode(), Mode::Any | Mode::Normal))
        .filter(|binding| {
            matches!(binding, Binding::Command { target, args, .. }
                if target == command && args.is_empty())
        })
        .map(|binding| binding.keys().iter().map(|key| spell_key(key)).collect())
        .collect();
    // the shortest, then the first by name, so the pick is stable
    keys.sort_unstable_by(|a: &String, b| (a.len(), a).cmp(&(b.len(), b)));
    keys.into_iter().next()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::cmd::{Registry, builtin};
    use crate::keymap::{BUNDLED_BINDINGS, Keymap, load_keymap_overlay};

    fn editor() -> Editor {
        let mut registry = Registry::new();
        builtin::register(&mut registry).unwrap();
        let mut keymap = Keymap::new();
        load_keymap_overlay(&mut keymap, BUNDLED_BINDINGS, "bindings.txt", &registry);
        Editor {
            keymap: Arc::new(keymap),
            ..Editor::default()
        }
    }

    #[test]
    fn a_bound_command_shows_its_key_and_an_unbound_one_its_ex_form() {
        let hints = start_hints(&editor());
        let keys: Vec<&str> = hints.iter().map(|hint| hint.keys.as_str()).collect();
        assert_eq!(keys[0], ":e PATH");
        assert_eq!(keys[1], ":tutor");
        assert_eq!(keys[2], ":oldfiles");
        assert_eq!(keys[3], "<c-x>");
        assert_eq!(keys[4], "<f1>");
    }

    #[test]
    fn the_recent_files_come_newest_first_and_capped() {
        let mut editor = editor();
        editor.recent_files = (0..=START_RECENT_FILES).map(|n| n.to_string()).collect();
        let shown: Vec<&str> = start_recent_files(&editor).collect();
        assert_eq!(shown.len(), START_RECENT_FILES);
        assert_eq!(shown[0], START_RECENT_FILES.to_string());
    }
}
