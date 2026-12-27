//! A line's `postprocess` field: a function of the scripts called with
//! literal arguments (`water_ripple(amp=0.6, wavelength=22)`, or a bare
//! `name`). Port of `parse_call` in bubblesub2/scripting.py.
//!
//! The syntax stays Python's, so files written for bubblesub2 keep
//! working: literals are numbers, strings in either quote, `True`,
//! `False`, `None` (and Lua's `true`, `false`, `nil`), and tuples or lists
//! of them. Python's `ast` is replaced by a small parser of just that.

/// A literal argument.
#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<Literal>),
}

/// A line's postprocess: a function of the scripts and its arguments.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Call {
    pub name: String,
    pub args: Vec<Literal>,
    pub kwargs: Vec<(String, Literal)>,
}

/// The name of the function `postprocess` calls (what is before `(`).
pub fn call_name(postprocess: &str) -> &str {
    postprocess
        .split_once('(')
        .map_or(postprocess, |(name, _)| name)
        .trim()
}

/// The call in a line's postprocess field; an error unless it's a plain
/// name called with literal arguments.
pub fn parse_call(source: &str) -> Result<Call, String> {
    let source = source.trim();
    let mut parser = Parser { source, at: 0 };
    let Some(name) = parser.name() else {
        return Err(format!("not a call: {source}"));
    };
    let mut call = Call {
        name: name.to_owned(),
        ..Call::default()
    };
    parser.skip_space();
    if parser.at == source.len() {
        return Ok(call);
    }
    if !parser.eat('(') {
        return Err(format!("not a call of a script function: {source}"));
    }
    loop {
        parser.skip_space();
        if parser.eat(')') {
            break;
        }
        if parser.peek() == Some('*') {
            return Err(if parser.rest().starts_with("**") {
                "no **kwargs in a postprocess".to_owned()
            } else {
                "no *args in a postprocess".to_owned()
            });
        }
        let start = parser.at;
        let keyword = parser.keyword();
        let value = parser.literal().ok_or_else(|| parser.not_literal(start))?;
        match keyword {
            Some(keyword) => call.kwargs.push((keyword.to_owned(), value)),
            None if call.kwargs.is_empty() => call.args.push(value),
            None => return Err(format!("not a call: {source}")),
        }
        parser.skip_space();
        if parser.eat(',') {
            continue;
        }
        if parser.eat(')') {
            break;
        }
        return Err(parser.not_literal(start));
    }
    parser.skip_space();
    if parser.at == source.len() {
        Ok(call)
    } else {
        Err(format!("not a call of a script function: {source}"))
    }
}

struct Parser<'s> {
    source: &'s str,
    at: usize,
}

impl<'s> Parser<'s> {
    fn rest(&self) -> &'s str {
        &self.source[self.at..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn eat(&mut self, wanted: char) -> bool {
        if self.peek() == Some(wanted) {
            self.at += wanted.len_utf8();
            true
        } else {
            false
        }
    }

    fn skip_space(&mut self) {
        let rest = self.rest();
        self.at += rest.len() - rest.trim_start().len();
    }

    fn not_literal(&self, start: usize) -> String {
        let argument = self.source[start..]
            .split([',', ')'])
            .next()
            .unwrap_or_default()
            .trim();
        format!("only literal arguments in a postprocess: {argument}")
    }

    fn name(&mut self) -> Option<&'s str> {
        let rest = self.rest();
        let mut chars = rest.char_indices();
        let (_, first) = chars.next()?;
        if !(first.is_alphabetic() || first == '_') {
            return None;
        }
        let end = chars
            .find(|(_, c)| !(c.is_alphanumeric() || *c == '_'))
            .map_or(rest.len(), |(at, _)| at);
        self.at += end;
        Some(&rest[..end])
    }

