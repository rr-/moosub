#!/usr/bin/env bash
# Cross-builds the static Windows exes (moosub-gui.exe and moosub.exe) from
# Linux with mingw-w64. Needs rustup's toolchain (Arch's own rustc has no
# windows-gnu std):
#   rustup-init --no-modify-path --profile minimal \
#     --default-toolchain 1.100.0 --target x86_64-pc-windows-gnu
# and the media prefix, built once by scripts/windows/media.sh.
# Usage: scripts/build-windows.sh [cargo build args...]
# Output: $CARGO_TARGET_DIR (default target)/x86_64-pc-windows-gnu/release/
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
common=$(git -C "$here" rev-parse --path-format=absolute --git-common-dir)
M=${MOOSUB_WIN_MEDIA:-$(dirname "$common")/.worktrees/win-media}
P=$M/prefix
[[ -e $P/.stamp-ffmpeg ]] || { echo "no media prefix at $P: run scripts/windows/media.sh" >&2; exit 1; }
CARGO=${CARGO_HOME:-$HOME/.cargo}/bin/cargo
[[ -x $CARGO ]] || { echo "rustup's cargo not found at $CARGO" >&2; exit 1; }

export MOOSUB_MEDIA_PREFIX=$P
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc
export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar
# ffmpeg-sys-next finds the static ffmpeg through pkg-config.
export PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_LIBDIR=$P/lib/pkgconfig PKG_CONFIG_PATH=
export PKG_CONFIG_PATH_x86_64_pc_windows_gnu=$P/lib/pkgconfig
# and bindgen needs mingw's headers, not the host's; the x86intrin guard keeps
# clang's intrinsic types (AMX tile structs rustc rejects) out of the bindings.
sysroot=${MINGW_SYSROOT:-/usr/x86_64-w64-mingw32}
export BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_gnu="--target=x86_64-w64-mingw32 --sysroot=$sysroot -isystem $sysroot/include -D__X86INTRIN_H"

# debug info is most of the size
export CARGO_PROFILE_RELEASE_STRIP=${CARGO_PROFILE_RELEASE_STRIP:-true}

cd "$root"
exec "$CARGO" +1.100.0 build --release --locked --target x86_64-pc-windows-gnu \
    -p moosub-gui -p moosub-app "$@"
