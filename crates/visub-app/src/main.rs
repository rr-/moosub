//! `visub`: the command line. All of it is in [`visub_app::cli`].

use std::env;
use std::io;
use std::process::ExitCode;

fn main() -> ExitCode {
    let argv: Vec<String> = env::args().skip(1).collect();
    let code = visub_app::cli::dispatch(&argv, &mut io::stdout().lock(), &mut io::stderr().lock());
    ExitCode::from(code)
}
