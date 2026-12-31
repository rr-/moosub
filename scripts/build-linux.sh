#!/usr/bin/env bash
# Builds the portable Linux programs (moosub, moosub-gui, moosub-splash,
# moosub-export) against the static media prefix of scripts/linux/media.sh,
# for the release CI: they need only glibc (as old as the one built on),
# libstdc++ and libasound. scripts/install.sh is the local build, against
# the system's libraries.
# Usage: scripts/build-linux.sh [cargo build args...]
# Output: $CARGO_TARGET_DIR (default target)/release/
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
common=$(git -C "$here" rev-parse --path-format=absolute --git-common-dir)
M=${MOOSUB_LINUX_MEDIA:-$(dirname "$common")/.worktrees/linux-media}
P=$M/prefix
[[ -e $P/.stamp-ffmpeg ]] || { echo "no media prefix at $P: run scripts/linux/media.sh" >&2; exit 1; }

export MOOSUB_MEDIA_PREFIX=$P
# ffmpeg-sys-next finds the static ffmpeg, and what it needs, through
# pkg-config, in the prefix before the system; alsa stays the system's,
# a shared library.
export PKG_CONFIG_PATH=$P/lib/pkgconfig PKG_CONFIG_ALL_STATIC=1 ALSA_DYNAMIC=1
# debug info is most of the size
export CARGO_PROFILE_RELEASE_STRIP=${CARGO_PROFILE_RELEASE_STRIP:-true}

cd "$root"
exec cargo build --release --locked \
    -p moosub-gui -p moosub-splash -p moosub-app -p moosub-export "$@"
