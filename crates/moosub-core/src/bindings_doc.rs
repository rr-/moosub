//! `docs/BINDINGS.md`, the key reference, made from `bindings.txt` so it
//! cannot drift from the keys the editor ships. A test in moosub-lua
//! compares the committed page with [`markdown`]'s answer (the Lua
//! commands' descriptions need the Lua plugins loaded).

use std::collections::HashSet;
use std::fmt::Write as _;

use crate::cmd::Registry;

/// What each mode of bindings.txt is, in the order the page lists them.
const MODES: &[(&str, &str)] = &[
    (
        "any",
        "Every mode, where the mode doesn't bind the key itself (text insert and the \
         command line only take the alt keys and the ones written as such).",
    ),
    (
        "text_normal",
        "Normal mode, the one the editor starts in: the current line's text is edited in \
         place, vim's normal-mode keys move and change it, and the grid's keys move between \
         lines. A subtitle is vim's line and its rows (`\\N`) are the screen lines: `j`, \
         `k`, `dd`, `p`, `0`, `$`, `A` and `o` take whole subtitles, `gj`, `gk`, `g0` and \
         `g$` go by row. To make `j` and `k` go by row, add `text_normal j row_down` and \
         `text_normal k row_up` to your `bindings.txt`.",
    ),
    (
        "text_insert",
        "Typing into a field (`i`, `a`, `o` ...). Printable keys are typed, and `<enter>` \
         breaks the row (a `\\N` in the file): neither is a binding, so neither is in the table.",
    ),
    ("text_visual", "A selection inside a field (`v`)."),
    (
        "text_operator",
        "After an operator inside a field (`d`, `c`, `y`), before its motion.",
    ),
    (
        "timing",
        "Timing mode (`T`): the spectrogram and the video take the keys.",
    ),
    (
        "visual",
        "A selection of whole lines (`V`): `J` joins them into one, `gJ` without the space.",
    ),
    (
        "command_line",
        "The `:` command line, and the `/` search prompt.",
    ),
];

/// `text` for a Markdown table cell: pipes escaped.
fn cell(text: &str) -> String {
    text.replace('|', "\\|")
}

/// `text` in a code span that a backtick inside can't end.
fn code(text: &str) -> String {
    if text.contains('`') {
        format!("`` {} ``", cell(text))
    } else {
        format!("`{}`", cell(text))
    }
}

/// The page for `bindings` (bindings.txt's text), each binding with the
/// description of the command it runs from `registry`.
pub fn markdown(bindings: &str, registry: &Registry) -> String {
    let mut by_mode: Vec<(&str, Vec<(&str, String)>)> = Vec::new();
    for line in bindings.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let [mode, keys, rest @ ..] = words.as_slice() else {
            continue;
        };
        let runs = rest.join(" ");
        match by_mode.iter_mut().find(|(have, _)| have == mode) {
            Some((_, rows)) => rows.push((keys, runs)),
            None => by_mode.push((mode, vec![(keys, runs)])),
        }
    }
    by_mode.sort_by_key(|(mode, _)| {
        MODES
            .iter()
            .position(|(have, _)| have == mode)
            .unwrap_or(MODES.len())
    });

    let mut page = String::from(
        "# Key bindings\n\n\
         The keys moosub ships with, by mode. This page is generated from \
         `crates/moosub-core/src/bindings.txt`: don't edit it, edit that file and run \
         `MOOSUB_BLESS=1 cargo test -p moosub-lua --test bindings_doc`.\n\n\
         In the editor, `<f1>` shows the keys of the mode you are in, `<c-x>` finds a \
         command by name, key or description, and `:bindings` lists every binding, your own \
         included. `:bind` and `:unbind` change them; docs/AEGISUB.md has Aegisub's \
         chords to paste.\n",
    );
    for (mode, rows) in &by_mode {
        let about = MODES
            .iter()
            .find(|(have, _)| have == mode)
            .map_or("", |(_, about)| about);
        let _ = write!(
            page,
            "\n## {mode}\n\n{about}\n\n| Keys | Runs | Does |\n| --- | --- | --- |\n"
        );
        let described: Vec<String> = rows
            .iter()
            .map(|(_, runs)| description(runs, registry))
            .collect();
        for ((keys, runs), does) in rows.iter().zip(&described) {
            // rows of one command that read the same say what differs
            let shared = described.iter().filter(|other| *other == does).count() > 1;
            let does = match explained(runs).filter(|_| shared || !does.is_empty()) {
                Some(explained) if shared => format!("{does}: {explained}"),
                _ => does.clone(),
            };
            let _ = writeln!(
                page,
                "| {} | {} | {} |",
                code(keys),
                code(runs),
                cell(&does)
            );
        }
    }
    unbound(&mut page, &by_mode, registry);
    page
}

