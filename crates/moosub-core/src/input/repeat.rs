//! Repeating the last change (vim's `.`, here `repeat_change`).
//!
//! The key loop records the keys typed from an idle state (normal, text
//! normal or timing mode with nothing pending) until it is idle again.
//! When the document took a new edit on the way, that run of keys is the
//! last change: `x`, `dw`, `cwfoo<esc>`, `Vjd` or `bf`. As in vim, an ex
//! line is no change for it, `:s` included (`@:` repeats one), so a `.`
//! after `:s` still repeats the normal-mode change before it. Undo and
//! redo are no change (they record no edit), so `u` does not replace
//! what repeats. Text an input method commits arrives through
//! [`Editor::type_text`](crate::editor::Editor::type_text), not as keys,
//! and is recorded as text.
//!
//! Repeating feeds the keys to [`dispatch_key`] again, so each repeat is
//! the same undo steps as the original and goes where the cursor is now.
//! The digits the key loop took as a count are tagged as such, so a count
//! on the repeat replaces them, as in vim: `3dw` then `2.` deletes two
//! words, and `x` then `3.` three characters.
//!
//! The keys go into one reused buffer, each tagged and ended by a NUL,
//! so recording a key allocates nothing once the buffer has grown.

use std::mem;

use crate::cmd::CommandResult;
use crate::cmd::Registry;
use crate::input::dispatch_key;
use crate::session::Core;
use crate::state::VimMode;

pub(super) const KEY: char = 'k';
pub(super) const TEXT: char = 't';
/// A key the key loop took as (a digit of) a count.
const COUNT: char = 'n';
const END: char = '\0';

/// One recorded step of a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recorded<'a> {
    Key(&'a str),
    Text(&'a str),
    /// A key that was a digit of a count.
    Count(&'a str),
}

#[derive(Debug, Default)]
pub struct ChangeRecorder {
    /// The steps since recording began.
    current: String,
    /// The edit count recording began at; `None` while not recording.
    start: Option<u64>,
    /// The last change's steps.
    last: String,
    /// Set while the last change plays: its keys are not recorded again.
    replaying: bool,
    /// Whether the recording went through the ex command line, which
    /// makes it no change for `.`.
    ex: bool,
}

impl ChangeRecorder {
    const fn is_recording(&self) -> bool {
        self.start.is_some() && !self.replaying
    }

    /// Starts recording afresh, the document at `edits`.
    fn begin(&mut self, edits: u64) {
        if !self.replaying {
            self.current.clear();
            self.start = Some(edits);
            self.ex = false;
        }
    }

    fn push(&mut self, tag: char, step: &str) {
        if self.is_recording() {
            push_step(&mut self.current, tag, step);
        }
    }

    pub fn push_key(&mut self, key: &str) {
        self.push(KEY, key);
    }

    pub fn push_text(&mut self, text: &str) {
        self.push(TEXT, text);
    }

    /// Tags the key recorded last as a digit of a count.
    pub fn mark_count(&mut self) {
        if !self.is_recording() {
            return;
        }
        let body = self.current.strip_suffix(END).unwrap_or(&self.current);
        let start = body.rfind(END).map_or(0, |end| end + END.len_utf8());
        if self.current[start..].starts_with(KEY) {
            let mut tag = [0; 4];
            self.current
                .replace_range(start..start + KEY.len_utf8(), COUNT.encode_utf8(&mut tag));
        }
    }

    /// Stops recording: what was recorded becomes the last change when
    /// the document is no longer at the edit count recording began at.
    fn end(&mut self, edits: u64) {
        if self.replaying {
            return;
        }
        if self.start.take().is_some_and(|start| start != edits) && !self.ex {
            mem::swap(&mut self.current, &mut self.last);
        }
    }

    /// The last change's steps, in order.
    pub fn last(&self) -> impl Iterator<Item = Recorded<'_>> {
        steps(&self.last)
    }
}

/// Appends one step, `KEY` or `TEXT`, to `recorded`.
pub(super) fn push_step(recorded: &mut String, tag: char, step: &str) {
    recorded.push(tag);
    recorded.push_str(step);
    recorded.push(END);
}

/// The steps `push_step` put in `recorded`, in order.
pub(super) fn steps(recorded: &str) -> impl Iterator<Item = Recorded<'_>> {
    recorded
        .split_terminator(END)
        .filter_map(|step| match step.chars().next()? {
            KEY => Some(Recorded::Key(&step[1..])),
            TEXT => Some(Recorded::Text(&step[1..])),
            COUNT => Some(Recorded::Count(&step[1..])),
            _ => None,
        })
}

/// Whether the keys typed so far leave nothing waiting, in a mode a
/// change starts and ends in.
pub(super) fn idle(core: &Core) -> bool {
    let modal = &core.editor.modal;
    matches!(
        modal.mode,
        VimMode::Normal | VimMode::TextNormal | VimMode::Timing
    ) && modal.timing_once.is_none()
        && !super::waiting(core)
}

