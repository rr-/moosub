//! Stamps the build with its git commit, for the corner of the window:
//! the same stamp as moosub-core's, so the splash shows the number
//! `:version` does.

#[path = "../moosub-core/git_stamp.rs"]
mod git_stamp;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=../moosub-core/git_stamp.rs");
    git_stamp::emit();
}
