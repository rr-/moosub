//! `:s/pattern/replacement/flags`.
//!
//! Search and replace in the column being edited (the text, the note, the actor or the style), with plain regexes (not
//! vim's dialect): `\.` is a dot, `(...)` a group, `\1` or `\g<name>` a
//! group in the replacement, and `\n` a hand break. The pattern is read
//! as a search query is: smartcase, `\c`, `\C`, `\V`, `\<`, `\>` and
//! `\v`. Flags: `g` replaces every match in a line, not just the first;
//! `i` ignores case and `I` matches it, whatever the pattern says. Without a
//! range it works on the current line (or the selection); `:%s` on every
//! line. As in vim, an empty pattern (`:s//x/`) is the last search's, and
//! a pattern typed becomes the last search.
//!
//! Differences from Python: patterns are the `regex` crate's, which has
//! Python's syntax for what both have but no backreferences or
//! lookaround (such a pattern is a bad regex). The pattern and the
//! replacement are checked as the command's arguments, so a bad one is an
//! argument error and makes no undo step; so is an unknown flag, and
//! "pattern not found" is an error, as in vim, not a flash.

use std::borrow::Cow;

use regex::{Captures, Regex};

use crate::cmd::ArgError;
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::document::Selection;
use crate::document::subs_query::compile_pattern;
use crate::field_edit::FieldName;

/// The words ex runs for a `:s` line (`s#a#b#g`, its range already read
/// off): `substitute`, then the pattern, the replacement and the flags, split
/// off as typed (shlex would eat the regex's backslashes). `None` when
/// `raw` is no `:s` line.
pub(crate) fn substitute_words(raw: &str) -> Option<[String; 4]> {
    let rest = raw.trim().strip_prefix('s')?;
    let rest = rest.strip_prefix("ubstitute").unwrap_or(rest);
    let delimiter = rest.chars().next()?;
    if delimiter.is_alphanumeric() || delimiter == '_' || delimiter.is_whitespace() {
        return None;
    }
    if delimiter == '\\' {
        return None;
    }
    let [pattern, replacement, flags] = split_substitute(delimiter, &rest[delimiter.len_utf8()..]);
    Some(["substitute".to_owned(), pattern, replacement, flags])
}

/// `pattern`, `replacement` and `flags` out of what follows `:s/`; a
/// backslash before the delimiter makes it literal, every other backslash
/// is left for the regex.
fn split_substitute(delimiter: char, body: &str) -> [String; 3] {
    let mut parts: [String; 3] = Default::default();
    let mut part = 0;
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(next) if next == delimiter => parts[part].push(next),
                Some(next) => {
                    parts[part].push('\\');
                    parts[part].push(next);
                }
                None => parts[part].push('\\'),
            },
            c if c == delimiter && part < 2 => part += 1,
            c => parts[part].push(c),
        }
    }
    parts
}

/// One piece of a replacement template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Piece<'a> {
    Text(&'a str),
    Char(char),
    Group(usize),
}

