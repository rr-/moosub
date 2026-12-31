//! `:normal`, `:global` and `:vglobal`: ex lines that run other things
//! on a range of lines.
//!
//! Both pick their lines first, by [`LineId`], and go back to each by
//! it, so a command that deletes or adds lines (`:g/x/d`, `:%norm dd`)
//! does not shift the lines still to come, and a line it removed is
//! skipped, as vim's marks do.

use crate::cmd::ex::range::Range;
use crate::cmd::ex::{execute, last_search_pattern};
use crate::cmd::{CommandError, CommandResult, Registry};
use crate::document::LineId;
use crate::document::subs_query::compile_pattern;
use crate::input::{dispatch_key, macros};
use crate::session::Core;
use crate::state::VimMode;

/// `:[range]norm[al][!] {keys}` or `:[range]g[!]/{pattern}/{command}` and
/// its `:v` and `:global` and `:vglobal` forms, run; `None` for any
/// other line. `text` is the line without its range.
pub(super) fn run(
    core: &mut Core,
    registry: &Registry,
    range: Option<&Range>,
    text: &str,
) -> Option<CommandResult> {
    if let Some(keys) = normal_keys(text) {
        return Some(held(core, |core| normal(core, registry, range, keys)));
    }
    let global = parse_global(text)?;
    Some(held(core, |core| {
        global_run(core, registry, range, &global)
    }))
}

/// Runs `work` with the active document's undo held, so what it runs
/// through the top level is one undo step, as in vim.
fn held(core: &mut Core, work: impl FnOnce(&mut Core) -> CommandResult) -> CommandResult {
    let key = core.documents.active_mut().map(|open| {
        open.history.hold(&mut open.document);
        open.key
    });
    let result = work(core);
    if let Some(open) = key.and_then(|key| core.documents.by_key_mut(key)) {
        open.history.release(&mut open.document);
    }
    result
}

/// The keys of a `:normal` line.
fn normal_keys(text: &str) -> Option<&str> {
    let rest = text.trim_start().strip_prefix("norm")?;
    let rest = rest.strip_prefix("al").unwrap_or(rest);
    let rest = rest.strip_prefix('!').unwrap_or(rest);
    if !(rest.is_empty() || rest.starts_with(char::is_whitespace)) {
        return None;
    }
    Some(rest.trim_start())
}

/// A `:global` line taken apart.
#[derive(Debug, PartialEq, Eq)]
struct Global<'a> {
    /// `:v`, `:g!`: the lines that do not match.
    invert: bool,
    /// The pattern as typed, its delimiter unescaped.
    pattern: String,
    /// What to run on each line; empty to only go there.
    command: &'a str,
}

fn parse_global(text: &str) -> Option<Global<'_>> {
    let text = text.trim_start();
    let (rest, mut invert) = ["vglobal", "global", "v", "g"]
        .into_iter()
        .find_map(|name| Some((text.strip_prefix(name)?, name.starts_with('v'))))?;
    let rest = match rest.strip_prefix('!') {
        Some(rest) => {
            invert = !invert;
            rest
        }
        None => rest,
    };
    let delimiter = rest.chars().next()?;
    if delimiter.is_alphanumeric() || delimiter.is_whitespace() || "\"|\\".contains(delimiter) {
        return None;
    }
    let mut pattern = String::new();
    let mut chars = rest[delimiter.len_utf8()..].char_indices();
    let mut command = "";
    while let Some((at, c)) = chars.next() {
        if c == delimiter {
            command = rest[delimiter.len_utf8() + at + c.len_utf8()..].trim_start();
            break;
        }
        if c == '\\' {
            match chars.next() {
                Some((_, next)) if next == delimiter => pattern.push(next),
                Some((_, next)) => {
                    pattern.push('\\');
                    pattern.push(next);
                }
                None => pattern.push('\\'),
            }
        } else {
            pattern.push(c);
        }
    }
    Some(Global {
        invert,
        pattern,
        command,
    })
}

/// The lines `range` names, or all of them without one (`default_all`)
/// or the current one, as ids; empty for no document.
fn range_ids(
    core: &Core,
    range: Option<&Range>,
    default_all: bool,
) -> Result<Vec<LineId>, CommandError> {
    let Some(open) = core.documents.active() else {
        return Ok(Vec::new());
    };
    let subs = &open.document.subs;
    if subs.count() == 0 {
        return Ok(Vec::new());
    }
    let (start, end) = match range {
        Some(range) => range.lines(&core.editor, subs)?,
        None if default_all => (0, subs.count() - 1),
        None => {
            let current = subs.current_sub().unwrap_or(0).min(subs.count() - 1);
            (current, current)
        }
    };
    if start > end {
        return Err(CommandError::Failed(format!(
            "Invalid range: {},{}",
            start + 1,
            end + 1
        )));
    }
    Ok((start..=end).map(|row| subs.line(row).id).collect())
}

