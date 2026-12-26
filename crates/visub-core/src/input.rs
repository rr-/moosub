//! Port of `bubblesub2/input_dispatch.py`: turning key presses into
//! commands.
//!
//! [`dispatch_key`] takes one key token (as [`crate::keymap`] spells
//! them: `j`, `<esc>`, `<c-r>`) and looks it up in the keymap's trie for
//! the editor's mode, together with the keys typed before it, which wait
//! in [`InputState`](crate::editor::InputState) while they are a prefix of
//! a longer binding. Counts are typed before a binding (`3j`), after an
//! operator (`d3j`, multiplied with the operator's) or after a prefix key
//! (`S2.`). A binding of mode `any` answers a single key in every mode
//! that does not bind that key itself.
//!
//! - normal, timing and visual mode run what the keys are bound to: a
//!   command runs, a motion moves the cursor (in visual mode it extends
//!   the selection), an operator waits in operator-pending mode;
//! - operator-pending mode takes a normal-mode motion and runs the
//!   operator up to where it goes, or the operator's own keys again for
//!   the doubled form (`dd`); `<esc>` drops it;
//! - command-line mode runs its bindings and types any other single
//!   character into the prompt.
//!
//! Everything runs through [`cmd::run`] and [`cmd::run_operator`], so a
//! key is at most one undo step, and a key that resolves to a motion
//! allocates nothing once the key buffer has grown (measured in
//! `tests/memory_cmd.rs`).
//!
//! Differences from Python: the dispatch state lives in the editor
//! ([`Editor::input`](crate::editor::Editor::input)), the keymap is the
//! editor's ([`Editor::keymap`](crate::editor::Editor::keymap)) and the
//! registry is passed in, so there is no `KeyDispatcher` object; the
//! glue commands `move`, `move_visual`, `start_operator` and
//! `apply_operator` are calls here instead of registered commands. A
//! failing command's error comes back to the caller to flash; a bound
//! sequence stops at its first failing step. Not ported yet: the text
//! modes (the field editor), overlay popups' own keys (an overlay only
//! closes on `<esc>` or `q`) and the usage log.

use std::rc::Rc;

use crate::cmd::{self, Argv, CommandError, CommandId, CommandResult, Registry, Span};
use crate::document::subs_query::ensure_visual_selection;
use crate::keymap::{Binding, CommandKind, Keymap, Mode};
use crate::session::Core;
use crate::state::VimMode;

/// Feeds one key press to the editor.
pub fn dispatch_key(core: &mut Core, registry: &Registry, key: &str) -> CommandResult {
    // a second handle, not a borrow of the editor: the command a key runs
    // may change the keymap (`:bind`)
    let keymap = Rc::clone(&core.editor.keymap);
    let mut input = Input {
        core,
        registry,
        keymap: &keymap,
    };
    input.key(key)
}

struct Input<'a> {
    core: &'a mut Core,
    registry: &'a Registry,
    keymap: &'a Keymap,
}

/// The digit a key types, if it is one.
fn digit(key: &str) -> Option<u32> {
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => c.to_digit(10),
        _ => None,
    }
}

fn is_char(key: &str) -> bool {
    key.chars().nth(1).is_none() && !key.is_empty()
}

