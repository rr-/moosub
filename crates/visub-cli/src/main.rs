//! `visub`: the command line. `visub run` runs ex commands on subtitle
//! files with no UI (see [`run`]).

mod checks;
mod measure;
mod media;
mod plugins;
mod run;

use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

use crate::run::USAGE;

fn main() -> ExitCode {
    let argv: Vec<String> = env::args().skip(1).collect();
    let code = dispatch(&argv, &mut io::stdout().lock(), &mut io::stderr().lock());
    ExitCode::from(code)
}

/// Runs the subcommand `argv` names; the exit code.
fn dispatch(argv: &[String], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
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
