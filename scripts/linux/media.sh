#!/usr/bin/env bash
# Builds the static media libraries a portable Linux build links:
# freetype, fribidi, harfbuzz, expat, fontconfig, libass and the minimal
# ffmpeg of scripts/windows/media.sh (same versions, same pinned sums),
# so the programs need nothing beyond glibc, libstdc++ and libasound,
# which every desktop has. For the release CI's AppImage and tarball;
# a local build links the system's libraries instead. Build it on the
# oldest glibc it should run on (CI uses Ubuntu 22.04). Needs gcc, g++,
# meson >= 1.11, ninja, pkgconf, gperf, nasm, curl, make.
#
# fontconfig reads the system's own configuration (/etc/fonts) and cache
# (/var/cache/fontconfig), so libass finds the fonts installed.
#
# Everything lands in $MOOSUB_LINUX_MEDIA (default: <main checkout>/
# .worktrees/linux-media): prefix/ is what scripts/build-linux.sh links,
# src/ and build/ are caches. Each component leaves prefix/.stamp-<name>
# holding its version; delete a stamp to rebuild it.
# Usage: scripts/linux/media.sh
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
common=$(git -C "$here" rev-parse --path-format=absolute --git-common-dir)
M=${MOOSUB_LINUX_MEDIA:-$(dirname "$common")/.worktrees/linux-media}
J=${JOBS:-6}
P=$M/prefix SRC=$M/src B=$M/build
mkdir -p "$P" "$SRC" "$B"
export PKG_CONFIG_LIBDIR=$P/lib/pkgconfig PKG_CONFIG_PATH=
# the archives go into position-independent executables
export CFLAGS="-O2 -fPIC" CXXFLAGS="-O2 -fPIC"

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
meson_() { # name version [options...]
    local name=$1 version=$2
    shift 2
    rm -rf "$B/$name"
    meson setup "$B/$name" "$SRC/$name-$version" --prefix "$P" --libdir lib \
        --default-library static --buildtype release "$@"
    ninja -C "$B/$name" -j"$J" install
}

if ! once freetype 2.15.0; then
    fetch freetype 2.15.0 https://download.savannah.gnu.org/releases/freetype/freetype-2.15.0.tar.xz \
        93cd47eb719c325107f2d3cf087d06299e944c3b48a40b55537302304dea1dd5
    meson_ freetype 2.15.0 \
        -Dzlib=disabled -Dbzip2=disabled -Dpng=disabled -Dharfbuzz=disabled -Dbrotli=disabled
    done_ freetype 2.15.0
fi
if ! once fribidi 1.0.18; then
    fetch fribidi 1.0.18 https://github.com/fribidi/fribidi/releases/download/v1.0.18/fribidi-1.0.18.tar.xz \
        1de5e8073d035388b71d0b2d452b1da1f8caeea8a7702997b401fe1b6250727f
    meson_ fribidi 1.0.18 -Ddocs=false -Dtests=false -Dbin=false
    done_ fribidi 1.0.18
fi
if ! once harfbuzz 15.1.0; then
    fetch harfbuzz 15.1.0 https://github.com/harfbuzz/harfbuzz/releases/download/15.1.0/harfbuzz-15.1.0.tar.xz \
        0fc7c565443a5f4be7da65ac5ee5bd737d9b158dc908708b7689a0a5796b0c8d
    meson_ harfbuzz 15.1.0 \
        -Dfreetype=enabled -Dglib=disabled -Dgobject=disabled -Dcairo=disabled -Dicu=disabled \
        -Dtests=disabled -Dutilities=disabled -Ddocs=disabled -Dbenchmark=disabled
    done_ harfbuzz 15.1.0
fi
if ! once expat 2.11.0; then
    fetch expat 2.11.0 https://github.com/libexpat/libexpat/releases/download/R_2_11_0/expat-2.11.0.tar.xz \
        61e7614b602201c28a189dafee78f5bceaee192bbde46a930752ff09cf5542fa
    mkdir -p "$B/expat" && cd "$B/expat"
    "$SRC/expat-2.11.0/configure" --prefix="$P" --libdir="$P/lib" --disable-shared --enable-static \
        --without-docbook --without-examples --without-tests --without-xmlwf
    make -j"$J" && make install
    done_ expat 2.11.0
fi
if ! once fontconfig 2.19.0; then
    fetch fontconfig 2.19.0 https://gitlab.freedesktop.org/api/v4/projects/890/packages/generic/fontconfig/2.19.0/fontconfig-2.19.0.tar.xz \
        726aa8ef573c08ae3a721ed537dea45070bd23f531b369a5b65034f4e3553227
    meson_ fontconfig 2.19.0 --sysconfdir /etc --localstatedir /var \
        -Ddoc=disabled -Dnls=disabled -Dtests=disabled -Dtools=disabled -Dcache-build=disabled \
        -Diconv=disabled -Dxml-backend=expat -Dfontations=disabled -Dwoff=disabled -Dwoff2=disabled
    done_ fontconfig 2.19.0
fi
if ! once libass 0.17.5; then
    fetch libass 0.17.5 https://github.com/libass/libass/releases/download/0.17.5/libass-0.17.5.tar.xz \
        2dca25c0e0c837ddf00b52011b3f82cac1e4ddd3ad018227806b0c2288864acc
    rm -rf "$B/libass" && mkdir -p "$B/libass" && cd "$B/libass"
    "$SRC/libass-0.17.5/configure" --prefix="$P" --libdir="$P/lib" --disable-shared --enable-static \
        --enable-fontconfig --disable-require-system-font-provider \
        PKG_CONFIG="pkgconf --static"
    make -j"$J" && make install
    done_ libass 0.17.5
fi
if ! once ffmpeg 9.0.3; then
    fetch ffmpeg 9.0.3 https://ffmpeg.org/releases/ffmpeg-9.0.3.tar.xz \
        ca9648b3add91f598ae8fecdddc18d8e58adc210efff22fd14a3ed39664aa7da
    rm -rf "$B/ffmpeg" && mkdir -p "$B/ffmpeg" && cd "$B/ffmpeg"
    # avfilter: only the audio-tempo graph (abuffer, atempo, aformat).
    "$SRC/ffmpeg-9.0.3/configure" --prefix="$P" --libdir="$P/lib" --arch=x86_64 --target-os=linux \
        --enable-pic --enable-static --disable-shared --disable-programs --disable-doc --disable-autodetect \
        --disable-debug --disable-avdevice --disable-network --disable-everything \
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
