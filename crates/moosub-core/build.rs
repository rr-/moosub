//! Stamps the build with its git commit (see `git_stamp.rs`).

mod git_stamp;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=git_stamp.rs");
    git_stamp::emit();
}
