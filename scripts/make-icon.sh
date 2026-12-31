#!/usr/bin/env bash
# Remakes the app icon, crates/moosub-gui/assets/icon.{png,ico}, from
# cow.svg there: the cow in the splash's pinks, its face filled, on a
# rounded square of milk; and the console program's,
# crates/moosub-app/assets/icon.ico: the same with a prompt's > in the
# corner. Needs ImageMagick 7 (magick).
# Usage: scripts/make-icon.sh
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
assets=$root/crates/moosub-gui/assets
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# the splash's colours (crates/moosub-splash/src/frame.rs)
glow='#ff5c8f'  # GLOW: the outline and the eye patch
face='#ffd0e0'  # between MILK and SPOT
milk='#fff3f7'  # MILK: the tile
spot='#ffadc8'  # SPOT: the tile's edge

sed "s/#000000/$glow/" "$assets/cow.svg" >"$work/cow.svg"
magick -background none -density 96 "$work/cow.svg" -resize 256x256 "$work/line.png"
# fill the face and keep the muzzle white, then clear everything outside
# the outline, flooding in from the edges
magick "$work/line.png" -background white -alpha remove -fuzz 20% \
    -fill "$face" -draw 'color 150 140 floodfill' \
    -fill white -draw 'color 128 200 floodfill' \
    -fuzz 2% -fill none \
    -draw 'color 2 2 floodfill' -draw 'color 253 2 floodfill' \
    -draw 'color 2 253 floodfill' -draw 'color 253 253 floodfill' \
    -draw 'color 128 2 floodfill' -draw 'color 128 253 floodfill' \
    "$work/cow.png"
magick -size 256x256 xc:none -fill "$milk" -stroke "$spot" -strokewidth 8 \
    -draw 'roundrectangle 6,6 249,249 48,48' \
    \( "$work/cow.png" -resize 196x196 \) -gravity center -composite \
    -strip "$assets/icon.png"
magick "$assets/icon.png" -filter Lanczos -define icon:auto-resize=256,64,48,32,24,16 \
    "$assets/icon.ico"
# the console program's: a > on a halo of milk, bottom left
prompt='stroke-linecap round stroke-linejoin round polyline 34,168 72,198 34,228'
magick "$assets/icon.png" -fill none \
    -stroke "$milk" -strokewidth 32 -draw "$prompt" \
    -stroke "$glow" -strokewidth 16 -draw "$prompt" \
    -filter Lanczos -define icon:auto-resize=256,64,48,32,24,16 \
    "$root/crates/moosub-app/assets/icon.ico"
