#!/bin/sh
# usage: scripts/install.sh: rebuild moosub, moosub-gui and its splash and
# copy them to ~/.local/bin. One workspace build in the persistent target
# dir, not
# `cargo install`, which unifies features per crate and so recompiles
# what the last build already made.
set -eu
cd "$(dirname "$0")/.."
target="${CARGO_TARGET_DIR:-$PWD/target}"
CARGO_TARGET_DIR="$target" cargo build -q --release -p moosub-gui -p moosub-splash -p moosub-app
mkdir -p "$HOME/.local/bin"
for bin in moosub moosub-gui moosub-splash; do
    install -m755 "$target/release/$bin" "$HOME/.local/bin/$bin.new"
    mv "$HOME/.local/bin/$bin.new" "$HOME/.local/bin/$bin"
done
