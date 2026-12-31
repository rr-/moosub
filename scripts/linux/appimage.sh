#!/usr/bin/env bash
# Packs the portable Linux programs of scripts/build-linux.sh into an
# AppImage: one file that runs as `moosub` does (the editor on the files
# given, or `run`, `export`, `--version`...). The programs need nothing
# beyond glibc, libstdc++ and libasound, so the AppImage carries no
# libraries. Needs curl; fetches appimagetool, which fetches the AppImage
# runtime.
# Usage: scripts/linux/appimage.sh OUTPUT [BIN_DIR]
#   BIN_DIR defaults to $CARGO_TARGET_DIR (default target)/release.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$(dirname "$here")")
out=$(realpath -m "$1")
bin=${2:-${CARGO_TARGET_DIR:-$root/target}/release}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

app=$work/moosub.AppDir
mkdir -p "$app/usr/bin"
for program in moosub moosub-gui moosub-splash moosub-export; do
    install -m755 "$bin/$program" "$app/usr/bin/$program"
done
install -m644 "$root/crates/moosub-gui/assets/icon.png" "$app/moosub.png"
cat >"$app/moosub.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=moosub
Comment=Vim-modal subtitle editor
Exec=moosub %F
Icon=moosub
Terminal=false
Categories=AudioVideo;Video;
EOF
cat >"$app/AppRun" <<'EOF'
#!/bin/sh
here=$(dirname "$(readlink -f "$0")")
exec "$here/usr/bin/moosub" "$@"
EOF
chmod 755 "$app/AppRun"

tool=$work/appimagetool
curl -fsSL https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage \
    -o "$tool"
chmod 755 "$tool"
# no FUSE in a container: the tool unpacks itself instead of mounting
APPIMAGE_EXTRACT_AND_RUN=1 ARCH=x86_64 "$tool" --no-appstream "$app" "$out"
