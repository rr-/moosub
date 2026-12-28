//! `moosub.regex`: regular expressions with Unicode classes and
//! lookaround, which Lua's patterns lack and the lint rules need.
//! `fancy-regex` runs them: a backtracking engine over Rust's `regex`
//! syntax, with its own limit on how far a match may backtrack.

use fancy_regex::{Captures, Regex};
use mlua::{Lua, MetaMethod, Table, UserData, UserDataMethods, Value};

use crate::api::{Class, Group, Scope, lua_api, lua_fields};

/// The `moosub.regex` module.
pub(crate) const REGEX: Group = Group {
    title: "Regular expressions",
    module: "moosub.regex",
    doc: "Regular expressions in the syntax of Rust's `regex` crate (see \
          its documentation for the full list), with lookahead and \
          lookbehind (`(?<=a)b`, `a(?!b)`) and backreferences (`(\\w)\\1`) \
          added. Matching is on Unicode text: `\\w`, `\\p{L}` and `\\d` \
          are Unicode's, and `.` is one character. Positions are bytes, \
          counted from 1 and inclusive, as `string.find` gives them, so \
          `text:sub(m.start, m.last)` is `m.text`. A match that backtracks \
          too far raises an error instead of running on.",
    aliases: &[],
    fields: &[],
    classes: &[
        Class {
            name: "moosub.Regex",
            scope: Scope::Plugin,
            since: 1,
            doc: "A compiled regular expression.",
            fields: &[],
            methods: lua_api! {
                /// The first match at or after byte `init`.
                fn "find"(
                    /// The text to search.
                    text: "string",
                    /// Where to start, from 1 (1). Lookbehind still sees the text before it.
                    init: "integer?",
                ) -> (
                    /// The match; nil when there is none.
                    match: "moosub.Match?",
                )
                errors "When the match backtracks too far."
                example r#"local m = moosub.regex.compile("(?<=\\S) {2,}(?=\\S)"):find("a  b")
            -- m.start == 2, m.last == 3"#
                scope Plugin since 1;

                /// Every match, one after the other, none overlapping.
                fn "find_all"(
                    /// The text to search.
                    text: "string",
                ) -> (
                    /// The matches, in order; empty when there are none.
                    matches: "moosub.Match[]",
                )
                errors "When the match backtracks too far."
                example r#"for _, m in ipairs(moosub.regex.compile("\\p{Lu}+"):find_all(text)) do
  print(m.start, m.text)
end"#
                scope Plugin since 1;

                /// Whether the text has a match.
                fn "test"(
                    /// The text to search.
                    text: "string",
                ) -> (
                    /// True when something matches.
                    found: "boolean",
                )
                errors "When the match backtracks too far."
                scope Plugin since 1;

                /// The text with its matches replaced.
                ///
                /// In `with`, `$1` and `${name}` are the match's groups
                /// and `$$` is a `$`.
                fn "replace"(
                    /// The text to change.
                    text: "string",
                    /// What goes in place of each match.
                    with: "string",
                    /// Replace this many matches at most (all).
                    limit: "integer?",
                ) -> (
                    /// The new text.
                    text: "string",
                )
                errors "When the match backtracks too far."
                example r#"local plain = moosub.regex.compile("\\{[^}]*\\}"):replace(line.text, "")"#
                scope Plugin since 1;
            },
        },
        Class {
            name: "moosub.Match",
            scope: Scope::Plugin,
            since: 1,
            doc: "One match of a regular expression.",
            fields: lua_fields![scope Plugin since 1;
                /// The first byte, from 1.
                start: "integer",
                /// The last byte, inclusive; `start - 1` for an empty match.
                last: "integer",
                /// The matched text.
                text: "string",
                /// The groups by number, from 1: their text, or `false` for
                /// one that took no part in the match.
                groups: "(string|false)[]",
                /// The named groups' text, `(?<name>...)`; a name whose group
                /// took no part is left out.
                named: "table<string, string>";
            scope Plugin since 7;
                /// The same as `start`, as `moosub.Span` and the other ranges
                /// call their first number.
                first: "integer",
            ],
            methods: &[],
        },
    ],
    functions: lua_api! {
        /// Compiles a regular expression.
        fn "moosub.regex.compile"(
            /// The pattern.
            pattern: "string",
            /// Flags, any of `i` (ignore case), `m` (`^` and `$` match at
            /// each line), `s` (`.` matches a newline) and `x` (spaces and
            /// `#` comments in the pattern are ignored).
            flags: "string?",
        ) -> (
            /// The expression, to match as often as needed.
            regex: "moosub.Regex",
        )
        errors "When the pattern is invalid, saying where, or a flag is unknown."
        example r#"local rule = moosub.regex.compile("(?<![\\w-])(\\w+)\\s+\\1(?![\\w-])", "i")"#
        scope Plugin since 1
        = |lua, _| {
            let compile = lua.create_function(|_, (pattern, flags): (String, Option<String>)| {
                let flags = flags.unwrap_or_default();
                if let Some(bad) = flags.chars().find(|c| !"imsx".contains(*c)) {
                    return Err(mlua::Error::runtime(format!("regex: unknown flag {bad:?}")));
                }
                let source = if flags.is_empty() {
                    pattern
                } else {
                    format!("(?{flags}){pattern}")
                };
                let regex = Regex::new(&source)
                    .map_err(|e| mlua::Error::runtime(format!("regex: {e}")))?;
                Ok(Compiled(regex))
            })?;
            Ok(Value::Function(compile))
        };
    },
};

