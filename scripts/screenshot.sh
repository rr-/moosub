#!/bin/sh
# usage: scripts/screenshot.sh FILE [LINE] [OUT]: take the README's
# screenshot of FILE with the editor as it is installed now.
#
# Runs moosub-gui on its own Xvfb display, with a copy of your config
# (your theme and palette, nothing written back) and furigana off, in a
# 1440x820 window on LINE (default 63). It waits until the picture stops
# changing, so the spectrogram and the video band are filled in, and
# writes OUT (default docs/assets/screenshot.png).
#
# Needs Xvfb, xdotool and ImageMagick. MOOSUB_GUI picks another binary,
# such as target/release/moosub-gui.
set -eu
[ $# -ge 1 ] || { sed -n '2,3p' "$0" | sed 's/^# //'; exit 2; }
file=$(realpath "$1")
line=${2:-63}
out=$(realpath -m "${3:-$(dirname "$0")/../docs/assets/screenshot.png}")
gui=${MOOSUB_GUI:-moosub-gui}
config=${XDG_CONFIG_HOME:-$HOME/.config}/moosub
size=1440x820

work=$(mktemp -d)
xvfb=
app=
cleanup() {
    [ -n "$app" ] && kill "$app" 2>/dev/null
    [ -n "$xvfb" ] && kill "$xvfb" 2>/dev/null
    rm -rf "$work"
}
trap cleanup EXIT INT TERM

display=90
while [ -e "/tmp/.X11-unix/X$display" ]; do display=$((display + 1)); done
Xvfb ":$display" -screen 0 1920x1080x24 -nolisten tcp >"$work/xvfb.log" 2>&1 &
xvfb=$!
export DISPLAY=":$display"
until xdotool getdisplaygeometry >/dev/null 2>&1; do sleep 0.3; done

mkdir -p "$work/config" "$work/cache" "$work/state" "$work/data"
cp -rL "$config" "$work/config/moosub"
sed -i 's/^furigana = .*/furigana = False/' "$work/config/moosub/settings.txt"
# your own fonts, such as the one with the grid's symbols
data=${XDG_DATA_HOME:-$HOME/.local/share}
[ -d "$data/fonts" ] && ln -s "$data/fonts" "$work/data/fonts"

cd "$(dirname "$file")"
env -u WAYLAND_DISPLAY XDG_CONFIG_HOME="$work/config" \
    XDG_CACHE_HOME="$work/cache" XDG_STATE_HOME="$work/state" \
    XDG_DATA_HOME="$work/data" "$gui" "$(basename "$file")" \
    >"$work/gui.log" 2>&1 &
app=$!

# the editor's title has the position in it, the splash's doesn't
window=
for _ in $(seq 120); do
    window=$(xdotool search --name 'moosub .*[0-9]:[0-9]' 2>/dev/null | head -1) || true
    [ -n "$window" ] && break
    kill -0 "$app" 2>/dev/null || { cat "$work/gui.log" >&2; exit 1; }
    sleep 0.5
done
[ -n "$window" ] || { echo "no editor window" >&2; exit 1; }
xdotool windowsize "$window" ${size%x*} ${size#*x} windowmove "$window" 0 0
sleep 1
# by keys, not by typing :LINE: with no window manager to focus it the
# window gets key presses but no text
xdotool windowfocus "$window" 2>/dev/null || true
for digit in $(echo "$line" | sed 's/./& /g'); do
    xdotool key --window "$window" "$digit"
    sleep 0.2
done
xdotool key --window "$window" shift+g

# the video band's frames come in after quiet spells: done when the
# picture has stayed the same for 20 s past the first minute, or after
# 4 min
shot() { import -window root -crop "$size+0+0" "$work/$1.ppm"; }
shot last
same=0
for tick in $(seq 48); do
    sleep 5
    shot now
    if cmp -s "$work/last.ppm" "$work/now.ppm"; then
        same=$((same + 1))
    else
        same=0
        mv "$work/now.ppm" "$work/last.ppm"
    fi
    [ "$tick" -ge 12 ] && [ "$same" -ge 4 ] && break
done
magick "$work/last.ppm" -strip -define png:compression-level=9 "$out"
echo "$out"
