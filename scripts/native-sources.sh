#!/bin/bash
# Run during the image build only. apt verifies sources against signed indexes.
set -euo pipefail
cd /opt/vips/source
sed -i 's/^Types: deb$/Types: deb deb-src/' /etc/apt/sources.list.d/debian.sources
apt-get update -qq
ldd ../lib/libvips.so.42 | tee linked.txt
! grep -q 'not found' linked.txt || exit 1
awk '$2 == "=>" && $3 ~ /^\// {print $3}' linked.txt | sort -u > libraries
mkdir notices
while read -r so; do
    real=$(realpath "$so")
    owner=$(dpkg-query -S "$real" 2>/dev/null || dpkg-query -S "${real#/usr}")
    pkg=${owner%%:*}
    dpkg-query -W -f='${Package} ${Version} ${source:Package}=${source:Version}\n' "$pkg"
    cp -L "/usr/share/doc/$pkg/copyright" "notices/$pkg.txt"
    sha256sum "$real" >> objects.sha256
done < libraries | sort -u > packages.txt
cat packages.txt
cut -d' ' -f3 packages.txt | sort -u > sources.txt
xargs -a sources.txt apt-get source --download-only --only-source
sha256sum *.dsc *.tar.* notices/* *-LICENSE *-COPYING > SHA256SUMS
sha256sum -c SHA256SUMS