/// Makes the line `id` the current one, when it is still there.
fn go_to(core: &mut Core, id: LineId) -> bool {
    let Some(open) = core.documents.active_mut() else {
        return false;
    };
    let subs = &mut open.document.subs;
    let Some(row) = subs.iter().position(|line| line.id == id) else {
        return false;
    };
    subs.set_current(Some(row));
    core.sync_merged_edit();
    true
}

/// `:normal`: the keys on each line of the range (the current line
/// without one), as typed in the mode the line was run from. A command
/// left unfinished, or insert mode, ends as if by `<esc>`.
fn normal(
    core: &mut Core,
    registry: &Registry,
    range: Option<&Range>,
    keys: &str,
) -> CommandResult {
    if keys.is_empty() {
        return Err(CommandError::Failed("Argument required".to_owned()));
    }
    let keys = macros::unspell(keys);
    let mode = core.editor.modal.mode;
    for id in range_ids(core, range, false)? {
        if !go_to(core, id) {
            continue;
        }
        macros::play_keys(core, registry, &keys)?;
        finish(core, registry, mode)?;
    }
    Ok(())
}

/// Ends what `:normal`'s keys left unfinished, back in `mode`.
fn finish(core: &mut Core, registry: &Registry, mode: VimMode) -> CommandResult {
    for _ in 0..3 {
        if core.editor.modal.mode == mode {
            break;
        }
        dispatch_key(core, registry, "<esc>")?;
    }
    Ok(())
}

/// `:global` and `:vglobal`: the command on each line of the range (all
/// of them without one) that matches the pattern, or not.
fn global_run(
    core: &mut Core,
    registry: &Registry,
    range: Option<&Range>,
    global: &Global<'_>,
) -> CommandResult {
    if parse_global(global.command).is_some() {
        return Err(CommandError::Failed(
            "Cannot do :global recursive".to_owned(),
        ));
    }
    let mut pattern = global.pattern.clone();
    last_search_pattern(core, &mut pattern)?;
    let regex = compile_pattern(&pattern, None)
        .map_err(|error| CommandError::Failed(format!("bad regex: {error}")))?;
    let wanted = range_ids(core, range, true)?;
    let Some(open) = core.documents.active() else {
        return Ok(());
    };
    let subs = &open.document.subs;
    let picked: Vec<LineId> = subs
        .iter()
        .filter(|line| wanted.contains(&line.id) && regex.is_match(&line.text) != global.invert)
        .map(|line| line.id)
        .collect();
    if picked.is_empty() {
        return Err(CommandError::Failed(if global.invert {
            format!("Pattern found in every line: {pattern}")
        } else {
            format!("Pattern not found: {pattern}")
        }));
    }
    for id in picked {
        if go_to(core, id) && !global.command.is_empty() {
            execute(core, registry, global.command)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_takes_the_keys_after_its_name() {
        assert_eq!(normal_keys("norm Ax"), Some("Ax"));
        assert_eq!(normal_keys("normal!  dd "), Some("dd "));
        assert_eq!(normal_keys("norm"), Some(""));
        assert_eq!(normal_keys("normative"), None);
        assert_eq!(normal_keys("sort"), None);
    }

    #[test]
    fn global_lines_are_told_apart() {
        let global = |text| parse_global(text);
        assert_eq!(
            global("g/a\\/b/d"),
            Some(Global {
                invert: false,
                pattern: "a/b".to_owned(),
                command: "d"
            })
        );
        assert_eq!(global("v#x#s/a/b/").map(|g| g.invert), Some(true));
        assert_eq!(global("g!/x/").map(|g| g.invert), Some(true));
        assert_eq!(global("v!/x/").map(|g| g.invert), Some(false));
        assert_eq!(global("global/x/").map(|g| g.command), Some(""));
        assert_eq!(global("vglobal/x/d").map(|g| g.invert), Some(true));
        for not in ["go", "goto 3", "video", "g", "g x", "version"] {
            assert_eq!(global(not), None, "{not}");
        }
    }
}
