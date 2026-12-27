//! `moosub`: the command line. All of it is in [`moosub_app::cli`].

use std::env;
use std::io;
use std::process::ExitCode;

fn main() -> ExitCode {
    let argv: Vec<String> = env::args().skip(1).collect();
    let code = moosub_app::cli::dispatch(&argv, &mut io::stdout().lock(), &mut io::stderr().lock());
    ExitCode::from(code)
}