    /// `name=` (not `==`) ahead: the name, past the `=`.
    fn keyword(&mut self) -> Option<&'s str> {
        let start = self.at;
        if let Some(name) = self.name() {
            self.skip_space();
            if self.eat('=') && self.peek() != Some('=') {
                self.skip_space();
                return Some(name);
            }
        }
        self.at = start;
        None
    }

    fn literal(&mut self) -> Option<Literal> {
        self.skip_space();
        let value = match self.peek()? {
            '\'' | '"' => Literal::Str(self.string()?),
            '(' | '[' => self.list()?,
            c if c.is_ascii_digit() || matches!(c, '-' | '+' | '.') => self.number()?,
            _ => match self.name()? {
                "None" | "nil" => Literal::None,
                "True" | "true" => Literal::Bool(true),
                "False" | "false" => Literal::Bool(false),
                _ => return None,
            },
        };
        self.skip_space();
        // an operator after a literal makes an expression
        matches!(self.peek(), None | Some(',' | ')' | ']')).then_some(value)
    }

    fn list(&mut self) -> Option<Literal> {
        let close = if self.eat('(') {
            ')'
        } else {
            self.eat('[');
            ']'
        };
        let mut items = Vec::new();
        loop {
            self.skip_space();
            if self.eat(close) {
                return Some(Literal::List(items));
            }
            items.push(self.literal()?);
            if !self.eat(',') && self.peek() != Some(close) {
                return None;
            }
        }
    }

    fn number(&mut self) -> Option<Literal> {
        let rest = self.rest();
        let end = rest
            .char_indices()
            .skip(1)
            .find(|&(at, c)| {
                !(c.is_ascii_alphanumeric()
                    || c == '.'
                    || c == '_'
                    || (matches!(c, '-' | '+') && rest[..at].ends_with(['e', 'E'])))
            })
            .map_or(rest.len(), |(at, _)| at);
        let text = rest[..end].replace('_', "");
        self.at += end;
        if let Ok(int) = text.parse::<i64>() {
            return Some(Literal::Int(int));
        }
        let float: f64 = text.parse().ok()?;
        float.is_finite().then_some(Literal::Float(float))
    }

    fn string(&mut self) -> Option<String> {
        let quote = self.peek()?;
        self.at += 1;
        let mut value = String::new();
        let mut chars = self.rest().char_indices();
        while let Some((at, c)) = chars.next() {
            match c {
                '\\' => {
                    let (_, escaped) = chars.next()?;
                    match escaped {
                        'n' => value.push('\n'),
                        't' => value.push('\t'),
                        'r' => value.push('\r'),
                        '0' => value.push('\0'),
                        '\\' | '\'' | '"' => value.push(escaped),
                        other => {
                            value.push('\\');
                            value.push(other);
                        }
                    }
                }
                c if c == quote => {
                    self.at += at + 1;
                    return Some(value);
                }
                c => value.push(c),
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: Vec<Literal>, kwargs: &[(&str, Literal)]) -> Call {
        Call {
            name: name.to_owned(),
            args,
            kwargs: kwargs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), value.clone()))
                .collect(),
        }
    }

    #[test]
    fn parse_call_accepts() {
        use Literal::{Float, Int, List, None, Str};
        let cases = [
            ("f", call("f", vec![], &[])),
            ("f()", call("f", vec![], &[])),
            (
                "water_ripple(amp=0.6, wavelength=22)",
                call(
                    "water_ripple",
                    vec![],
                    &[("amp", Float(0.6)), ("wavelength", Int(22))],
                ),
            ),
            (
                "f(1, -2.5, 'a', (1, 2), x=None)",
                call(
                    "f",
                    vec![
                        Int(1),
                        Float(-2.5),
                        Str("a".into()),
                        List(vec![Int(1), Int(2)]),
                    ],
                    &[("x", None)],
                ),
            ),
            ("slow(\"?\")", call("slow", vec![Str("?".into())], &[])),
        ];
        for (source, expected) in cases {
            assert_eq!(parse_call(source), Ok(expected), "{source}");
        }
    }

    #[test]
    fn parse_call_rejects() {
        for source in [
            "",
            "f(",
            "1",
            "os.system('x')",
            "f()()",
            "f(x=y)",
            "f(1 + 2)",
            "f(*args)",
            "f(**kw)",
            "f(x=__import__('os'))",
            "f(); g()",
            "lambda: 1",
        ] {
            assert!(parse_call(source).is_err(), "{source}");
        }
    }

    #[test]
    fn a_bad_argument_says_which() {
        assert_eq!(
            parse_call("twice(1 + 1)"),
            Err("only literal arguments in a postprocess: 1 + 1".to_owned())
        );
    }

    #[test]
    fn call_name_is_before_the_parenthesis() {
        assert_eq!(call_name(" twice (dy=7)"), "twice");
        assert_eq!(call_name("twice"), "twice");
    }
}
