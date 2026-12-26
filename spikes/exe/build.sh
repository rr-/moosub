#!/usr/bin/env bash
# Cross-build for Windows from Arch's pacman rustc, which ships no
# windows-gnu std: build std from the rust-src tarball (same commit as
# rustc). Usage: RUST_SRC=<.../lib/rustlib/src/rust/library> ./build.sh [profile]
set -euo pipefail
: "${RUST_SRC:?point RUST_SRC at the extracted rust-src library dir}"
export __CARGO_TESTS_ONLY_SRC_ROOT="$RUST_SRC" RUSTC_BOOTSTRAP=1
exec cargo build --profile "${1:-release}" -Zbuild-std=std,panic_abort
