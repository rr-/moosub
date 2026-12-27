//! The command-line dispatch: `visub run` runs ex commands on
//! subtitle files with no UI (see [`crate::run`]); `visub --lua-api-docs`
//! prints the Lua API's docs (see `lua_api_docs`).

use std::io::Write;

use crate::lua_api_docs;
use crate::run::{self, USAGE};

/// Both ways to call `visub`.
fn usage() -> String {
    format!("{USAGE}\n{}", lua_api_docs::USAGE)
}

/// Runs the subcommand `argv` names; the exit code.
pub fn dispatch(argv: &[String], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    match argv.split_first() {
        Some((command, rest)) if command == "run" => run::main(rest, out, err),
        Some(_) if argv.iter().any(|arg| lua_api_docs::wants(arg)) => {
            lua_api_docs::main(argv, out, err)
        }
        Some((flag, _)) if flag == "-h" || flag == "--help" => {
            let _ = writeln!(out, "{}", usage());
            0
        }
        Some((command, _)) => {
            let _ = writeln!(err, "{}\nvisub: error: unknown command: {command}", usage());
            2
        }
        None => {
            let _ = writeln!(err, "{}\nvisub: error: no command given", usage());
            2
        }
    }
}
