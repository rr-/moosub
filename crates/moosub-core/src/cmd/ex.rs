//! Running a `:` line.
//!
//! The line is split into words as `shlex.split` does (POSIX quoting), an
//! optional range (see `range.rs`) is read off the front, and the command it names runs at the top level
//! ([`super::run`]), so each line is one undo step.
//!
//! Differences from Python: errors (an unknown command, a range the
//! command does not take) come back as [`CommandError`]s for the caller
//! to flash, where Python flashes them here. A bare range (`:5`, `:1,3`)
//! moves the cursor to its last line, as in vim, instead of running
//! `goto_subtitle_number`, which is not ported yet.

mod global;
mod range;

use crate::cmd::document::substitute_words;
use crate::cmd::ex::range::{Base, Range, parse_range};
use crate::cmd::{self, Argv, CommandError, CommandResult, Moves, Registry, Span};
use crate::document::Selection;
use crate::document::subs_query::parse_search;
use crate::editor::LastSubstitute;
use crate::jumps::jump_from;
use crate::keymap::CommandKind;
use crate::marks;
use crate::session::Core;

/// Splits `raw` as Python's `shlex.split`; `None` for an unclosed quote
/// or a trailing backslash.
pub fn split_words(raw: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => words.extend(word.take()),
            '\\' => word.get_or_insert_default().push(chars.next()?),
            '\'' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\' | '$' | '`') => word.push(c),
                            '\n' => {}
                            c => {
                                word.push('\\');
                                word.push(c);
                            }
                        },
                        c => word.push(c),
                    }
                }
            }
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    Some(words)
}

/// Runs the ex line `raw` (without its `:`).
pub fn execute(core: &mut Core, registry: &Registry, raw: &str) -> CommandResult {
    let (range, text) = parse_range(raw);
    if let Some(range) = &range {
        note_searched_patterns(core, range);
    }
    // a `:s` that fails leaves the last substitute and the last search as
    // they were, so a `&` or `:s//` later does not repeat the broken one
    let substituting = text.trim_start().starts_with(['s', '&']);
    let saved = substituting.then(|| {
        let editor = &core.editor;
        (
            editor.last_substitute.clone(),
            editor.search.query.clone(),
            editor.search.hidden,
        )
    });
    let result = execute_line(core, registry, raw, range, text);
    if result.is_err()
        && let Some((last_substitute, query, hidden)) = saved
    {
        core.editor.last_substitute = last_substitute;
        core.editor.search.query = query;
        core.editor.search.hidden = hidden;
    }
    result
}

/// [`execute`] after the range is read off: `raw` is the whole line, `text`
/// what follows `range`.
fn execute_line(
    core: &mut Core,
    registry: &Registry,
    raw: &str,
    range: Option<Range>,
    text: &str,
) -> CommandResult {
    let unknown = || CommandError::Unknown(raw.to_owned());
    if let Some(result) = global::run(core, registry, range.as_ref(), text) {
        return result;
    }
    // `:s` takes its pattern as typed: shlex would eat the backslashes
    let words = match substitute_line(core, text)? {
        Some(words) => words,
        None => split_words(text).ok_or_else(unknown)?,
    };
    let Some(name) = words.first().map(String::as_str) else {
        let Some(range) = range else {
            return Ok(());
        };
        // as in vim, a bare range moves to its last line (`:5`, `:1,3`, the
        // `.,.+2` that `3:` opens with)
        return goto_address(core, &range);
    };
    // `:1m$`, `:2t.`: the address is glued to the command
    let (name, glued) = split_glued_address(name);
    let glued_args: Vec<String>;
    let args = match glued {
        Some(address) => {
            glued_args = std::iter::once(address.to_owned())
                .chain(words[1..].iter().cloned())
                .collect();
            &glued_args[..]
        }
        None => &words[1..],
    };
    let id = registry.resolve_ex(name).map_err(|error| match error {
        // the command's name, not the line it heads
        CommandError::Unknown(_) => CommandError::Unknown(name.to_owned()),
        CommandError::DidYouMean { suggestions, .. } => CommandError::DidYouMean {
            name: name.to_owned(),
            suggestions,
        },
        error => error,
    })?;
    let entry = registry.entry(id);
    let argv = Argv::Words(args);
    let Some(range) = range else {
        return cmd::run(core, registry, id, None, argv);
    };
    let is_operator = entry.handler.kind() == CommandKind::Operator;
    if !is_operator && !entry.spec.takes_range {
        return Err(CommandError::Failed(format!(
            "{} does not accept a range",
            entry.spec.name
        )));
    }
    let Some(open) = core.documents.active_mut() else {
        return Ok(());
    };
    if open.document.subs.count() == 0 {
        return Ok(());
    }
    let (start, end) = range.lines(&core.editor, &open.document.subs)?;
    let subs = &mut open.document.subs;
    if start > end {
        return Err(CommandError::Failed(format!(
            "Invalid range: {},{}",
            start + 1,
            end + 1
        )));
    }
    if is_operator {
        // as in vim, `:j` on a single line joins it with the next
        let end = if &*entry.spec.name == "sub_merge" && start == end {
            (end + 1).min(subs.count() - 1)
        } else {
            end
        };
        subs.set_current(Some(start));
        return cmd::run_operator(core, registry, id, Span::To(end), None, argv);
    }
    // like vim, a range leaves no selection behind
    subs.selection = Some(Selection::range(start, end));
    let result = cmd::run(core, registry, id, None, argv);
    if let Some(open) = core.documents.active_mut() {
        open.document.subs.selection = None;
    }
    result
}

