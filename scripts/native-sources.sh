#!/bin/bash
set -euo pipefail
cd /opt/vips/source
ldd ../lib/libvips.so.42 | tee linked.txt
awk '$2 == "=>" && $3 ~ /^\// {print $3}' linked.txt | sort -u > libraries
while read -r so; do
    real=$(realpath "$so")
    apk info --who-owns "$real"
    sha256sum "$real" >> objects.sha256
done < libraries | sort -u > packages.txt
test -s packages.txt
cat packages.txt
sha256sum *.tar.xz *-LICENSE *-COPYING linked.txt libraries packages.txt objects.sha256 > SHA256SUMS
sha256sum -c SHA256SUMS
