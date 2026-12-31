//! Running a `:` line.
//!
//! The line is split into words as `shlex.split` does (POSIX quoting), an
//! optional range (`%`, `A`, `A,B` with numbers, `.` or `$`) is read off
//! the first word, and the command it names runs at the top level
//! ([`super::run`]), so each line is one undo step.
//!
//! Differences from Python: errors (an unknown command, a range the
//! command does not take) come back as [`CommandError`]s for the caller
//! to flash, where Python flashes them here. A bare address (`:5`, `:$`)
//! moves the cursor itself instead of running `goto_subtitle_number`,
//! which is not ported yet.

use crate::cmd::document::substitute_words;
use crate::cmd::{self, Argv, CommandError, CommandResult, Moves, Registry, Span};
use crate::document::subs_query::parse_search;
use crate::document::{Selection, SubsNamespace};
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

/// A range end as typed: a 1-based number, `.` or `$`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Address {
    Line(usize),
    Current,
    Last,
}

impl Address {
    fn parse(token: &str) -> Option<Self> {
        match token {
            "." => Some(Self::Current),
            "$" => Some(Self::Last),
            digits if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => {
                Some(Self::Line(digits.parse().unwrap_or(usize::MAX)))
            }
            _ => None,
        }
    }

    /// As a 0-based line index, clamped to the document.
    fn index(self, subs: &SubsNamespace) -> usize {
        match self {
            Self::Last => subs.count().saturating_sub(1),
            Self::Current => subs.current_sub().unwrap_or(0),
            Self::Line(number) => subs.clamp_index(number.saturating_sub(1)),
        }
    }
}

/// Reads a range off the front of `word`: the range and the rest.
fn split_range(word: &str) -> Option<((Address, Address), &str)> {
    if let Some(rest) = word.strip_prefix('%') {
        return Some(((Address::Line(1), Address::Last), rest));
    }
    let end_of = |text: &str| {
        if text.starts_with(['.', '$']) {
            1
        } else {
            text.bytes().take_while(u8::is_ascii_digit).count()
        }
    };
    let first = end_of(word);
    let start = Address::parse(&word[..first])?;
    let rest = &word[first..];
    if let Some(after) = rest.strip_prefix(',')
        && let Some(end) = Address::parse(&after[..end_of(after)])
    {
        return Some(((start, end), &after[end_of(after)..]));
    }
    Some(((start, start), rest))
}

/// Runs the ex line `raw` (without its `:`).
pub fn execute(core: &mut Core, registry: &Registry, raw: &str) -> CommandResult {
    let unknown = || CommandError::Unknown(raw.to_owned());
    // `:s` takes its pattern as typed: shlex would eat the backslashes
    let words = match substitute_words(raw) {
        Some(mut words) => {
            last_search_pattern(core, &mut words[1])?;
            words.into()
        }
        None => split_words(raw).ok_or_else(unknown)?,
    };
    let Some(first) = words.first() else {
        return Ok(());
    };
    let (range, name, args) = match split_range(first) {
        None => (None, first.as_str(), &words[1..]),
        Some((range, rest)) if !rest.is_empty() => (Some(range), rest, &words[1..]),
        Some((range, _)) if words.len() >= 2 => (Some(range), words[1].as_str(), &words[2..]),
        // like Python, only a single address moves the cursor (`:5`, `:$`)
        Some(((address, _), _)) if !first.contains([',', '%']) => {
            return goto_address(core, address, raw);
        }
        Some(_) => return Err(unknown()),
    };
    let id = registry.resolve_ex(name).map_err(|error| match error {
        CommandError::Unknown(_) => unknown(),
        error => error,
    })?;
    let entry = registry.entry(id);
    let argv = Argv::Words(args);
    let Some((start, end)) = range else {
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
    let subs = &mut open.document.subs;
    if subs.count() == 0 {
        return Ok(());
    }
    let (start, end) = (start.index(subs), end.index(subs));
    if start > end {
        return Err(CommandError::Failed(format!(
            "Invalid range: {},{}",
            start + 1,
            end + 1
        )));
    }
    if is_operator {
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

fn goto_address(core: &mut Core, address: Address, raw: &str) -> CommandResult {
    if address == Address::Current {
        return Err(CommandError::Unknown(raw.to_owned()));
    }
    if let Some(open) = core.documents.active_mut() {
        let subs = &mut open.document.subs;
        let index = address.index(subs);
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

    #[test]
    fn ranges_read_off_the_first_word() {
        let line = Address::Line;
        assert_eq!(split_range("%d"), Some(((line(1), Address::Last), "d")));
        assert_eq!(split_range("2,$d"), Some(((line(2), Address::Last), "d")));
        assert_eq!(
            split_range(".d"),
            Some(((Address::Current, Address::Current), "d"))
        );
        assert_eq!(split_range("5"), Some(((line(5), line(5)), "")));
        assert_eq!(split_range("3,x"), Some(((line(3), line(3)), ",x")));
        assert_eq!(split_range("set"), None);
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
            "Unknown command: frobnicate x"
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
        for raw in ["%", "1,2", ".", "2,2"] {
            let error = execute(&mut core, &registry, raw).unwrap_err();
            assert_eq!(error, CommandError::Unknown(raw.to_owned()));
        }
        assert_eq!(current(&core), Some(3));
    }
}
