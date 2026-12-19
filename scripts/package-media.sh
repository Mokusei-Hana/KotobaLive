#!/usr/bin/env bash
# On Ubuntu, install gcc-mingw-w64-x86-64-win32, nasm and 7zip.
set -euo pipefail
version=$1
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
ffmpeg=09108af8f40dcf63a8ce8a0cba87c1a65a7c0931
mpv=55de5f1627c4a1b308fb08d420a34d09798a34ec
build=4b2acbd735cb8ed6501fdcd910e152a84221163f
toolchain=75033c1e5b207aee88d0c44a5839331ba64dfb5d
base=KotobaLive_Media_${version}_x64
work=$(mktemp -d)
dest="$PWD/media-dist"
mkdir -p "$dest" "$work"/{runtime,source}
cp "$0" "$work/source/"
cp scripts/MEDIA-NOTICE.md "$work/runtime/"
cd "$work"
fetch() { curl --fail --location --retry 3 --proto '=https' -o "$1" "$2"; }
source_zip() { fetch "source/$2-$3.tar.gz" "https://codeload.github.com/$1/$2/tar.gz/$3"; }
source_zip FFmpeg FFmpeg "$ffmpeg"
source_zip mpv-player mpv "$mpv"
source_zip zhongfly mpv-winbuild "$build"
source_zip shinchiro mpv-winbuild-cmake "$toolchain"
fetch mpv.7z "https://github.com/zhongfly/mpv-winbuild/releases/download/2026-12-12-55de5f1627/mpv-dev-lgpl-x86_64-20261212-git-55de5f1627.7z"
echo "2728062565f661c024bf33af574ba9cd4db8f4eefc8c64ddb75e440dc7ee8b76  mpv.7z" | sha256sum -c
7z e mpv.7z -oruntime libmpv-2.dll
tar -xzf "source/mpv-$mpv.tar.gz" -C runtime --strip-components=1 "mpv-$mpv/Copyright" "mpv-$mpv/LICENSE.LGPL" "mpv-$mpv/LICENSE.GPL"
tar -xzf "source/FFmpeg-$ffmpeg.tar.gz"
cd "FFmpeg-$ffmpeg"
cp COPYING.LGPLv2.1 LICENSE.md ../runtime/
# Only local input, PCM output and the synthetic multi-track playback fixture.
./configure --arch=x86_64 --target-os=mingw32 --cross-prefix=x86_64-w64-mingw32- \
  --enable-cross-compile --enable-small --disable-autodetect --disable-doc --disable-debug \
  --disable-network --disable-ffplay --disable-devices --enable-indev=lavfi \
  --disable-encoders --enable-encoder=pcm_s16le,pcm_f32le,mpeg4 \
  --disable-muxers --enable-muxer=pcm_f32le,matroska \
  --disable-protocols --enable-protocol=file,pipe \
  --disable-filters --enable-filter=aresample,aformat,anull,anullsrc,sine,color,format,scale,null,trim,atrim \
  --extra-ldflags=-static
make -j"$(nproc)" ffmpeg.exe ffprobe.exe
cp ffmpeg.exe ffprobe.exe ../runtime/
cp ffbuild/config.log ../source/
cd ..
tar --sort=name --mtime=@0 --owner=0 --group=0 -C runtime -cf - . | xz -6 -T1 > "$dest/$base.tar.xz"
tar -cf "$dest/$base-source.tar" source
cd "$dest"
sha256sum "$base.tar.xz" "$base-source.tar" > SHA256SUMS.txt
jq -n --arg version "$version" --arg sha256 "$(cut -d ' ' -f1 < SHA256SUMS.txt | head -1)" \
  --argjson size "$(stat -c %s "$base.tar.xz")" \
  '{kind:"media", version:$version, sha256:$sha256, size:$size}' > feed-payload.json
