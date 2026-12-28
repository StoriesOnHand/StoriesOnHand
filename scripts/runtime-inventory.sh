#!/bin/bash
# Record the entire installed Debian set, not just the libvips closure.
set -euo pipefail
mkdir -p /opt/runtime/notices
cd /opt/runtime
dpkg-query -W -f='${db:Status-Status}\t${Package}\t${Version}\t${source:Package}=${source:Version}\t${Pre-Depends}, ${Depends}\n' |
    awk -F '\t' '$1 == "installed"' > packages.tsv
while IFS=$'\t' read -r status pkg version source deps; do
    cp -L "/usr/share/doc/$pkg/copyright" "notices/$pkg.txt"
done < packages.tsv
apt-cache policy libmbedcrypto16 libxml2 ffmpeg tesseract-ocr libc6 > candidates.txt
apt-get -s dist-upgrade > upgrades.txt
ffmpeg -buildconf > ffmpeg.txt 2>&1
tesseract --version > tesseract.txt 2>&1
python -VV > python.txt
# Resolve source locations without conflating a locator with accompanying source.
cut -f4 packages.tsv | sort -u > sources.txt
xargs -a sources.txt apt-get --print-uris --only-source source > locations.txt
# Include the actual FFmpeg and OCR source packages alongside native sources.
mkdir media
cd media
awk -F '\t' '$2 == "ffmpeg" || $2 == "tesseract-ocr" {print $4}' ../packages.tsv |
    xargs apt-get source --only-source --download-only
cd ..
sha256sum media/* > media.txt
