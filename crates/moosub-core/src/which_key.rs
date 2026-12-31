//! The which-key hint: once a prefix is typed (`g`, `z`, `]`, `<c-w>`),
//! the keys that may come next and what each runs, so a binding can be
//! found without the bindings file at hand.
//!
//! The core only answers "what may follow the keys typed so far"; when
//! to show it (after a short wait, so a fluent chord never flashes a
//! popup) and how is the frontend's call. Headless runs never ask.
//!
//! The keys are looked up as the key loop looks them up: in the mode's
//! keymap, its parents and `any`, and after a text operator (`dg`) in
//! `text_operator` first. A count, a register or an operator typed alone
//! waits for keys too, but starts no prefix, so it shows nothing.

use crate::cmd::Registry;
use crate::editor::Editor;
use crate::keymap::{Binding, Continuation, Mode, spell_key};
use crate::state::VimMode;

/// One key that may follow the prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    /// The key as a bindings file spells it, `…` after it when longer
    /// bindings start there.
    pub key: String,
    /// What it runs (`cycle_style --reverse`), steps joined by ` | `;
    /// empty for a key that only starts longer bindings.
    pub action: String,
    /// The command's description, for a binding of one command.
    pub description: String,
}

/// The keys that may follow the prefix typed so far; empty when no
/// prefix waits.
pub fn hints(editor: &Editor, registry: &Registry) -> Vec<Hint> {
    let input = &editor.modal.input;
    let keys = input.keys.as_slice();
    if keys.is_empty() || input.char_prompt.is_some() || input.register_prompt {
        return Vec::new();
    }
    let keymap = &editor.keymap;
    let mode = editor.modal.mode;
    let mut next = match mode {
        // timing mode's line operators wait for a timing motion
        VimMode::OpPending => keymap.continuations(Mode::Timing, keys),
        _ if input.operator.command.is_some() => {
            let mut next = keymap.continuations(Mode::TextOperator, keys);
            for more in keymap.continuations(mode.keymap_mode(), keys) {
                if next.iter().all(|seen| seen.key != more.key) {
                    next.push(more);
                }
            }
            next.sort_unstable_by(|a, b| a.key.cmp(b.key));
            next
        }
        _ => keymap.continuations(mode.keymap_mode(), keys),
    };
    next.drain(..).map(|next| hint(next, registry)).collect()
}

fn hint(next: Continuation<'_>, registry: &Registry) -> Hint {
    let mut key = spell_key(next.key).to_owned();
    if next.longer {
        key.push('…');
    }
    let mut action = String::new();
    let mut description = String::new();
    if let Some(binding) = next.binding {
        binding.write_steps(&mut action);
        if let Binding::Command { target, .. } = binding
            && let Some(entry) = registry.get(target)
        {
            description.push_str(&entry.spec.description);
        }
    }
    Hint {
        key,
        action,
        description,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::cmd::Registry;
    use crate::input::dispatch_key;
    use crate::keymap::{CommandKind, Keymap};
    use crate::session::Core;
    use crate::testing::setup;

    fn core_with(bindings: &[(Mode, &[&str], &str)]) -> (Core, Registry) {
        let (mut core, registry) = setup(2);
        let mut keymap = Keymap::new();
        for (mode, keys, target) in bindings {
            let kind = if *target == "undo" {
                CommandKind::Command
            } else {
                CommandKind::Motion
            };
            keymap.add(Binding::command(*mode, kind, keys, target));
        }
        core.editor.keymap = Arc::new(keymap);
        (core, registry)
    }

    fn shown(core: &Core, registry: &Registry) -> Vec<(String, String)> {
        hints(&core.editor, registry)
            .into_iter()
            .map(|hint| (hint.key, hint.action))
            .collect()
    }

    #[test]
    fn a_typed_prefix_lists_what_may_follow() {
        let (mut core, registry) = core_with(&[
            (Mode::Timing, &["g", "s"], "undo"),
            (Mode::Timing, &["g", "g"], "goto_first"),
            (Mode::Timing, &["g", " ", "x"], "goto_first"),
            (Mode::Timing, &["x"], "goto_first"),
        ]);
        core.editor.modal.mode = VimMode::Timing;
        assert!(shown(&core, &registry).is_empty());
        dispatch_key(&mut core, &registry, "g").unwrap();
        assert_eq!(
            shown(&core, &registry),
            [
                ("<space>…".to_owned(), String::new()),
                ("g".to_owned(), "goto_first".to_owned()),
                ("s".to_owned(), "undo".to_owned()),
            ]
        );
        let description = &hints(&core.editor, &registry)[2].description;
        assert_eq!(
            description,
            &*registry.get("undo").unwrap().spec.description
        );
        dispatch_key(&mut core, &registry, "g").unwrap();
        assert!(shown(&core, &registry).is_empty());
    }

    #[test]
    fn a_count_alone_shows_nothing() {
        let (mut core, registry) = core_with(&[(Mode::Timing, &["g", "g"], "goto_first")]);
        core.editor.modal.mode = VimMode::Timing;
        dispatch_key(&mut core, &registry, "3").unwrap();
        assert!(shown(&core, &registry).is_empty());
    }
}