/// Reads Python's `re.sub` template syntax: `\0` (the whole match), `\1` to `\9` (one digit: `\10` is `\1` and a `0`, as in vim), `\g<1>`,
/// `\g<name>`, `&` (the whole match, `\&` a literal one), the escapes `\n \t \r \a \b \f \v \\`; another escaped
/// ASCII letter is an error, any other escaped character stays as typed.
fn parse_template<'a>(regex: &Regex, template: &'a str) -> Result<Vec<Piece<'a>>, ArgError> {
    let groups = regex.captures_len();
    let group = |index: usize| {
        if index < groups {
            Ok(Piece::Group(index))
        } else {
            Err(ArgError::Invalid(format!(
                "invalid group reference {index}"
            )))
        }
    };
    let mut pieces = Vec::new();
    let mut rest = template;
    while let Some(at) = rest.find('\\') {
        push_text(&mut pieces, &rest[..at]);
        let escaped = &rest[at + 1..];
        let mut chars = escaped.chars();
        let Some(c) = chars.next() else {
            return Err(ArgError::Invalid("bad escape (end of pattern)".to_owned()));
        };
        let mut used = c.len_utf8();
        let piece = match c {
            'n' => Piece::Char('\n'),
            't' => Piece::Char('\t'),
            'r' => Piece::Char('\r'),
            'a' => Piece::Char('\x07'),
            'b' => Piece::Char('\x08'),
            'f' => Piece::Char('\x0c'),
            'v' => Piece::Char('\x0b'),
            '\\' => Piece::Char('\\'),
            '&' | '~' => Piece::Char(c),
            '0'..='9' => group(usize::from(c as u8 - b'0'))?,
            'g' => {
                let name = escaped[1..]
                    .strip_prefix('<')
                    .and_then(|name| name.split_once('>'))
                    .map(|(name, _)| name)
                    .ok_or_else(|| ArgError::Invalid("missing group name".to_owned()))?;
                used = name.len() + 3;
                match name.parse::<usize>() {
                    Ok(index) => group(index)?,
                    Err(_) => regex
                        .capture_names()
                        .position(|found| found == Some(name))
                        .map(Piece::Group)
                        .ok_or_else(|| ArgError::Invalid(format!("unknown group name '{name}'")))?,
                }
            }
            c if c.is_ascii_alphabetic() => {
                return Err(ArgError::Invalid(format!("bad escape \\{c}")));
            }
            _ => Piece::Text(&rest[at..at + 1 + used]),
        };
        pieces.push(piece);
        rest = &escaped[used..];
    }
    push_text(&mut pieces, rest);
    Ok(pieces)
}

/// Adds `text` to `pieces`, an unescaped `&` in it being the match.
fn push_text<'a>(pieces: &mut Vec<Piece<'a>>, text: &'a str) {
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        if at > 0 {
            pieces.push(Piece::Text(&rest[..at]));
        }
        pieces.push(Piece::Group(0));
        rest = &rest[at + 1..];
    }
    if !rest.is_empty() {
        pieces.push(Piece::Text(rest));
    }
}

/// A checked `:s`: the regex, the template, and whether to replace every
/// match.
pub(super) struct Substitution<'a> {
    pattern: &'a str,
    regex: Regex,
    template: Vec<Piece<'a>>,
    global: bool,
    /// `n`: count the matches, change nothing.
    count_only: bool,
    /// `e`: a pattern that is not found is no error.
    quiet: bool,
}

impl Substitution<'_> {
    /// `text` with the matches replaced, and how many were.
    fn apply<'t>(&self, text: &'t str) -> (Cow<'t, str>, usize) {
        // `replacen` allocates its captures even when nothing matches
        if !self.regex.is_match(text) {
            return (Cow::Borrowed(text), 0);
        }
        let mut found = 0;
        let replaced =
            self.regex
                .replacen(text, usize::from(!self.global), |caps: &Captures<'_>| {
                    found += 1;
                    let mut out = String::new();
                    for piece in &self.template {
                        match *piece {
                            Piece::Text(text) => out.push_str(text),
                            Piece::Char(c) => out.push(c),
                            Piece::Group(index) => {
                                out.push_str(caps.get(index).map_or("", |group| group.as_str()));
                            }
                        }
                    }
                    out
                });
        (replaced, found)
    }
}

#[derive(Default)]
pub(super) struct Substitute;

command!(
    Substitute,
    AsEdit,
    "substitute",
    "replace a regex in the subtitles' text (:s/pattern/replacement/gi)",
    takes_range
);

impl ParseArgs for Substitute {
    type Args<'a> = Substitution<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Substitution<'a>, ArgError> {
        let pattern = argv
            .get(0)
            .ok_or_else(|| ArgError::Invalid("expected a pattern".to_owned()))?;
        let replacement = argv.get(1).unwrap_or_default();
        let flags = argv.get(2).unwrap_or_default();
        if let Some(word) = argv.get(3) {
            return Err(ArgError::Unexpected(word.to_owned()));
        }
        let mut unknown: Vec<char> = flags
            .chars()
            .filter(|c| !matches!(c, 'g' | 'i' | 'I' | 'n' | 'e'))
            .collect();
        if !unknown.is_empty() {
            unknown.sort_unstable();
            unknown.dedup();
            return Err(ArgError::Invalid(format!(
                "unknown flags: {}",
                String::from_iter(unknown)
            )));
        }
        // the last of `i` and `I` wins
        let ignore_case = flags.chars().rev().find_map(|flag| match flag {
            'i' => Some(true),
            'I' => Some(false),
            _ => None,
        });
        let regex = compile_pattern(pattern, ignore_case)
            .map_err(|error| ArgError::Invalid(format!("bad regex: {error}")))?;
        let template = parse_template(&regex, replacement)
            .map_err(|error| ArgError::Invalid(format!("bad replacement: {error}")))?;
        Ok(Substitution {
            pattern,
            regex,
            template,
            global: flags.contains('g'),
            count_only: flags.contains('n'),
            quiet: flags.contains('e'),
        })
    }
}

