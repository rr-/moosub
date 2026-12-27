//! Port of `reach_digest` in bubblesub2/scripting.py: which part of the
//! scripts a call depends on, so editing one function doesn't throw away
//! what the others made.
//!
//! Python walks the module's AST; this splits the scripts into top-level
//! statements with a tokenizer. A statement starts after a top-level
//! `;`, or at a token that can start one (a name or a keyword like
//! `local`) after a token that ends an expression, outside any block or
//! bracket. A statement defines names (`function name`, `local function
//! name`, `local a, b =`, `a, t.x =`, `function name.field`); the
//! others (a call, a loop) run whenever the scripts load, so every call
//! reaches them. So does an assignment whose values run code that can
//! assign globals of its own (`x = (function() y = 1 end)()`): any
//! `function` or `do` in them but a lone function expression. A call
//! reaches its function's statements and, in turn, those of every
//! top-level name they mention.
//!
//! The whole source is the answer when it doesn't tokenize, when no
//! statement defines the name, or when a reached statement can name
//! things the tokens don't show (`_G`, `_ENV`, `load`, `rawget`, ...).

use std::collections::BTreeSet;
use std::ops::Range;

use moosub_core::scripting::source_digest;

/// Names through which code reaches a global without spelling it.
const DYNAMIC: &[&str] = &[
    "_G",
    "_ENV",
    "load",
    "loadstring",
    "dofile",
    "require",
    "rawget",
    "rawset",
    "getfenv",
    "setfenv",
    "debug",
];

/// The digest of what calling `name` in `source` depends on.
pub fn reach_digest(source: &str, name: &str) -> String {
    let Some(tokens) = tokenize(source) else {
        return source_digest(source);
    };
    reached(&tokens, name).map_or_else(
        || source_digest(source),
        |parts| {
            // tokens, so comments and blank lines change nothing
            let mut text = String::new();
            for range in parts {
                for token in &tokens[range] {
                    text.push_str(token.text);
                    text.push('\u{1f}');
                }
                text.push('\n');
            }
            source_digest(&text)
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Name,
    Keyword,
    /// A number, string or `...`: ends an expression.
    Literal,
    Symbol,
}

#[derive(Debug, Clone, Copy)]
struct Token<'s> {
    text: &'s str,
    kind: Kind,
    line_start: bool,
}

const KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto", "if", "in",
    "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

struct Statement<'s> {
    range: Range<usize>,
    /// Every top-level name it assigns; none for a statement that runs
    /// on load (a call, a loop), which every call reaches.
    defines: Vec<&'s str>,
    names: Vec<&'s str>,
}

