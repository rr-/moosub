//! For Windows, builds the console program's icon (`assets/icon.ico`,
//! the editor's cow with a prompt's `>`, see `scripts/make-icon.sh`)
//! into the exe, with mingw's windres (`WINDRES`, else
//! `x86_64-w64-mingw32-windres`), as moosub-gui's build script does
//! for its own.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let ico = Path::new("assets/icon.ico");
    println!("cargo::rerun-if-changed={}", ico.display());
    println!("cargo::rerun-if-env-changed=WINDRES");
    let out = PathBuf::from(env::var("OUT_DIR").expect("cargo sets it"));
    let rc = out.join("icon.rc");
    let ico = fs::canonicalize(ico).expect("assets/icon.ico is there");
    let ico = ico.to_str().expect("a UTF-8 path").replace('\\', "/");
    fs::write(&rc, format!("1 ICON \"{ico}\"\n")).expect("writing icon.rc");
    let object = out.join("icon.o");
    let windres = env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".to_owned());
    let status = Command::new(&windres)
        .args(["-O", "coff", "-i"])
        .arg(&rc)
        .arg("-o")
        .arg(&object)
        .status()
        .unwrap_or_else(|error| panic!("running {windres}: {error}"));
    assert!(status.success(), "{windres} failed: {status}");
    println!("cargo::rustc-link-arg-bins={}", object.display());
}
