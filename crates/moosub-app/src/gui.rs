//! `moosub FILE...`: hands the arguments to `moosub-gui`, so the editor
//! opens the way `vim FILE` does. The GUI is its own binary because it
//! pulls in eframe, which the headless `moosub run` must not need.

use std::env;
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

/// `moosub-gui` beside this executable when it is there (an install puts
/// both in one folder), else whichever one `PATH` finds.
fn gui_binary() -> PathBuf {
    let name = format!("moosub-gui{}", env::consts::EXE_SUFFIX);
    env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(&name))
        .filter(|sibling| sibling.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// Runs `moosub-gui` with `argv` and waits for it; its exit code.
pub(crate) fn main(argv: &[String], err: &mut dyn Write) -> u8 {
    let binary = gui_binary();
    match Command::new(&binary).args(argv).status() {
        Ok(status) => status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(1),
        Err(error) => {
            let _ = writeln!(
                err,
                "moosub: error: cannot start {}: {error}",
                binary.display()
            );
            127
        }
    }
}