/// A compiled expression, as Lua holds it.
struct Compiled(Regex);

fn failed(error: &fancy_regex::Error) -> mlua::Error {
    mlua::Error::runtime(format!("regex: {error}"))
}

/// `captures` as a Lua `moosub.Match`; `None` when group 0 is missing.
fn match_table(lua: &Lua, regex: &Regex, captures: &Captures<'_, str>) -> mlua::Result<Table> {
    let whole = captures.get(0).expect("group 0 always takes part");
    let table = lua.create_table_with_capacity(0, 6)?;
    table.set("start", whole.start() + 1)?;
    table.set("first", whole.start() + 1)?;
    table.set("last", whole.end())?;
    table.set("text", whole.as_str())?;
    let groups = lua.create_table()?;
    for at in 1..captures.len() {
        match captures.get(at) {
            Some(group) => groups.raw_set(at, group.as_str())?,
            None => groups.raw_set(at, false)?,
        }
    }
    table.set("groups", groups)?;
    let named = lua.create_table()?;
    for name in regex.capture_names().flatten() {
        if let Some(group) = captures.name(name) {
            named.set(name, group.as_str())?;
        }
    }
    table.set("named", named)?;
    Ok(table)
}

impl UserData for Compiled {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method(
            "find",
            |lua, this, (text, init): (mlua::String, Option<i64>)| {
                let text = text.to_str()?;
                let at = usize::try_from(init.unwrap_or(1) - 1)
                    .map_err(|_| mlua::Error::runtime("regex: init must be 1 or more"))?;
                if at > text.len() || !text.is_char_boundary(at) {
                    return Ok(None);
                }
                match this
                    .0
                    .captures_from_pos(&*text, at)
                    .map_err(|e| failed(&e))?
                {
                    Some(captures) => Ok(Some(match_table(lua, &this.0, &captures)?)),
                    None => Ok(None),
                }
            },
        );
        methods.add_method("find_all", |lua, this, text: mlua::String| {
            let text = text.to_str()?;
            let found = lua.create_table()?;
            for captures in this.0.captures_iter(&*text) {
                found.push(match_table(
                    lua,
                    &this.0,
                    &captures.map_err(|e| failed(&e))?,
                )?)?;
            }
            Ok(found)
        });
        methods.add_method("test", |_, this, text: mlua::String| {
            this.0.is_match(&*text.to_str()?).map_err(|e| failed(&e))
        });
        methods.add_method(
            "replace",
            |_, this, (text, with, limit): (mlua::String, String, Option<usize>)| {
                let text = text.to_str()?;
                let limit = limit.unwrap_or(0);
                Ok(this
                    .0
                    .try_replacen(&text, limit, with.as_str())
                    .map_err(|e| failed(&e))?
                    .into_owned())
            },
        );
        methods.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(format!("regex({})", this.0.as_str()))
        });
    }
}

#[cfg(test)]
mod tests {
    use mlua::Lua;

    use crate::api::{InstallCx, Scope, moosub_table};

    fn eval<T: mlua::FromLua>(source: &str) -> mlua::Result<T> {
        let lua = Lua::new();
        let cx = InstallCx {
            scope: Scope::Plugin,
            config_dir: None,
        };
        lua.globals()
            .set("moosub", moosub_table(&lua, &cx).expect("table"))
            .expect("global");
        lua.load(source).eval()
    }

    #[test]
    fn lookaround_and_unicode_classes_match() {
        let found: String = eval(
            r#"local re = moosub.regex.compile("(?<=\\S) {2,}(?=\\S)")
            local m = re:find("a  b")
            return m.start .. "-" .. m.last .. ":" .. #m.text"#,
        )
        .unwrap();
        assert_eq!(found, "2-3:2");
        let words: i64 =
            eval(r#"return #moosub.regex.compile("\\p{L}+"):find_all("héllo wörld ん")"#).unwrap();
        assert_eq!(words, 3);
    }

    #[test]
    fn positions_are_bytes_and_find_resumes_at_init() {
        let ok: bool = eval(
            r#"local m = moosub.regex.compile("b"):find("éb")
            local again = moosub.regex.compile("b"):find("bab", 2)
            local past = moosub.regex.compile("b"):find("é", 2)
            return m.start == 3 and m.first == m.start and m.last == 3
              and again.start == 3 and past == nil"#,
        )
        .unwrap();
        assert!(ok);
    }

    #[test]
    fn groups_names_and_replacements() {
        let ok: bool = eval(
            r#"local re = moosub.regex.compile("(?<w>\\w+)(-)?(x)?")
            local m = re:find("ab-")
            local r = moosub.regex.compile("(\\w)\\s+\\1", "i"):replace("a A b b", "<$1>")
            return m.groups[1] == "ab" and m.groups[2] == "-" and m.groups[3] == false
              and m.named.w == "ab" and r == "<a> <b>"
              and moosub.regex.compile("a"):replace("aaa", "b", 2) == "bba"
              and moosub.regex.compile("A", "i"):test("xa")"#,
        )
        .unwrap();
        assert!(ok);
    }

    #[test]
    fn invalid_patterns_and_flags_raise() {
        for source in [
            r#"moosub.regex.compile("(")"#,
            r#"moosub.regex.compile("a", "z")"#,
        ] {
            assert!(eval::<mlua::Value>(source).is_err(), "{source}");
        }
    }
}
