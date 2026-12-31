//! The command-line dispatch: `moosub run` runs ex commands on
//! subtitle files with no UI (see [`crate::run`]); `moosub export` writes
//! languages as ASS (see `moosub_export`); `moosub --lua-api-docs`
//! prints the Lua API's docs (see `lua_api_docs`); `moosub --version`
//! prints the build; anything else opens the editor on it (see `gui`).

use std::io::Write;

use moosub_core::config::Paths;
use moosub_core::update;

use crate::run::{self, USAGE};
use crate::{gui, lua_api_docs};

const EXPORT_USAGE: &str =
    "usage: moosub export [-h] [-o DIR] [--fonts-dir DIR] [--progress] FILE LANG [LANG ...]";

/// The ways to call `moosub` besides opening files in the editor.
fn usage() -> String {
    format!(
        "usage: moosub [FILE...]\nusage: moosub --version\n{USAGE}\n{EXPORT_USAGE}\n{}",
        lua_api_docs::USAGE
    )
}

/// Runs the subcommand `argv` names; the exit code.
pub fn dispatch(argv: &[String], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    match argv.split_first() {
        Some((command, rest)) if command == "run" => run::main(rest, out, err),
        Some((command, rest)) if command == "export" => {
            moosub_export::cli::main("moosub export", rest, Paths::discover().as_ref(), out, err)
        }
        Some(_) if argv.iter().any(|arg| lua_api_docs::wants(arg)) => {
            lua_api_docs::main(argv, out, err)
        }
        Some((flag, _)) if flag == "-V" || flag == "--version" => {
            let _ = writeln!(out, "moosub {}", update::build());
            0
        }
        Some((flag, _)) if flag == "-h" || flag == "--help" => {
            let _ = writeln!(out, "{}", usage());
            0
        }
        _ => gui::main(argv, err),
    }
}
