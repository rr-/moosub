#!/usr/bin/env bash
# Cross-build for Windows with rustup's toolchain, which ships the
# x86_64-pc-windows-gnu std (Arch's pacman rustc has none). rustup is
# installed with --no-modify-path, so call its cargo directly.
# Setup: rustup-init --no-modify-path --profile minimal \
#          --default-toolchain 1.100.0 --target x86_64-pc-windows-gnu
# Usage: ./build.sh [profile]
set -euo pipefail
CARGO="${CARGO_HOME:-$HOME/.cargo}/bin/cargo"
[[ -x "$CARGO" ]] || { echo "rustup's cargo not found at $CARGO" >&2; exit 1; }
exec "$CARGO" +1.100.0 build --profile "${1:-release}"
