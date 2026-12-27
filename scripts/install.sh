#!/bin/sh
# usage: scripts/install.sh: rebuild moosub and moosub-gui and install them
# in ~/.local/bin. The target dir persists, so after the first build only
# the crates an edit touched recompile.
set -eu
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/.worktrees/target-install}"
for crate in moosub-gui moosub-app; do
    cargo install -q --locked --path "crates/$crate" --root "$HOME/.local"
done