/// The statements `name` reaches, as ranges of `tokens`, in order.
fn reached(tokens: &[Token<'_>], name: &str) -> Option<Vec<Range<usize>>> {
    let statements = statements(tokens)?;
    if !statements.iter().any(|s| s.defines.contains(&name)) {
        return None;
    }
    let mut wanted = BTreeSet::from([name]);
    let mut taken = vec![false; statements.len()];
    let mut grew = true;
    while grew {
        grew = false;
        for (statement, taken) in statements.iter().zip(&mut taken) {
            let wants = statement.defines.is_empty()
                || statement.defines.iter().any(|d| wanted.contains(d));
            if *taken || !wants {
                continue;
            }
            *taken = true;
            grew = true;
            for &mentioned in &statement.names {
                if DYNAMIC.contains(&mentioned) {
                    return None;
                }
                wanted.insert(mentioned);
            }
        }
    }
    Some(
        statements
            .into_iter()
            .zip(taken)
            .filter_map(|(statement, taken)| taken.then_some(statement.range))
            .collect(),
    )
}

fn statements<'s>(tokens: &[Token<'s>]) -> Option<Vec<Statement<'s>>> {
    let mut starts = Vec::new();
    let mut depth: i32 = 0;
    let mut previous: Option<&Token<'_>> = None;
    for (at, token) in tokens.iter().enumerate() {
        let ends_expression = previous.is_none_or(|p| {
            matches!(p.kind, Kind::Name | Kind::Literal)
                || matches!(p.text, ")" | "]" | "}" | "end" | "true" | "false" | "nil")
        });
        let opens_statement = token.kind == Kind::Name
            || matches!(
                token.text,
                "function"
                    | "local"
                    | "if"
                    | "for"
                    | "while"
                    | "do"
                    | "repeat"
                    | "return"
                    | "goto"
                    | "break"
                    | "::"
            );
        // `do` after an expression is a loop's, unless a line starts with it
        let opens_here = opens_statement && (token.line_start || token.text != "do");
        if depth == 0 && ends_expression && opens_here {
            starts.push(at);
        }
        if depth == 0 && token.text == ";" {
            starts.push(at + 1);
        }
        depth += match token.text {
            // `while`, `for` and `if` open their block at `do` or `then`
            "function" | "do" | "then" | "repeat" | "(" | "[" | "{" => 1,
            // ends the `then` before it: its own `then` opens the next
            "elseif" | "end" | "until" | ")" | "]" | "}" => -1,
            _ => 0,
        };
        if depth < 0 {
            return None;
        }
        previous = Some(token);
    }
    if depth != 0 {
        return None;
    }
    starts.push(tokens.len());
    starts.dedup();
    if starts.first() != Some(&0) {
        starts.insert(0, 0);
    }
    Some(
        starts
            .windows(2)
            .map(|pair| {
                let body = &tokens[pair[0]..pair[1]];
                Statement {
                    range: pair[0]..pair[1],
                    defines: defines(body),
                    names: mentioned(body),
                }
            })
            .collect(),
    )
}

/// The top-level names a statement assigns: a function's, or each
/// target's before the first `=` (`local w, h = ...`, `t.x, y = ...`).
fn defines<'s>(body: &[Token<'s>]) -> Vec<&'s str> {
    let text = |at: usize| body.get(at).map(|t| t.text);
    let name = |at: usize| {
        body.get(at)
            .filter(|t| t.kind == Kind::Name)
            .map(|t| t.text)
    };
    match text(0) {
        Some("function") => return name(1).into_iter().collect(),
        Some("local") if text(1) == Some("function") => return name(2).into_iter().collect(),
        _ => {}
    }
    let local = text(0) == Some("local");
    let targets = &body[usize::from(local)..];
    let mut depth = 0_i32;
    let mut equals = None;
    for (at, token) in targets.iter().enumerate() {
        match token.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            "=" if depth == 0 => {
                equals = Some(at);
                break;
            }
            _ => {}
        }
    }
    let Some(equals) = equals.or(local.then_some(targets.len())) else {
        return Vec::new();
    };
    let values = targets.get(equals + 1..).unwrap_or_default();
    if runs_code(values) {
        return Vec::new();
    }
    // the first token of each comma-separated target, `<const>` aside
    let mut names = Vec::new();
    let mut first = true;
    for token in &targets[..equals] {
        if first && token.kind == Kind::Name {
            names.push(token.text);
        }
        first = token.text == ",";
    }
    names
}

/// Whether an assignment's values can run a block when they're worked
/// out: they hold a `function` or a `do`, and aren't one function
/// expression (whose body runs only when it's called).
fn runs_code(values: &[Token<'_>]) -> bool {
    if !values.iter().any(|t| matches!(t.text, "function" | "do")) {
        return false;
    }
    if values.first().map(|t| t.text) != Some("function") {
        return true;
    }
    let mut depth = 0_i32;
    for (at, token) in values.iter().enumerate() {
        depth += match token.text {
            "function" | "do" | "then" | "repeat" | "(" | "[" | "{" => 1,
            "elseif" | "end" | "until" | ")" | "]" | "}" => -1,
            _ => 0,
        };
        if depth == 0 {
            return at + 1 != values.len();
        }
    }
    true
}

/// Every name a statement mentions that isn't a field.
fn mentioned<'s>(body: &[Token<'s>]) -> Vec<&'s str> {
    let mut names = Vec::new();
    let mut previous = "";
    for token in body {
        if token.kind == Kind::Name && previous != "." && previous != ":" {
            names.push(token.text);
        }
        previous = token.text;
    }
    names
}

