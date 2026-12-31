//! Links libass statically from the media prefix named by
//! `MOOSUB_MEDIA_PREFIX`: always for a Windows build (the prefix of
//! `scripts/windows/media.sh`), and for a Linux one when it is set (the
//! portable build of `scripts/build-linux.sh`). Otherwise the system's
//! libass is linked by the `#[link]` in `src/libass.rs`.

use std::env;

fn main() {
    println!("cargo:rerun-if-env-changed=MOOSUB_MEDIA_PREFIX");
    let target = |name| env::var(name);
    let windows = target("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && target("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu");
    let linux = target("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux");
    if !windows && !linux {
        return;
    }
    let Ok(prefix) = env::var("MOOSUB_MEDIA_PREFIX") else {
        if windows {
            println!(
                "cargo:warning=MOOSUB_MEDIA_PREFIX is unset: build the media prefix with \
                 scripts/windows/media.sh and use scripts/build-windows.sh"
            );
        }
        return;
    };
    println!("cargo:rerun-if-changed={prefix}/lib/libass.a");
    println!("cargo:rustc-link-search=native={prefix}/lib");
    // Users before providers, for static archives. The font provider is
    // DirectWrite on Windows and fontconfig on Linux; harfbuzz is C++.
    let (libs, system): (&[_], &[_]) = if windows {
        (
            &["ass", "harfbuzz", "fribidi", "freetype"],
            &["dwrite", "gdi32", "ole32", "user32", "stdc++"],
        )
    } else {
        (
            &[
                "ass",
                "harfbuzz",
                "fribidi",
                "fontconfig",
                "expat",
                "freetype",
            ],
            &["stdc++"],
        )
    };
    for lib in libs {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    for lib in system {
        println!("cargo:rustc-link-lib={lib}");
    }
}