/// As in vim, a `/pat/` address makes `pat` the last search pattern (so
/// `:/foo/s//Z/` works): the last one the range names.
fn note_searched_patterns(core: &mut Core, range: &Range) {
    for address in [&range.start, &range.end] {
        if let Base::Search { pattern, .. } = &address.base
            && !pattern.is_empty()
        {
            // a slash in it would end the pattern of the search it becomes
            core.editor.search.query = pattern.replace('/', r"\/");
            core.editor.search.hidden = false;
        }
    }
}

/// `:m` and `:t` (and `:move`, `:copy`, `:co`) with their address written
/// right after: the command's name and the address.
fn split_glued_address(word: &str) -> (&str, Option<&str>) {
    for name in ["move", "copy", "co", "m", "t"] {
        if let Some(rest) = word.strip_prefix(name)
            && rest.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | '$' | '+' | '-'))
        {
            return (name, Some(rest));
        }
    }
    (word, None)
}

/// The words of a `:s` line: `substitute`, the pattern, the replacement
/// and the flags. A `~` in the replacement is the last one, an empty
/// pattern the last search, a `&` first among the flags keeps the last
/// flags, and `:s`, `:&` and `:&&` alone repeat the last `:s`. `None` for
/// any other line.
fn substitute_line(core: &mut Core, text: &str) -> Result<Option<Vec<String>>, CommandError> {
    if !text.trim_start().starts_with(['s', '&']) {
        return Ok(None);
    }
    let last = core.editor.last_substitute.clone();
    let with_last_flags = |flags: &str| match (flags.strip_prefix('&'), &last) {
        (Some(more), Some(last)) => format!("{}{more}", last.flags),
        _ => flags.to_owned(),
    };
    let words = if let Some([name, mut pattern, replacement, flags]) = substitute_words(text) {
        let replacement = expand_tilde(&replacement, last.as_ref().map_or("", |l| &l.replacement));
        if pattern_has_tilde(&pattern) {
            let previous = last
                .as_ref()
                .map(|l| l.replacement.as_str())
                .ok_or_else(|| CommandError::Failed("No previous substitute".to_owned()))?;
            pattern = expand_pattern_tilde(&pattern, previous);
        }
        last_search_pattern(core, &mut pattern)?;
        let flags = with_last_flags(&flags);
        vec![name, pattern, replacement, flags]
    } else if let Some(flags) = repeat_flags(text) {
        let last = last
            .as_ref()
            .ok_or_else(|| CommandError::Failed("No previous substitute".to_owned()))?;
        let flags = with_last_flags(&flags);
        vec![
            "substitute".to_owned(),
            last.pattern.clone(),
            last.replacement.clone(),
            flags,
        ]
    } else {
        return Ok(None);
    };
    core.editor.last_substitute = Some(LastSubstitute {
        pattern: words[1].clone(),
        replacement: words[2].clone(),
        flags: words[3].chars().filter(|c| "giI".contains(*c)).collect(),
    });
    Ok(Some(words))
}

/// Whether `pattern` has a `~` (not escaped) in it.
fn pattern_has_tilde(pattern: &str) -> bool {
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '~' => return true,
            _ => {}
        }
    }
    false
}

/// `pattern` with each `~` (not escaped) the previous replacement, matched
/// as text, as in vim.
fn expand_pattern_tilde(pattern: &str, previous: &str) -> String {
    let mut out = String::new();
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                out.push(c);
                out.extend(chars.next());
            }
            '~' => out.push_str(&regex::escape(previous)),
            c => out.push(c),
        }
    }
    out
}