/// Chains whose parts' descriptions would say the wrong thing.
const CHAIN_DOES: [(&str, &str); 2] = [
    (
        "exit_to_grid | move relative 1 | start_field_edit text --normal",
        "commit the field, go to the next subtitle and edit its text in normal mode",
    ),
    (
        "exit_to_grid | move relative -1 | start_field_edit text --normal",
        "commit the field, go to the previous subtitle and edit its text in normal mode",
    ),
];

/// What the command `runs` starts with does, as its own description says;
/// for a chain of commands, the descriptions of its parts one after the
/// other.
fn description(runs: &str, registry: &Registry) -> String {
    // `move` there is the grid motion, not the ex command of that name
    if let Some((_, text)) = CHAIN_DOES.iter().find(|(chain, _)| *chain == runs) {
        return (*text).to_owned();
    }
    let each = |part: &str| {
        let first = part.split_whitespace().next().unwrap_or_default();
        registry
            .resolve(first)
            .map_or("", |id| &registry.entry(id).spec.description)
            .to_owned()
    };
    if runs.contains(" | ") {
        let parts: Vec<String> = runs
            .split(" | ")
            .map(each)
            .filter(|part| !part.is_empty())
            .collect();
        parts.join("; ")
    } else {
        each(runs)
    }
}

/// The arguments of `runs` in words, for a row whose description is
/// the same as another's: `sub_shift_time -1 --frames --end` moves the
/// end by one frame, which the description of the command can't say.
fn explained(runs: &str) -> Option<String> {
    if runs.contains(" | ") {
        return None;
    }
    let words: Vec<&str> = runs.split_whitespace().skip(1).collect();
    if words.is_empty() {
        return None;
    }
    if let Some(sentence) = shift_sentence(runs) {
        return Some(sentence);
    }
    let plain: Vec<&str> = words
        .iter()
        .map(|word| word.strip_prefix("--").unwrap_or(word))
        .collect();
    Some(plain.join(" "))
}

/// `sub_shift_time AMOUNT (--frames | --ms) (--start | --end)` as
/// "moves the start 1 frame later".
fn shift_sentence(runs: &str) -> Option<String> {
    let words: Vec<&str> = runs.split_whitespace().collect();
    let ["sub_shift_time", amount, rest @ ..] = words.as_slice() else {
        return None;
    };
    let amount: i64 = amount.parse().ok()?;
    let edge = if rest.contains(&"--start") {
        "start"
    } else if rest.contains(&"--end") {
        "end"
    } else {
        return None;
    };
    let unit = if rest.contains(&"--frames") {
        if amount.abs() == 1 { "frame" } else { "frames" }
    } else if rest.contains(&"--ms") {
        "ms"
    } else {
        return None;
    };
    let way = if amount < 0 { "earlier" } else { "later" };
    Some(format!(
        "moves the {edge} time {} {unit} {way}",
        amount.abs()
    ))
}

/// The section of commands no bundled key runs, so a `:bind` or a line
/// of the user's bindings.txt can find them. A command counts as bound
/// when any word of a binding names it (`await_char mark` binds `mark`).
fn unbound(page: &mut String, by_mode: &[(&str, Vec<(&str, String)>)], registry: &Registry) {
    let words: HashSet<&str> = by_mode
        .iter()
        .flat_map(|(_, rows)| rows.iter())
        .flat_map(|(_, runs)| runs.split_whitespace())
        .collect();
    let mut specs: Vec<_> = registry
        .entries()
        .iter()
        .map(|entry| &entry.spec)
        .filter(|spec| !words.contains(&*spec.name))
        .collect();
    specs.sort_by(|a, b| a.name.cmp(&b.name));
    page.push_str(
        "\n## Unbound\n\nCommands no key runs out of the box. Bind one with `:bind` or a line \
         of your bindings.txt, `mode keys command [args...]`; the ones marked key only are \
         not ex commands, so a key is the only way to run them.\n\n\
         | Command | Does |\n| --- | --- |\n",
    );
    for spec in specs {
        let only = if spec.ex_visible { "" } else { " (key only)" };
        let _ = writeln!(
            page,
            "| {} | {}{only} |",
            code(&spec.name),
            cell(&spec.description)
        );
    }
}
