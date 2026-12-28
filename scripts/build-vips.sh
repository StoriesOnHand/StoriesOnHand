#!/bin/sh
# Usage: sh scripts/build-vips.sh /absolute/prefix [unpacked-source]
set -eu
prefix=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$prefix/source"
if [ "$#" = 2 ]; then
    src=$2
else
    archive=$prefix/source/vips-8.18.8.tar.xz
    curl --retry 3 -fsSL https://github.com/libvips/libvips/releases/download/v8.18.8/vips-8.18.8.tar.xz -o "$archive"
    echo "7871fc98498d90879d866b7de46cb52209dc859de7662dd6f596e7b0ff95014b  $archive" | sha256sum -c -
    tar -xJf "$archive" -C "$work"
    src=$work/vips-8.18.8
fi
meson setup "$work/out" "$src" --prefix="$prefix" --libdir=lib --wrap-mode=nofallback \
    -Ddebug="${VIPS_DEBUG:-false}" -Dauto_features=disabled -Dmodules=disabled -Dcplusplus=false -Dexamples=false \
    -Djpeg=enabled -Dpng=enabled -Dwebp=enabled -Dexif=enabled -Dlcms=enabled \
    -Dzlib=enabled -Dnsgif=true -Dppm=false -Danalyze=false -Dradiance=false
meson compile -C "$work/out" -j 4
meson install -C "$work/out"
cp "$src/LICENSE" "$prefix/source/libvips-LICENSE"
cp "$src/libvips/foreign/libnsgif/COPYING" "$prefix/source/libnsgif-COPYING"
