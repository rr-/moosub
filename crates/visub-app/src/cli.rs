//! The command-line dispatch: `visub run` runs ex commands on
//! subtitle files with no UI (see [`crate::run`]).

use std::io::Write;

use crate::run::{self, USAGE};

/// Runs the subcommand `argv` names; the exit code.
pub fn dispatch(argv: &[String], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    match argv.split_first() {
        Some((command, rest)) if command == "run" => run::main(rest, out, err),
        Some((flag, _)) if flag == "-h" || flag == "--help" => {
            let _ = writeln!(out, "{USAGE}");
            0
        }
        Some((command, _)) => {
            let _ = writeln!(err, "{USAGE}\nvisub: error: unknown command: {command}");
            2
        }
        None => {
            let _ = writeln!(err, "{USAGE}\nvisub: error: no command given");
            2
        }
    }
}
