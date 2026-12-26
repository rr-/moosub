#!/usr/bin/env bash
# Builds static freetype, fribidi, harfbuzz, libass (DirectWrite, no
# fontconfig) and a minimal ffmpeg for x86_64-w64-mingw32 into $S/prefix.
# Expects sources unpacked as $S/dl-<name>/<name>-<ver> (see versions
# below): ffmpeg 9.0.3, libass 0.17.5, freetype 2.15.0, fribidi 1.0.18,
# harfbuzz 15.1.0. Usage: S=<scratch dir> media/build.sh
set -ex
: "${S:?scratch dir}"
cp "$(dirname "$0")/cross.txt" "$S/cross.txt"
P=$S/prefix
export PKG_CONFIG_LIBDIR=$P/lib/pkgconfig PKG_CONFIG_PATH=
cd $S/dl-freetype/freetype-2.15.0
meson setup $S/b-freetype --cross-file $S/cross.txt --prefix $P --default-library static --buildtype release \
  -Dzlib=disabled -Dbzip2=disabled -Dpng=disabled -Dharfbuzz=disabled -Dbrotli=disabled
ninja -C $S/b-freetype install
cd $S/dl-fribidi/fribidi-1.0.18
meson setup $S/b-fribidi --cross-file $S/cross.txt --prefix $P --default-library static --buildtype release -Ddocs=false -Dtests=false -Dbin=false
ninja -C $S/b-fribidi install
cd $S/dl-harfbuzz/harfbuzz-15.1.0
meson setup $S/b-harfbuzz --cross-file $S/cross.txt --prefix $P --default-library static --buildtype release \
  -Dfreetype=enabled -Dglib=disabled -Dgobject=disabled -Dcairo=disabled -Dicu=disabled -Dtests=disabled -Dutilities=disabled -Ddocs=disabled -Dbenchmark=disabled
ninja -C $S/b-harfbuzz install
mkdir -p $S/b-libass && cd $S/b-libass
$S/dl-libass/libass-0.17.5/configure --host=x86_64-w64-mingw32 --prefix=$P --disable-shared --enable-static \
  --disable-fontconfig --disable-require-system-font-provider --enable-directwrite --disable-coretext \
  PKG_CONFIG="pkgconf --static"
make -j16 && make install
mkdir -p $S/b-ffmpeg && cd $S/b-ffmpeg
$S/dl-ffmpeg/ffmpeg-9.0.3/configure --prefix=$P --arch=x86_64 --target-os=mingw32 --cross-prefix=x86_64-w64-mingw32- \
  --enable-static --disable-shared --disable-programs --disable-doc --disable-autodetect --disable-debug \
  --disable-avdevice --disable-avfilter --disable-network --disable-everything \
  --enable-decoder=h264,hevc,vp9,mpeg4,aac,mp3,flac,opus,vorbis,pcm_s16le,ass,ssa,subrip \
  --enable-parser=h264,hevc,vp9,aac,mpegaudio,flac,opus,vorbis \
  --enable-demuxer=matroska,mov,mp3,flac,ogg,wav,mpegts,ass \
  --enable-protocol=file
make -j16 && make install
