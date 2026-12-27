//! `moosub-export`: see [`moosub_export::cli`].

use std::env;
use std::io;
use std::process::ExitCode;

use moosub_core::config::Paths;

fn main() -> ExitCode {
    let argv: Vec<String> = env::args().skip(1).collect();
    let code = moosub_export::cli::main(
        "moosub-export",
        &argv,
        Paths::discover().as_ref(),
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    );
    ExitCode::from(code)
}