/// Before a key runs: an idle editor starts a new recording.
pub(super) fn before_key(core: &mut Core, key: &str) {
    if idle(core) {
        let edits = core.edit_count();
        core.editor.modal.repeat.begin(edits);
    }
    let modal = &mut core.editor.modal;
    if modal
        .command_line
        .as_ref()
        .is_some_and(|line| !line.is_search())
    {
        modal.repeat.ex = true;
    }
    modal.repeat.push_key(key);
}

/// After a key ran: back at idle, the recording ends.
pub(super) fn after_key(core: &mut Core) {
    if idle(core) {
        let edits = core.edit_count();
        core.editor.modal.repeat.end(edits);
    }
}

/// Feeds the steps in `recorded` to the editor once; the first failing
/// key stops it.
pub(super) fn play(core: &mut Core, registry: &Registry, recorded: &str) -> CommandResult {
    play_steps(core, registry, recorded, true)
}

/// [`play`], leaving out the count's digits unless `counts`.
fn play_steps(core: &mut Core, registry: &Registry, recorded: &str, counts: bool) -> CommandResult {
    steps(recorded).try_for_each(|step| match step {
        Recorded::Key(key) => dispatch_key(core, registry, key),
        Recorded::Count(key) if counts => dispatch_key(core, registry, key),
        Recorded::Count(_) => Ok(()),
        Recorded::Text(text) => {
            core.editor.type_text(text);
            Ok(())
        }
    })
}

/// `recorded` with the register it names moved on: a change that began
/// `"1` (up to `"8`) now begins `"2`, so `"1pu..` pastes `"1p`, `"2p`,
/// `"3p` ..., as in vim. Anything else is as it was.
fn next_numbered_register(recorded: &str) -> Option<String> {
    let parts: Vec<&str> = recorded.split_terminator(END).collect();
    let at = parts
        .iter()
        .take_while(|part| part.starts_with(COUNT))
        .count();
    let is_key = |part: Option<&&str>, keys: &[&str]| {
        part.is_some_and(|part| keys.iter().any(|key| part.strip_prefix(KEY) == Some(key)))
    };
    if !is_key(parts.get(at), &["\""])
        || !is_key(parts.get(at + 1), &["1", "2", "3", "4", "5", "6", "7", "8"])
    {
        return None;
    }
    // the digit's byte: past the quote's step and the digit's tag
    let digit: usize = parts[..=at]
        .iter()
        .map(|part| part.len() + 1)
        .sum::<usize>()
        + 1;
    let mut moved = recorded.to_owned();
    let next = char::from(recorded.as_bytes()[digit] + 1);
    moved.replace_range(digit..=digit, next.encode_utf8(&mut [0; 4]));
    Some(moved)
}

/// Plays the last change, with `count` in place of the count it was
/// typed with; the first failing key stops it. A selection is no place
/// to repeat a change from (vim's `.` does nothing in visual mode), so
/// there it does nothing.
pub fn repeat(core: &mut Core, registry: &Registry, count: Option<u32>) -> CommandResult {
    let recorded = core.editor.modal.repeat.last.clone();
    let visual = matches!(
        core.editor.modal.mode,
        VimMode::Visual | VimMode::TextVisual
    );
    if recorded.is_empty() || visual {
        return Ok(());
    }
    if let Some(moved) = next_numbered_register(&recorded) {
        core.editor.modal.repeat.last = moved;
    }
    let recorded = core.editor.modal.repeat.last.clone();
    core.editor.modal.repeat.replaying = true;
    let result = match count {
        None => play(core, registry, &recorded),
        Some(count) => count
            .to_string()
            .chars()
            .try_for_each(|digit| dispatch_key(core, registry, digit.encode_utf8(&mut [0; 4])))
            .and_then(|()| play_steps(core, registry, &recorded, false)),
    };
    let state = &mut core.editor.modal.repeat;
    state.replaying = false;
    // the key that asked for the repeat is no change of its own
    state.start = None;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_is_the_last_change_only_when_it_edited() {
        let mut recorder = ChangeRecorder::default();
        recorder.begin(0);
        recorder.push_key("x");
        recorder.end(1);
        recorder.begin(1);
        recorder.push_key("j");
        recorder.end(1);
        assert_eq!(recorder.last().collect::<Vec<_>>(), [Recorded::Key("x")]);
        recorder.begin(1);
        for key in ["c", "w"] {
            recorder.push_key(key);
        }
        recorder.push_text("日本");
        recorder.push_key("<esc>");
        recorder.end(2);
        assert_eq!(
            recorder.last().collect::<Vec<_>>(),
            [
                Recorded::Key("c"),
                Recorded::Key("w"),
                Recorded::Text("日本"),
                Recorded::Key("<esc>"),
            ]
        );
    }

    #[test]
    fn nothing_records_while_not_begun() {
        let mut recorder = ChangeRecorder::default();
        recorder.push_key("x");
        recorder.end(5);
        assert_eq!(recorder.last().count(), 0);
    }
}