/// `replacement` with each `~` (not escaped) the previous replacement.
fn expand_tilde(replacement: &str, previous: &str) -> String {
    let mut out = String::new();
    let mut chars = replacement.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                out.push(c);
                out.extend(chars.next());
            }
            '~' => out.push_str(previous),
            c => out.push(c),
        }
    }
    out
}

/// The flags of a `:s`, `:&` or `:&&` that repeats the last one.
fn repeat_flags(text: &str) -> Option<String> {
    let text = text.trim();
    let rest = if let Some(rest) = text.strip_prefix('&') {
        rest
    } else {
        let rest = text
            .strip_prefix("substitute")
            .or_else(|| text.strip_prefix('s'))?;
        if !(rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace() || c == '&')) {
            return None;
        }
        rest
    };
    let rest = rest.trim_start();
    // a first `&` keeps the last flags: `:&&`
    rest.chars()
        .all(|c| matches!(c, '&' | 'g' | 'i' | 'I' | 'n' | 'e'))
        .then(|| rest.to_owned())
}

/// As in vim, an empty `:s` pattern is the last search's, and a pattern
/// typed becomes the last search, for `n` and for the next `:s//`. A
/// search's column and offset (`/mako/@a/e`) are left out: `:s` edits text.
fn last_search_pattern(core: &mut Core, pattern: &mut String) -> CommandResult {
    let search = &mut core.editor.search;
    if pattern.is_empty() {
        if search.query.is_empty() {
            return Err(CommandError::Failed(
                "No previous regular expression".to_owned(),
            ));
        }
        // the column and offset a search typed are left out: `:s` edits
        // the focused column's text
        *pattern = parse_search(&search.query, search.backward)
            .map_or_else(|_| search.query.clone(), |spec| spec.pattern);
    } else {
        // a slash in it would end the pattern of the search it becomes
        search.query = pattern.replace('/', r"\/");
    }
    search.hidden = false;
    Ok(())
}