impl Edit for Substitute {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, args: Substitution<'_>) -> CommandResult {
        // the column being edited
        let field = cx.editor_mut().modal.normal_field;
        let subs = &mut cx.document()?.subs;
        if subs.count() == 0 {
            return Ok(());
        }
        let current = subs.current_sub().map(|index| [index]);
        let indices: &[usize] = match (&subs.selection, &current) {
            (Some(selection), _) => selection.ordered_indices(),
            (None, Some(current)) => current,
            (None, None) => return Ok(()),
        };
        let (mut replacements, mut changed) = (0, Vec::new());
        for &index in indices {
            let line = subs.line(index);
            let (text, found) = args.apply(match field {
                FieldName::Text => &line.text,
                FieldName::Note => &line.note,
                FieldName::Actor => &line.actor,
                FieldName::Style => &line.style,
            });
            if found > 0 {
                replacements += found;
                changed.push((index, text.into_owned()));
            }
        }
        if changed.is_empty() {
            if args.quiet {
                return Ok(());
            }
            return Err(CommandError::Failed(format!(
                "pattern not found: {}",
                args.pattern
            )));
        }
        let lines = changed.len();
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        if args.count_only {
            cx.editor_mut().flash(format!(
                "{replacements} match{} on {lines} line{}",
                if replacements == 1 { "" } else { "es" },
                plural(lines)
            ));
            return Ok(());
        }
        for (index, text) in changed {
            let line = subs.line_mut(index);
            match field {
                FieldName::Text => line.text = text,
                FieldName::Note => line.note = text,
                FieldName::Actor => line.actor = text,
                FieldName::Style => line.style = text.into(),
            }
        }
        cx.run("enter_mode", None, Argv::Strs(&["normal"]))?;
        cx.editor_mut().flash(format!(
            "{replacements} substitution{} on {lines} line{}",
            plural(replacements),
            plural(lines)
        ));
        Ok(())
    }
}

/// `&` and `g&`: the last `:s` again, with its flags, on the current
/// line or (`--all`) on every line.
#[derive(Default)]
pub(super) struct RepeatSubstitute;

command!(
    RepeatSubstitute,
    AsEdit,
    "repeat_substitute",
    "repeat the last :s with its flags, on this line or (--all) on every line"
);

impl ParseArgs for RepeatSubstitute {
    type Args<'a> = bool;

    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        match (argv.get(0), argv.len()) {
            (None, 0) => Ok(false),
            (Some("--all"), 1) => Ok(true),
            _ => Err(ArgError::Invalid("expected --all or nothing".to_owned())),
        }
    }
}

