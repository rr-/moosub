#!/usr/bin/env bash
# Builds the static media libraries the Windows exe links: freetype,
# fribidi, harfbuzz, libass (DirectWrite, no fontconfig) and a minimal
# ffmpeg (with the avfilter bits the player's atempo graph needs) for
# x86_64-w64-mingw32. Needs mingw-w64 gcc, meson, ninja, pkgconf, curl, make.
#
# Everything lands in $MOOSUB_WIN_MEDIA (default: <main checkout>/.worktrees/
# win-media, git-excluded and kept between builds): prefix/ is what
# scripts/build-windows.sh links, src/ and build/ are caches. Each
# component leaves prefix/.stamp-<name> holding its version; delete a stamp to rebuild it.
# Source tarballs are checked against pinned sha256 sums before unpacking.
# Wrap in the build gate when other builds share the machine.
# Usage: scripts/windows/media.sh
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
common=$(git -C "$here" rev-parse --path-format=absolute --git-common-dir)
M=${MOOSUB_WIN_MEDIA:-$(dirname "$common")/.worktrees/win-media}
J=${JOBS:-6}
P=$M/prefix SRC=$M/src B=$M/build
mkdir -p "$P" "$SRC" "$B"
cp "$here/cross.txt" "$M/cross.txt"
export PKG_CONFIG_LIBDIR=$P/lib/pkgconfig PKG_CONFIG_PATH=

fetch() { # name version url sha256: verified, unpacked via a temp dir
    [[ -d $SRC/$1-$2 ]] && return
    local tb=$SRC/$1-$2.tar.xz tmp
    curl -fsSL "$3" -o "$tb"
    echo "$4  $tb" | sha256sum -c --quiet - || { rm -f "$tb"; echo "checksum mismatch: $1 $2" >&2; exit 1; }
    tmp=$(mktemp -d "$SRC/.unpack.XXXXXX")
    tar -C "$tmp" -xf "$tb" && mv "$tmp/$1-$2" "$SRC/$1-$2"
    rm -rf "$tmp" "$tb"
}
# A stamp holds the component's version: bumping it rebuilds the component.
once() { [[ $(cat "$P/.stamp-$1" 2>/dev/null) == "$2" ]]; }
done_() { echo "$2" >"$P/.stamp-$1"; }

if ! once freetype 2.15.0; then
    fetch freetype 2.15.0 https://download.savannah.gnu.org/releases/freetype/freetype-2.15.0.tar.xz \
        93cd47eb719c325107f2d3cf087d06299e944c3b48a40b55537302304dea1dd5
    rm -rf "$B/freetype"
    meson setup "$B/freetype" "$SRC/freetype-2.15.0" --cross-file "$M/cross.txt" --prefix "$P" \
        --default-library static --buildtype release \
        -Dzlib=disabled -Dbzip2=disabled -Dpng=disabled -Dharfbuzz=disabled -Dbrotli=disabled
    ninja -C "$B/freetype" -j"$J" install
    done_ freetype 2.15.0
fi
if ! once fribidi 1.0.18; then
    fetch fribidi 1.0.18 https://github.com/fribidi/fribidi/releases/download/v1.0.18/fribidi-1.0.18.tar.xz \
        1de5e8073d035388b71d0b2d452b1da1f8caeea8a7702997b401fe1b6250727f
    rm -rf "$B/fribidi"
    meson setup "$B/fribidi" "$SRC/fribidi-1.0.18" --cross-file "$M/cross.txt" --prefix "$P" \
        --default-library static --buildtype release -Ddocs=false -Dtests=false -Dbin=false
    ninja -C "$B/fribidi" -j"$J" install
    done_ fribidi 1.0.18
fi
if ! once harfbuzz 15.1.0; then
    fetch harfbuzz 15.1.0 https://github.com/harfbuzz/harfbuzz/releases/download/15.1.0/harfbuzz-15.1.0.tar.xz \
        0fc7c565443a5f4be7da65ac5ee5bd737d9b158dc908708b7689a0a5796b0c8d
    rm -rf "$B/harfbuzz"
    meson setup "$B/harfbuzz" "$SRC/harfbuzz-15.1.0" --cross-file "$M/cross.txt" --prefix "$P" \
        --default-library static --buildtype release \
        -Dfreetype=enabled -Dglib=disabled -Dgobject=disabled -Dcairo=disabled -Dicu=disabled \
        -Dtests=disabled -Dutilities=disabled -Ddocs=disabled -Dbenchmark=disabled
    ninja -C "$B/harfbuzz" -j"$J" install
    done_ harfbuzz 15.1.0
fi
if ! once libass 0.17.5; then
    fetch libass 0.17.5 https://github.com/libass/libass/releases/download/0.17.5/libass-0.17.5.tar.xz \
        2dca25c0e0c837ddf00b52011b3f82cac1e4ddd3ad018227806b0c2288864acc
    mkdir -p "$B/libass" && cd "$B/libass"
    "$SRC/libass-0.17.5/configure" --host=x86_64-w64-mingw32 --prefix="$P" --disable-shared --enable-static \
        --disable-fontconfig --disable-require-system-font-provider --enable-directwrite --disable-coretext \
        PKG_CONFIG="pkgconf --static"
    make -j"$J" && make install
    done_ libass 0.17.5
fi
if ! once ffmpeg 9.0.3; then
    fetch ffmpeg 9.0.3 https://ffmpeg.org/releases/ffmpeg-9.0.3.tar.xz \
        ca9648b3add91f598ae8fecdddc18d8e58adc210efff22fd14a3ed39664aa7da
    mkdir -p "$B/ffmpeg" && cd "$B/ffmpeg"
    # avfilter: only the audio-tempo graph (abuffer, atempo, aformat).
    "$SRC/ffmpeg-9.0.3/configure" --prefix="$P" --arch=x86_64 --target-os=mingw32 \
        --cross-prefix=x86_64-w64-mingw32- \
        --enable-static --disable-shared --disable-programs --disable-doc --disable-autodetect --disable-debug \
        --disable-avdevice --disable-network --disable-everything \
        --enable-avfilter \
        --enable-filter=abuffer,abuffersink,atempo,aformat,aresample,volume \
        --enable-decoder=h264,hevc,vp9,mpeg4,aac,mp3,flac,opus,vorbis,pcm_s16le,ass,ssa,subrip \
        --enable-parser=h264,hevc,vp9,aac,mpegaudio,flac,opus,vorbis \
        --enable-demuxer=matroska,mov,mp3,flac,ogg,wav,mpegts,ass \
        --enable-protocol=file
    make -j"$J" && make install
    done_ ffmpeg 9.0.3
fi
echo "media prefix ready: $P"