fn goto_address(core: &mut Core, range: &Range) -> CommandResult {
    if let Some(open) = core.documents.active_mut() {
        let subs = &mut open.document.subs;
        if subs.count() == 0 {
            return Ok(());
        }
        let (_, index) = range.lines(&core.editor, subs)?;
        let from = marks::cursor_pos(subs, &core.editor);
        let left = jump_from(subs, index, Moves::Jump);
        subs.goto(index);
        if let (Some(from), Some(_)) = (from, left) {
            marks::note_jump(&mut core.editor, from, true);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::{ArgError, Cx, Edit, Handler, Operator, ParseArgs, Spec, no_args};
    use crate::document::SubsNamespace;
    use crate::document::{Document, SubtitleLine};

    #[test]
    fn words_split_like_shlex() {
        let split = |raw| split_words(raw).unwrap();
        assert_eq!(
            split("set  a 'b c' \"d \\\" e\" f\\ g"),
            ["set", "a", "b c", "d \" e", "f g"]
        );
        assert_eq!(split("a''b \"\""), ["ab", ""]);
        assert_eq!(split("   "), Vec::<String>::new());
        assert_eq!(split_words("a 'open"), None);
        assert_eq!(split_words("a\\"), None);
    }

    /// Records what it was given into the first line's text.
    struct Note;
    impl ParseArgs for Note {
        type Args<'a> = Argv<'a>;
        fn parse<'a>(&self, argv: Argv<'a>) -> Result<Argv<'a>, ArgError> {
            Ok(argv)
        }
    }
    impl Edit for Note {
        fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, args: Argv<'_>) -> CommandResult {
            let subs = &mut cx.document()?.subs;
            let range = subs.effective_range();
            let text = format!("{range:?} {}", args.iter().collect::<Vec<_>>().join("|"));
            subs.insert_line(0, Some(SubtitleLine::with_text(&text)));
            Ok(())
        }
    }

    struct Delete;
    impl ParseArgs for Delete {
        type Args<'a> = ();
        fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
            no_args(argv)
        }
    }
    impl Operator for Delete {
        fn run(&self, cx: &mut Cx<'_>, span: Span, _: Option<u32>, (): ()) -> CommandResult {
            let subs = &mut cx.document()?.subs;
            let current = subs.current_sub().unwrap_or(0);
            let end = match span {
                Span::Doubled => current,
                Span::To(end) => end,
            };
            subs.delete_range(current.min(end), current.max(end));
            Ok(())
        }
    }

    fn setup(lines: usize) -> (Core, Registry) {
        let mut registry = Registry::new();
        registry
            .register(Spec::new("plain"), Handler::edit(Note))
            .unwrap();
        registry
            .register(Spec::new("noted").takes_range(), Handler::edit(Note))
            .unwrap();
        registry
            .register(
                Spec::new("sub_delete").alias("d"),
                Handler::operator(Delete),
            )
            .unwrap();
        let mut document = Document::new();
        document.subs = SubsNamespace::new(
            (0..lines)
                .map(|i| SubtitleLine::with_text(&i.to_string()))
                .collect(),
        );
        let mut core = Core::default();
        core.open(document);
        (core, registry)
    }

    fn texts(core: &Core) -> Vec<String> {
        let subs = &core.documents.active().unwrap().document.subs;
        subs.iter().map(|line| line.text.clone()).collect()
    }

    #[test]
    fn a_ranged_operator_deletes_the_lines_in_one_step() {
        let (mut core, registry) = setup(5);
        execute(&mut core, &registry, "2,3d").unwrap();
        assert_eq!(texts(&core), ["0", "3", "4"]);
        execute(&mut core, &registry, "$d").unwrap();
        assert_eq!(texts(&core), ["0", "3"]);
        assert_eq!(core.documents.active().unwrap().history.undo_len(), 2);
    }

    #[test]
    fn ranges_take_offsets_marks_and_searches() {
        let (mut core, registry) = setup(8);
        let mark = marks::pos_at(&core.documents.active().unwrap().document.subs, 2, 0);
        core.editor.marks.set('a', mark);
        let mark = marks::pos_at(&core.documents.active().unwrap().document.subs, 4, 0);
        core.editor.marks.set('b', mark);
        execute(&mut core, &registry, "'a,'bd").unwrap();
        assert_eq!(texts(&core), ["0", "1", "5", "6", "7"]);
        execute(&mut core, &registry, "1;+1d").unwrap();
        assert_eq!(texts(&core), ["5", "6", "7"]);
        execute(&mut core, &registry, "/6/d").unwrap();
        assert_eq!(texts(&core), ["5", "7"]);
        let error = execute(&mut core, &registry, "/nope/d").unwrap_err();
        assert_eq!(error.to_string(), "Pattern not found: nope");
        let error = execute(&mut core, &registry, "'zd").unwrap_err();
        assert_eq!(error.to_string(), "Mark not set");
    }

    #[test]
    fn a_plain_operator_acts_on_the_current_line() {
        let (mut core, registry) = setup(3);
        core.documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .set_current(Some(1));
        execute(&mut core, &registry, "sub_del").unwrap();
        assert_eq!(texts(&core), ["0", "2"]);
    }

    #[test]
    fn a_range_is_the_selection_for_one_run() {
        let (mut core, registry) = setup(4);
        execute(&mut core, &registry, "% noted 'a b' c").unwrap();
        assert_eq!(texts(&core)[0], "Some((0, 3)) a b|c");
        assert!(
            core.documents
                .active()
                .unwrap()
                .document
                .subs
                .selection
                .is_none()
        );
    }

    #[test]
    fn range_errors_and_unknown_commands() {
        let (mut core, registry) = setup(4);
        let error = |core: &mut Core, raw| execute(core, &registry, raw).unwrap_err().to_string();
        assert_eq!(
            error(&mut core, "1,2plain"),
            "plain does not accept a range"
        );
        assert_eq!(error(&mut core, "3,1d"), "Invalid range: 3,1");
        assert_eq!(
            error(&mut core, "frobnicate x"),
            "Unknown command: frobnicate"
        );
        assert_eq!(
            error(&mut core, "Plaim x"),
            "Unknown command: Plaim (did you mean :plain?)"
        );
        assert_eq!(
            error(&mut core, "plain 'open"),
            "Unknown command: plain 'open"
        );
        assert_eq!(texts(&core).len(), 4);
    }

    #[test]
    fn a_bare_address_moves_the_cursor() {
        let (mut core, registry) = setup(4);
        execute(&mut core, &registry, "3").unwrap();
        let current = |core: &Core| core.documents.active().unwrap().document.subs.current_sub();
        assert_eq!(current(&core), Some(2));
        execute(&mut core, &registry, "$").unwrap();
        assert_eq!(current(&core), Some(3));
        execute(&mut core, &registry, "").unwrap();
        assert_eq!(core.documents.active().unwrap().history.undo_len(), 0);
        for (raw, line) in [("1,2", 1), (".", 1), ("%", 3), (".-2,.-1", 2), ("2,2", 1)] {
            execute(&mut core, &registry, raw).unwrap();
            assert_eq!(current(&core), Some(line), "{raw}");
        }
    }
}