fn tokenize(source: &str) -> Option<Vec<Token<'_>>> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut at = 0;
    let mut line_start = true;
    while at < bytes.len() {
        let c = bytes[at];
        if c == b'\n' {
            line_start = true;
            at += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            at += 1;
            continue;
        }
        let start = at;
        let kind;
        if source[at..].starts_with("--") {
            at += 2;
            if let Some(level) = long_bracket(&bytes[at..]) {
                at = skip_long(source, at, level)?;
            } else {
                at = source[at..].find('\n').map_or(bytes.len(), |n| at + n);
            }
            continue;
        } else if c.is_ascii_alphabetic() || c == b'_' {
            while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_') {
                at += 1;
            }
            kind = if KEYWORDS.contains(&&source[start..at]) {
                Kind::Keyword
            } else {
                Kind::Name
            };
        } else if c.is_ascii_digit()
            || (c == b'.' && bytes.get(at + 1).is_some_and(u8::is_ascii_digit))
        {
            while at < bytes.len()
                && (bytes[at].is_ascii_alphanumeric()
                    || bytes[at] == b'.'
                    || (matches!(bytes[at], b'+' | b'-')
                        && matches!(bytes[at - 1], b'e' | b'E' | b'p' | b'P')))
            {
                at += 1;
            }
            kind = Kind::Literal;
        } else if c == b'"' || c == b'\'' {
            at += 1;
            loop {
                match *bytes.get(at)? {
                    b'\\' => at += 2,
                    b'\n' => return None,
                    q if q == c => break,
                    _ => at += 1,
                }
            }
            at += 1;
            kind = Kind::Literal;
        } else if let Some(level) = long_bracket(&bytes[at..]) {
            at = skip_long(source, at, level)?;
            kind = Kind::Literal;
        } else {
            let three = ["...", "..", "==", "~=", "<=", ">=", "//", "::", "<<", ">>"];
            let length = three
                .iter()
                .find(|s| source[at..].starts_with(*s))
                .map_or(1, |s| s.len());
            at += length;
            kind = if &source[start..at] == "..." {
                Kind::Literal
            } else {
                Kind::Symbol
            };
            if !source.is_char_boundary(at) {
                return None;
            }
        }
        tokens.push(Token {
            text: &source[start..at],
            kind,
            line_start,
        });
        line_start = false;
    }
    Some(tokens)
}

/// The level of a `[[` / `[==[` opening `bytes`, if one does.
fn long_bracket(bytes: &[u8]) -> Option<usize> {
    let rest = bytes.strip_prefix(b"[")?;
    let level = rest.iter().take_while(|&&b| b == b'=').count();
    (rest.get(level) == Some(&b'[')).then_some(level)
}

