//! Links libass statically for a Windows build, from the prefix of
//! `scripts/windows/media.sh` named by `MOOSUB_MEDIA_PREFIX`. Other
//! targets link the system's libass by the `#[link]` in `src/libass.rs`.

use std::env;

fn main() {
    println!("cargo:rerun-if-env-changed=MOOSUB_MEDIA_PREFIX");
    let target = |name| env::var(name);
    if target("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || target("CARGO_CFG_TARGET_ENV").as_deref() != Ok("gnu")
    {
        return;
    }
    let Ok(prefix) = env::var("MOOSUB_MEDIA_PREFIX") else {
        println!(
            "cargo:warning=MOOSUB_MEDIA_PREFIX is unset: build the media prefix with \
             scripts/windows/media.sh and use scripts/build-windows.sh"
        );
        return;
    };
    println!("cargo:rerun-if-changed={prefix}/lib/libass.a");
    println!("cargo:rustc-link-search=native={prefix}/lib");
    // Users before providers, for static archives.
    for lib in ["ass", "harfbuzz", "fribidi", "freetype"] {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    // DirectWrite is libass's font provider; harfbuzz is C++.
    for lib in ["dwrite", "gdi32", "ole32", "user32", "stdc++"] {
        println!("cargo:rustc-link-lib={lib}");
    }
}