impl Edit for RepeatSubstitute {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, all: bool) -> CommandResult {
        let Some(last) = cx.editor_mut().last_substitute.clone() else {
            return Err(CommandError::Failed("No previous substitute".to_owned()));
        };
        let words = [last.pattern, last.replacement, last.flags];
        if !all {
            return cx.run("substitute", None, Argv::Words(&words));
        }
        let subs = &mut cx.document()?.subs;
        if subs.count() == 0 {
            return Ok(());
        }
        subs.selection = Some(Selection::range(0, subs.count() - 1));
        let result = cx.run("substitute", None, Argv::Words(&words));
        cx.document()?.subs.selection = None;
        result
    }
}

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<Substitute>()?;
    registry.add::<RepeatSubstitute>()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::Registry;
    use crate::cmd::testing::{ex, setup, texts};
    use crate::session::Core;

    fn with_texts(lines: &[&str]) -> (Core, Registry) {
        let (mut core, registry) = setup(lines.len());
        let subs = &mut core.documents.active_mut().unwrap().document.subs;
        for (index, text) in lines.iter().enumerate() {
            subs.line_mut(index).text = (*text).to_owned();
        }
        (core, registry)
    }

    #[test]
    fn substitutes() {
        let cases: [(&[&str], &[&str], &[&str]); 35] = [
            // & is the match, ~ the last replacement, \& a literal &
            (&["a b"], &["s/a/<&>/"], &["<a> b"]),
            (&["a b"], &["s/a/x/", "s/b/~~/"], &["x xx"]),
            (&["a"], &[r"s/a/\&/"], &["&"]),
            // ~ in a pattern is the last replacement, matched as text
            (&["a x.y"], &["s/a/x.y/", "s/~/Z/"], &["Z x.y"]),
            (&["a ~"], &[r"s/a/b/", r"s/\~/Z/"], &["b Z"]),
            // \0 is the whole match, \10 is \1 and a 0
            (&["ab"], &[r"s/ab/[\0]/"], &["[ab]"]),
            (&["ab"], &[r"s/(a)b/\10/"], &["a0"]),
            // :s and :& repeat without the flags, :&& with them
            (&["a a", "a a"], &["s/a/x/g", "2s"], &["x x", "x a"]),
            (&["a a", "a a"], &["s/a/x/g", "2&&"], &["x x", "x x"]),
            // :substitute is :s spelled out, repeating too
            (&["a b"], &["substitute/a/x/"], &["x b"]),
            (
                &["a a", "a a"],
                &["s/a/x/g", "2substitute"],
                &["x x", "x a"],
            ),
            (
                &["a a", "a a"],
                &["s/a/x/g", "2substitute &"],
                &["x x", "x x"],
            ),
            (&["a a", "a a"], &["s/a/x/g", "2&g"], &["x x", "x x"]),
            // e is silent, n only counts
            (&["a"], &["s/z/y/e"], &["a"]),
            (&["a a"], &["s/a/x/gn"], &["a a"]),
            // & and g& as commands, with the last flags
            (
                &["a a", "a a"],
                &["s/a/x/g", "2", "repeat_substitute"],
                &["x x", "x x"],
            ),
            (
                &["a", "a", "a"],
                &["s/a/b/", "repeat_substitute --all"],
                &["b", "b", "b"],
            ),
            (
                &["Wait... what...", "No.", "Hmm..."],
                &[r"%s/\.\.\./…/g"],
                &["Wait… what…", "No.", "Hmm…"],
            ),
            (&["a a a"], &["s/a/b/"], &["b a a"]),
            (&["x", "x"], &["s/x/y/"], &["y", "x"]),
            (
                &["Hello World", "one two"],
                &[r"%s/(\w+) (\w+)/\2\n\1/", "%s/WORLD/earth/i"],
                &["earth\nHello", "two\none"],
            ),
            (&["a", "a", "a"], &["2,$s/a/b/"], &["a", "b", "b"]),
            (&["a", "a", "a"], &["2s/a/b/"], &["a", "b", "a"]),
            (&["a", "a", "a"], &["$s/a/b/"], &["a", "a", "b"]),
            (&["a", "a", "a"], &[".s/a/b/"], &["b", "a", "a"]),
            (&["a/b"], &[r"s#/#\##"], &["a#b"]),
            (&["ab"], &[r"s/(?P<x>a)/[\g<x>\g<0>]/"], &["[aa]b"]),
            (&["a.b"], &[r"s/\./\\/"], &[r"a\b"]),
            // an empty pattern is the last one, a typed one's included
            (&["a b a"], &["s/a/x/", "s//y/"], &["x b y"]),
            // case as in a search, unless a flag says otherwise
            (&["Foo foo"], &["s/foo/x/"], &["x foo"]),
            (&["Foo foo"], &["s/Foo/x/g"], &["x foo"]),
            (&["Foo foo"], &[r"s/\Cfoo/x/"], &["Foo x"]),
            (&["Foo foo"], &["s/foo/x/I"], &["Foo x"]),
            (&["Foo foo"], &["s/FOO/x/gi"], &["x x"]),
            (&["cat category"], &[r"s/\<cat\>\c/x/g"], &["x category"]),
        ];
        for (lines, commands, expected) in cases {
            let (mut core, registry) = with_texts(lines);
            for command in commands {
                ex(&mut core, &registry, command);
            }
            assert_eq!(texts(&core), expected, "{commands:?}");
        }
    }

    #[test]
    fn refusals_change_nothing_and_say_why() {
        let cases = [
            ("s/(/x/", "substitute: bad regex: "),
            ("s/a/x/q", "substitute: unknown flags: q"),
            (
                r"s/a/\2/",
                "substitute: bad replacement: invalid group reference 2",
            ),
            ("s/z/x/", "pattern not found: z"),
            ("s//x/", "No previous regular expression"),
        ];
        for (command, message) in cases {
            let (mut core, registry) = with_texts(&["abc"]);
            ex(&mut core, &registry, command);
            assert_eq!(texts(&core), ["abc"], "{command}");
            let flash = core.editor.flash.clone().unwrap_or_default();
            assert!(flash.starts_with(message), "{command}: {flash}");
        }
    }

    #[test]
    fn a_failed_substitute_keeps_the_last_one_and_the_last_search() {
        let (mut core, registry) = with_texts(&["abc"]);
        ex(&mut core, &registry, "s/a/x/");
        for command in ["s/(/y/", "s/z/y/", "s/b/y/q"] {
            ex(&mut core, &registry, command);
        }
        let last = core.editor.last_substitute.clone().unwrap();
        assert_eq!(
            (last.pattern.as_str(), last.replacement.as_str()),
            ("a", "x")
        );
        assert_eq!(core.editor.search.query, "a");
    }

    #[test]
    fn substitute_edits_the_column_being_edited() {
        let (mut core, registry) = with_texts(&["abc", "abc"]);
        let subs = &mut core.documents.active_mut().unwrap().document.subs;
        subs.line_mut(0).note = "abc".to_owned();
        subs.line_mut(0).actor = "abc".to_owned();
        core.editor.modal.normal_field = FieldName::Note;
        ex(&mut core, &registry, "s/b/X/");
        core.editor.modal.normal_field = FieldName::Actor;
        ex(&mut core, &registry, "s/c/Y/");
        let line = core.documents.active().unwrap().document.subs.line(0);
        assert_eq!(
            (&*line.text, &*line.note, &*line.actor),
            ("abc", "aXc", "abY")
        );
    }

    #[test]
    fn a_pattern_address_is_the_last_search() {
        let (mut core, registry) = with_texts(&["a", "foo", "foo"]);
        ex(&mut core, &registry, "/foo/s//Z/");
        assert_eq!(texts(&core), ["a", "Z", "foo"]);
        assert_eq!(core.editor.search.query, "foo");
    }

    #[test]
    fn an_empty_pattern_is_the_last_search_without_its_column_and_offset() {
        let (mut core, registry) = with_texts(&["one two one"]);
        "one/@a/e".clone_into(&mut core.editor.search.query);
        ex(&mut core, &registry, "s//1/g");
        assert_eq!(texts(&core), ["1 two 1"]);
    }

    #[test]
    fn an_empty_pattern_is_the_last_search() {
        let (mut core, registry) = with_texts(&["one two one"]);
        "one".clone_into(&mut core.editor.search.query);
        ex(&mut core, &registry, "s//1/g");
        assert_eq!(texts(&core), ["1 two 1"]);
        ex(&mut core, &registry, "s/two/2/");
        assert_eq!(core.editor.search.query, "two");
    }

    #[test]
    fn counts_in_the_flash_and_is_one_undo_step() {
        let (mut core, registry) = with_texts(&["a a", "a"]);
        ex(&mut core, &registry, "%s/a/b/g");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("3 substitutions on 2 lines")
        );
        ex(&mut core, &registry, "undo");
        assert_eq!(texts(&core), ["a a", "a"]);
    }

    #[test]
    fn split_keeps_regex_backslashes() {
        let cases = [
            (r"\.\.\./…/g", [r"\.\.\.", "…", "g"]),
            ("a/b", ["a", "b", ""]),
            (r"a\/b/c/", ["a/b", "c", ""]),
        ];
        for (body, expected) in cases {
            assert_eq!(split_substitute('/', body), expected, "{body}");
        }
    }
}
