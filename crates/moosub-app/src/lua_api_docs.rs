//! `moosub --lua-api-docs[=markdown|luacats] [--scope script|plugin]`:
//! prints the Lua API's reference (`docs/lua-api.md`) or its LuaCATS
//! stubs (`docs/lua/{script,plugin}/moosub.lua`), for a subs repository that wants them
//! without a moosub checkout.

use std::io::Write;

use moosub_lua::api::{self, Scope};

pub(crate) const USAGE: &str =
    "usage: moosub --lua-api-docs[=markdown|luacats] [--scope script|plugin]";

const FLAG: &str = "--lua-api-docs";
const PROG: &str = "moosub";

/// Whether `arg` asks for the docs.
pub(crate) fn wants(arg: &str) -> bool {
    arg == FLAG || arg.starts_with("--lua-api-docs=")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Markdown,
    Luacats,
}

/// The format and scope `argv` asks for.
fn parse(argv: &[String]) -> Result<(Format, Scope), String> {
    let mut format = Format::Markdown;
    let mut scope = Scope::Both;
    let mut words = argv.iter();
    while let Some(word) = words.next() {
        let (flag, value) = match word.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (word.as_str(), None),
        };
        match flag {
            FLAG => {
                format = match value {
                    None | Some("markdown") => Format::Markdown,
                    Some("luacats") => Format::Luacats,
                    Some(other) => return Err(format!("unknown format: {other}")),
                };
            }
            "--scope" => {
                let value = value.or_else(|| words.next().map(String::as_str));
                scope = match value {
                    Some("script") => Scope::Script,
                    Some("plugin") => Scope::Plugin,
                    Some(other) => return Err(format!("unknown scope: {other}")),
                    None => return Err("--scope needs script or plugin".to_owned()),
                };
            }
            other => return Err(format!("unrecognized argument: {other}")),
        }
    }
    Ok((format, scope))
}

/// Prints the docs `argv` asks for; the exit code.
pub(crate) fn main(argv: &[String], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    match parse(argv) {
        Ok((Format::Markdown, scope)) => {
            let _ = out.write_all(api::markdown(scope).as_bytes());
            0
        }
        Ok((Format::Luacats, scope)) => {
            let _ = out.write_all(api::luacats(scope).as_bytes());
            0
        }
        Err(error) => {
            let _ = writeln!(err, "{USAGE}\n{PROG}: error: {error}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(argv: &[&str]) -> (u8, String, String) {
        let argv: Vec<String> = argv.iter().map(|&a| a.to_owned()).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = main(&argv, &mut out, &mut err);
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (code, text(out), text(err))
    }

    #[test]
    fn it_prints_the_markdown_by_default() {
        let (code, out, _) = run(&["--lua-api-docs"]);
        assert_eq!(code, 0);
        assert_eq!(out, api::markdown(Scope::Both));
    }

    #[test]
    fn it_prints_one_scopes_stubs() {
        for argv in [
            &["--lua-api-docs=luacats", "--scope", "plugin"][..],
            &["--scope=plugin", "--lua-api-docs=luacats"][..],
        ] {
            let (code, out, _) = run(argv);
            assert_eq!(code, 0);
            assert_eq!(out, api::luacats(Scope::Plugin));
        }
    }

    #[test]
    fn it_refuses_what_it_doesnt_know() {
        for (argv, error) in [
            (&["--lua-api-docs=html"][..], "unknown format: html"),
            (&["--lua-api-docs", "--scope", "x"][..], "unknown scope: x"),
            (
                &["--lua-api-docs", "--scope"][..],
                "--scope needs script or plugin",
            ),
            (&["--lua-api-docs", "-v"][..], "unrecognized argument: -v"),
        ] {
            let (code, out, err) = run(argv);
            assert_eq!((code, out.as_str()), (2, ""));
            assert!(err.ends_with(&format!("error: {error}\n")), "{err}");
        }
    }
}