impl Input<'_> {
    fn key(&mut self, key: &str) -> CommandResult {
        let mode = self.core.editor.mode;
        match mode {
            VimMode::CommandLine => return self.command_line(key),
            VimMode::Overlay => return self.overlay(key),
            VimMode::TextNormal | VimMode::TextInsert | VimMode::TextVisual => return Ok(()),
            VimMode::Normal | VimMode::Timing | VimMode::Visual | VimMode::OpPending => {}
        }
        // like vim's <esc>: a half-typed count, prefix or operator is
        // dropped first, and only a bare <esc> leaves the mode
        if key == "<esc>" && self.core.editor.cancel_pending_input() {
            return Ok(());
        }
        if let Some(result) = self.global(key) {
            return result;
        }
        self.normal_like(key)
    }

    fn resolve(&self, name: &str) -> Result<CommandId, CommandError> {
        self.registry
            .resolve(name)
            .ok_or_else(|| CommandError::Unknown(name.to_owned()))
    }

    /// Runs a binding's command as a plain command.
    fn run(&mut self, target: &str, count: Option<u32>, args: &[String]) -> CommandResult {
        let id = self.resolve(target)?;
        cmd::run(self.core, self.registry, id, count, Argv::Words(args))
    }

    /// A binding of mode `any` for this single key, unless the mode binds
    /// the key itself.
    fn global(&mut self, key: &str) -> Option<CommandResult> {
        let mode = self.core.editor.mode.keymap_mode();
        let keymap = self.keymap;
        let Some(Binding::Command {
            mode: Mode::Any,
            target,
            args,
            ..
        }) = keymap.get(mode, &[key])
        else {
            return None;
        };
        let input = &mut self.core.editor.input;
        let count = input.take_count();
        input.keys.clear();
        Some(self.run(target, count, args))
    }

    fn command_line(&mut self, key: &str) -> CommandResult {
        let keymap = self.keymap;
        if let Some(Binding::Command { target, args, .. }) =
            keymap.get_exact(Mode::CommandLine, &[key])
        {
            let input = &mut self.core.editor.input;
            let count = input.take_count();
            input.keys.clear();
            return self.run(target, count, args);
        }
        if is_char(key) {
            if let Some(line) = self.core.editor.command_line.as_mut() {
                line.insert_text(key);
            }
            return Ok(());
        }
        self.global(key).unwrap_or(Ok(()))
    }

    fn overlay(&mut self, key: &str) -> CommandResult {
        let keymap = self.keymap;
        if let Some(Binding::Command { target, args, .. }) = keymap.get_exact(Mode::Overlay, &[key])
        {
            let count = self.core.editor.input.take_count();
            self.core.editor.input.keys.clear();
            return self.run(target, count, args);
        }
        if matches!(key, "<esc>" | "q") {
            let editor = &mut self.core.editor;
            editor.overlay = None;
            editor.set_mode(VimMode::Normal);
        }
        Ok(())
    }

    /// Normal, timing, visual and operator-pending mode.
    fn normal_like(&mut self, key: &str) -> CommandResult {
        if self.mid_count(key) || self.count(key) {
            return Ok(());
        }
        let keymap = self.keymap;
        let editor = &mut self.core.editor;
        editor.input.keys.push(key);
        let keys = editor.input.keys.as_slice();
        if editor.mode == VimMode::OpPending {
            if editor.input.operator.trigger.as_slice() == keys {
                return self.doubled_operator();
            }
            match keymap.get(Mode::Normal, keys) {
                Some(Binding::Command {
                    kind: CommandKind::Motion,
                    target,
                    args,
                    ..
                }) => return self.apply_operator(target, args),
                _ if keymap.is_prefix(Mode::Normal, keys) => return Ok(()),
                _ => {}
            }
        } else {
            let mode = editor.mode.keymap_mode();
            if let Some(binding) = keymap.get(mode, keys) {
                return self.binding(binding);
            }
            if keymap.is_prefix(mode, keys) {
                return Ok(());
            }
        }
        let input = &mut self.core.editor.input;
        input.keys.clear();
        input.count = None;
        input.mid_count = None;
        self.count(key);
        Ok(())
    }

    /// A count typed before any key of a binding.
    fn count(&mut self, key: &str) -> bool {
        let input = &mut self.core.editor.input;
        match digit(key) {
            Some(digit) if input.keys.is_empty() => input.push_digit(digit, false),
            _ => false,
        }
    }

    /// A digit after a prefix key is a count (`S2.`) unless some binding
    /// goes on with that digit.
    fn mid_count(&mut self, key: &str) -> bool {
        let editor = &mut self.core.editor;
        let Some(digit) = digit(key) else {
            return false;
        };
        let input = &mut editor.input;
        if input.keys.is_empty() || (digit == 0 && input.mid_count.is_none()) {
            return false;
        }
        let mode = editor.mode.keymap_mode();
        input.keys.push(key);
        let keys = input.keys.as_slice();
        let bound = self.keymap.get(mode, keys).is_some() || self.keymap.is_prefix(mode, keys);
        input.keys.pop();
        !bound && input.push_digit(digit, true)
    }

    fn binding(&mut self, binding: &Binding) -> CommandResult {
        let input = &mut self.core.editor.input;
        let count = input.take_count();
        input.keys.clear();
        match binding {
            Binding::Command {
                kind: CommandKind::Command,
                target,
                args,
                ..
            } => self.run(target, count, args),
            Binding::Command {
                kind: CommandKind::Motion,
                target,
                args,
                ..
            } => {
                if self.core.editor.mode == VimMode::Visual {
                    self.move_visual(target, count, args)
                } else {
                    self.run(target, count, args)
                }
            }
            Binding::Command {
                kind: CommandKind::Operator,
                target,
                keys,
                ..
            } => {
                let id = self.resolve(target)?;
                self.core.editor.start_operator(id, count, keys);
                Ok(())
            }
            Binding::Sequence { steps, .. } => steps
                .iter()
                .try_for_each(|step| self.run(&step.target, None, &step.args)),
        }
    }

    /// A motion in visual mode moves the selection's active end.
    fn move_visual(&mut self, target: &str, count: Option<u32>, args: &[String]) -> CommandResult {
        let id = self.resolve(target)?;
        let to = cmd::motion_target(self.core, self.registry, id, count, Argv::Words(args))?;
        let Some(open) = self.core.documents.active_mut() else {
            return Ok(());
        };
        let subs = &mut open.document.subs;
        ensure_visual_selection(subs);
        if let Some(to) = to {
            subs.set_visual_active(to);
            subs.goto(to);
        }
        Ok(())
    }

    /// The operator's own keys again (`dd`): it runs on the current lines,
    /// with the count typed before it.
    fn doubled_operator(&mut self) -> CommandResult {
        let operator = &self.core.editor.input.operator;
        let (Some(id), count) = (operator.command, operator.count) else {
            self.core.editor.finish_operator();
            return Ok(());
        };
        cmd::run_operator(
            self.core,
            self.registry,
            id,
            Span::Doubled,
            count,
            Argv::NONE,
        )
    }

    /// The pending operator up to where the motion `target` goes.
    fn apply_operator(&mut self, target: &str, args: &[String]) -> CommandResult {
        let input = &mut self.core.editor.input;
        let motion_count = input.take_count();
        let (operator, operator_count) = (input.operator.command, input.operator.count);
        let count = match (operator_count, motion_count) {
            (None, count) | (count, None) => count,
            (Some(a), Some(b)) => Some(a.saturating_mul(b)),
        };
        let to = self.resolve(target).and_then(|motion| {
            cmd::motion_target(self.core, self.registry, motion, count, Argv::Words(args))
        });
        match (operator, to) {
            (Some(id), Ok(Some(to))) => cmd::run_operator(
                self.core,
                self.registry,
                id,
                Span::To(to),
                count,
                Argv::NONE,
            ),
            (_, result) => {
                self.core.editor.finish_operator();
                result.map(drop)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::builtin;
    use crate::document::{Document, SubsNamespace, SubtitleLine};
    use crate::keymap::{BUNDLED_BINDINGS, parse_binding_fields};

    struct Machine {
        core: Core,
        registry: Registry,
    }

    impl Machine {
        /// `lines` lines, `line 0` .. `line N`, on the bundled bindings
        /// of the commands ported so far.
        fn new(lines: usize) -> Self {
            let mut registry = Registry::new();
            builtin::register(&mut registry).unwrap();
            let mut keymap = Keymap::new();
            for line in BUNDLED_BINDINGS.lines() {
                let words: Vec<&str> = line.split_whitespace().collect();
                if let [mode, keys, rest @ ..] = words.as_slice()
                    && !mode.starts_with('#')
                    && let Ok(binding) = parse_binding_fields(&registry, mode, keys, rest)
                {
                    keymap.add(binding);
                }
            }
            let mut document = Document::new();
            document.subs = SubsNamespace::new(
                (0..lines)
                    .map(|i| SubtitleLine::with_text(&format!("line {i}")))
                    .collect(),
            );
            let mut core = Core::default();
            core.editor.keymap = Rc::new(keymap);
            core.open(document);
            Self { core, registry }
        }

        /// Types `keys`, one token per space-separated word (`<space>` for
        /// a space).
        fn press(&mut self, keys: &str) {
            for key in keys.split(' ') {
                let key = if key == "<space>" { " " } else { key };
                dispatch_key(&mut self.core, &self.registry, key).unwrap();
            }
        }

        fn subs(&self) -> &SubsNamespace {
            &self.core.documents.active().unwrap().document.subs
        }

        fn current(&self) -> Option<usize> {
            self.subs().current_sub()
        }

        fn texts(&self) -> Vec<&str> {
            self.subs().iter().map(|line| line.text.as_str()).collect()
        }

        fn mode(&self) -> VimMode {
            self.core.editor.mode
        }

        fn prompt(&self) -> String {
            self.core
                .editor
                .command_line
                .as_ref()
                .unwrap()
                .buffer()
                .to_owned()
        }
    }

    // test_vim_normal.py

    #[test]
    fn j_and_k_move_the_current_sub() {
        let mut m = Machine::new(6);
        m.press("j");
        assert_eq!(m.current(), Some(1));
        m.press("j j k");
        assert_eq!(m.current(), Some(2));
    }

    #[test]
    fn counted_vertical_motions() {
        let mut m = Machine::new(6);
        m.press("3 j");
        assert_eq!(m.current(), Some(3));
        m.press("2 k");
        assert_eq!(m.current(), Some(1));
        m.press("1 0 j");
        assert_eq!(m.current(), Some(5));
    }

    #[test]
    fn dd_deletes_count_lines_from_the_current_one() {
        let mut m = Machine::new(6);
        m.press("j 2 d d");
        assert_eq!(m.texts(), ["line 0", "line 3", "line 4", "line 5"]);
        assert_eq!(m.mode(), VimMode::Normal);
        m.press("u");
        assert_eq!(m.texts().len(), 6);
    }

    #[test]
    fn an_operator_takes_a_motion_and_both_counts() {
        let mut m = Machine::new(8);
        m.press("d j");
        assert_eq!(m.texts()[..2], ["line 2", "line 3"]);
        // 2d2j: four lines further, five lines gone
        m.press("2 d 2 j");
        assert_eq!(m.texts(), ["line 7"]);
        assert_eq!(m.mode(), VimMode::Normal);
    }

    #[test]
    fn escape_drops_a_pending_operator_then_leaves_visual_mode() {
        let mut m = Machine::new(4);
        m.press("d");
        assert_eq!(m.mode(), VimMode::OpPending);
        m.press("<esc>");
        assert_eq!(m.mode(), VimMode::Normal);
        m.press("j");
        assert_eq!((m.current(), m.texts().len()), (Some(1), 4));
        m.press("v 2 <esc>");
        // the first <esc> drops the count, the second leaves the mode
        assert_eq!(m.mode(), VimMode::Visual);
        m.press("<esc>");
        assert_eq!(m.mode(), VimMode::Normal);
    }

    #[test]
    fn an_unbound_key_in_op_pending_keeps_the_operator() {
        let mut m = Machine::new(4);
        m.press("d Z j");
        assert_eq!(m.texts(), ["line 2", "line 3"]);
    }

    #[test]
    fn visual_motions_extend_the_active_end() {
        let mut m = Machine::new(6);
        m.press("j v j j");
        let selection = m.subs().selection.clone().unwrap();
        assert_eq!((selection.anchor, selection.active), (1, 3));
        assert_eq!(m.current(), Some(3));
        m.press("k");
        assert_eq!(m.subs().selection.as_ref().unwrap().active, 2);
    }

    #[test]
    fn a_digit_after_a_failed_prefix_starts_a_count() {
        let mut m = Machine::new(6);
        // `g` waits for more; `x` is no binding after it, and the `2`
        // that follows counts (straight after `g` it would be a mid count)
        m.press("g x 2 j");
        assert_eq!(m.current(), Some(2));
    }

    // test_vim_cmdline.py

    #[test]
    fn colon_opens_the_command_line_and_escape_cancels() {
        let mut m = Machine::new(3);
        m.press(":");
        assert_eq!(m.mode(), VimMode::CommandLine);
        m.press("u n <esc>");
        assert_eq!(m.mode(), VimMode::Normal);
        assert!(m.core.editor.command_line.is_none());
    }

    #[test]
    fn command_line_editing_keys_work() {
        let mut m = Machine::new(3);
        m.press(": a b c <left> <backspace> X <home> Y <end> Z");
        assert_eq!(m.prompt(), "YaXcZ");
        m.press("<left> <c-u>");
        assert_eq!(m.prompt(), "Z");
        m.press("a b <c-a> <c-d>");
        assert_eq!(m.prompt(), "bZ");
    }

    #[test]
    fn colon_runs_the_line_and_its_history_comes_back() {
        let mut m = Machine::new(5);
        m.press(": 2 d <enter>");
        assert_eq!(m.texts().len(), 4);
        assert_eq!(m.mode(), VimMode::Normal);
        m.press(": s e t <space> s c r o l l o f f = 3 <enter>");
        assert_eq!(m.core.editor.settings.scrolloff, 3);
        m.press(": <up>");
        assert_eq!(m.prompt(), "set scrolloff=3");
        m.press("<up>");
        assert_eq!(m.prompt(), "2d");
        m.press("<down>");
        assert_eq!(m.prompt(), "set scrolloff=3");
    }

    #[test]
    fn any_mode_bindings_answer_where_the_mode_does_not_bind_the_key() {
        let mut m = Machine::new(3);
        m.press("v");
        assert_eq!(m.mode(), VimMode::Visual);
        // `any <esc> enter_mode normal`
        m.press("<esc>");
        assert_eq!(m.mode(), VimMode::Normal);
        // command_line binds <esc> itself (cmdline_cancel)
        m.press(": x <esc>");
        assert_eq!(m.mode(), VimMode::Normal);
    }

    #[test]
    fn an_unknown_command_comes_back_as_an_error() {
        let mut m = Machine::new(3);
        m.press(": n o p e");
        let result = dispatch_key(&mut m.core, &m.registry, "<enter>");
        assert_eq!(result, Err(CommandError::Unknown("nope".to_owned())));
    }
}