/// Where the long bracket of `level` opening at `at` ends.
fn skip_long(source: &str, at: usize, level: usize) -> Option<usize> {
    let close = format!("]{}]", "=".repeat(level));
    let body = at + level + 2;
    source[body..].find(&close).map(|n| body + n + close.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCRIPTS: &str = "\
local function helper(text)
  return text .. '!'
end

function shout(line)
  return {{text = helper(line.text)}}
end

function quiet(line)
  return {{text = line.text}}
end
";

    #[test]
    fn editing_another_function_keeps_the_digest() {
        let edited = SCRIPTS.replace("{text = line.text}", "{text = line.text .. '.'}");
        assert_eq!(
            reach_digest(SCRIPTS, "shout"),
            reach_digest(&edited, "shout")
        );
        assert_ne!(
            reach_digest(SCRIPTS, "quiet"),
            reach_digest(&edited, "quiet")
        );
    }

    #[test]
    fn editing_a_helper_changes_its_callers() {
        let edited = SCRIPTS.replace("'!'", "'?'");
        assert_ne!(
            reach_digest(SCRIPTS, "shout"),
            reach_digest(&edited, "shout")
        );
        assert_eq!(
            reach_digest(SCRIPTS, "quiet"),
            reach_digest(&edited, "quiet")
        );
    }

    #[test]
    fn comments_and_blank_lines_change_nothing() {
        let commented = SCRIPTS.replace(
            "local function helper(text)\n",
            "-- shouts\nlocal function helper(text)\n\n  --[[ by one ]]\n",
        );
        assert_eq!(
            reach_digest(SCRIPTS, "shout"),
            reach_digest(&commented, "shout")
        );
    }

    #[test]
    fn top_level_code_is_reached_by_every_call() {
        let with_code = format!("{SCRIPTS}print('loaded')\n");
        assert_ne!(
            reach_digest(SCRIPTS, "quiet"),
            reach_digest(&with_code, "quiet")
        );
    }

    #[test]
    fn the_whole_source_when_the_reach_is_unclear() {
        let whole = source_digest(SCRIPTS);
        assert_eq!(reach_digest(SCRIPTS, "missing"), whole);
        let dynamic = format!("{SCRIPTS}function lookup(line) return _G[line.text](line) end\n");
        assert_eq!(reach_digest(&dynamic, "lookup"), source_digest(&dynamic));
        let broken = "function shout(line\n";
        assert_eq!(reach_digest(broken, "shout"), source_digest(broken));
    }

    #[test]
    fn statements_split_at_lines_only_between_expressions() {
        let source = "local x =\n  helper(1)\nfunction helper(n)\n  return n\nend\nlocal y = 'a'\n  .. 'b'\n";
        let tokens = tokenize(source).unwrap();
        let defined: Vec<_> = statements(&tokens)
            .unwrap()
            .into_iter()
            .map(|s| s.defines)
            .collect();
        assert_eq!(defined, [vec!["x"], vec!["helper"], vec!["y"]]);
    }

    #[test]
    fn every_name_a_statement_assigns_is_defined() {
        let calls = "local W, H = 1920, 1080\nfunction f(line)\n  return H\nend\n";
        let edited = calls.replace("1080", "720");
        assert_ne!(reach_digest(calls, "f"), reach_digest(&edited, "f"));
        let plain = "W, t.H = 1, 2\nfunction f(line)\n  return t\nend\n";
        assert_ne!(
            reach_digest(plain, "f"),
            reach_digest(&plain.replace('2', "3"), "f")
        );
    }

    #[test]
    fn statements_split_at_semicolons_and_within_a_line() {
        for source in ["a = 1; b = 2\n", "a = 1 b = 2\n"] {
            let tokens = tokenize(source).unwrap();
            let defined: Vec<_> = statements(&tokens)
                .unwrap()
                .into_iter()
                .map(|s| s.defines)
                .collect();
            assert_eq!(defined, [vec!["a"], vec!["b"]], "{source}");
            let calls = format!("{source}function f()\n  return b\nend\n");
            let edited = calls.replace('2', "3");
            assert_ne!(
                reach_digest(&calls, "f"),
                reach_digest(&edited, "f"),
                "{source}"
            );
            assert_eq!(
                reach_digest(&calls, "f"),
                reach_digest(&calls.replace('1', "4"), "f")
            );
        }
    }

    #[test]
    fn globals_assigned_inside_values_are_reached() {
        for source in [
            "x = (function() y = 5 return 1 end)()\n",
            "a = 1 do y = 5 end\n",
        ] {
            let calls = format!("{source}function f()\n  return y\nend\n");
            assert_ne!(
                reach_digest(&calls, "f"),
                reach_digest(&calls.replace('5', "6"), "f"),
                "{source}"
            );
        }
        // a lone function expression runs nothing until it's called
        let source = "g = function() return 1 end\nh = function() return 2 end\nfunction f()\n  return g()\nend\n";
        assert_eq!(
            reach_digest(source, "f"),
            reach_digest(&source.replace('2', "3"), "f")
        );
    }
}
