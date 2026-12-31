//! Stamps a build with where it came from in git, shared by the build
//! scripts of moosub-core (`:version` and the updater, see
//! `src/update.rs`) and moosub-splash (the corner of its window):
//! `MOOSUB_BUILD_NUMBER`, the count of commits up to it (empty outside a
//! git checkout), `MOOSUB_BUILD_COMMIT` and `MOOSUB_BUILD_DATE`, the
//! commit's date.

use std::path::Path;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    output.status.success().then(|| text.trim().to_owned())
}

/// Builds again when `path` changes, if it is there: cargo treats a
/// missing one as always changed.
fn watch(path: &Path) {
    if path.exists() {
        println!("cargo::rerun-if-changed={}", path.display());
    }
}

/// Prints the stamp for cargo, and when to make it again.
pub(crate) fn emit() {
    // a commit or a checkout moves HEAD or the branch it names
    if let Some(dir) = git(&["rev-parse", "--path-format=absolute", "--git-dir"]) {
        watch(&Path::new(&dir).join("HEAD"));
    }
    if let Some(common) = git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]) {
        let common = Path::new(&common);
        watch(&common.join("packed-refs"));
        if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
            watch(&common.join(branch));
        }
    }
    let number = git(&["rev-list", "--count", "HEAD"]).unwrap_or_default();
    let commit = git(&["rev-parse", "--short=7", "HEAD"]).unwrap_or_default();
    let date = git(&["log", "-1", "--format=%cs"]).unwrap_or_default();
    println!("cargo::rustc-env=MOOSUB_BUILD_NUMBER={number}");
    println!("cargo::rustc-env=MOOSUB_BUILD_COMMIT={commit}");
    println!("cargo::rustc-env=MOOSUB_BUILD_DATE={date}");
}
