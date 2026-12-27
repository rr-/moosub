//! Lists the repo's `commands/*.lua`, the editor's own commands, as
//! `$OUT_DIR/bundled.rs`: `BUNDLED`, `(name, source)` sorted by name.

use std::fmt::Write as _;
use std::path::Path;
use std::{env, fs};

fn main() {
    let dir = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../commands");
    println!("cargo::rerun-if-changed={}", dir.display());
    let mut found: Vec<(String, String)> = fs::read_dir(&dir)
        .expect("the commands dir")
        .map(|entry| entry.expect("a commands entry").path())
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?.strip_suffix(".lua")?.to_owned();
            let path = path.canonicalize().ok()?;
            Some((name, path.to_str()?.to_owned()))
        })
        .collect();
    found.sort();
    let mut out = String::from("pub(crate) const BUNDLED: &[(&str, &str)] = &[\n");
    for (name, path) in found {
        println!("cargo::rerun-if-changed={path}");
        writeln!(out, "    ({name:?}, include_str!({path:?})),").unwrap();
    }
    out.push_str("];\n");
    let target = Path::new(&env::var("OUT_DIR").unwrap()).join("bundled.rs");
    fs::write(target, out).unwrap();
}
