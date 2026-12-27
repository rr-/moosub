//! Links the statically built media libraries from `MOOSUB_MEDIA_PREFIX`
//! (a mingw prefix holding ffmpeg, libass, freetype, harfbuzz, fribidi).
//! Without it the `media` feature is off and the app is the stage 1 one.

use std::env;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(media)");
    println!("cargo:rerun-if-env-changed=MOOSUB_MEDIA_PREFIX");
    let Ok(prefix) = env::var("MOOSUB_MEDIA_PREFIX") else {
        return;
    };
    println!("cargo:rustc-cfg=media");
    println!("cargo:rustc-link-search=native={prefix}/lib");
    // Order matters for static archives: users before providers.
    for lib in [
        "ass",
        "harfbuzz",
        "fribidi",
        "freetype",
        "avformat",
        "avcodec",
        "swresample",
        "swscale",
        "avutil",
    ] {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    // libass: GDI/DirectWrite font provider; ffmpeg: sockets, crypto, rand;
    // harfbuzz is C++.
    for lib in [
        "dwrite", "gdi32", "ole32", "ws2_32", "secur32", "bcrypt", "user32", "stdc++",
    ] {
        println!("cargo:rustc-link-lib={lib}");
    }
}
