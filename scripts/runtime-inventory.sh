#!/bin/bash
set -euo pipefail
mkdir -p /opt/runtime/{notices,media}
cd /opt/runtime
apk --no-cache policy mbedtls3 libxml2 ffmpeg tesseract-ocr musl > candidates.txt
apk --no-cache upgrade --simulate > upgrades.txt
ffmpeg -buildconf > ffmpeg.txt 2>&1
for flag in librist libxml2 libx264 gpl; do grep -q -- "--enable-$flag" ffmpeg.txt; done
if grep -q -- '--enable-nonfree' ffmpeg.txt; then exit 1; fi
tesseract --version > tesseract.txt 2>&1
python -VV > python.txt
python - <<'PY'
import hashlib
import re
import shutil
import time
from pathlib import Path
from urllib.request import urlopen

# APK installed records are from signed repositories; never execute recipes.
records = {}
for block in Path('/lib/apk/db/installed').read_text().strip().split('\n\n'):
    pkg = dict(line.split(':', 1) for line in block.splitlines() if ':' in line)
    records[pkg['P']] = pkg
sources = set()
with open('packages.tsv', 'w') as packages, open('locations.txt', 'w') as urls:
    for name, p in sorted(records.items()):
        ver, origin, commit = p['V'], p['o'], p['c']
        assert re.fullmatch('[a-f0-9]{40}', commit), (name, commit)
        print('installed', name, ver, origin+'='+ver, p.get('D',''), sep='\t', file=packages)
        address = f'https://github.com/alpinelinux/aports/tree/{commit}'
        print(name, address+'/main/'+origin, address+'/community/'+origin, file=urls)
        Path('notices', name+'.txt').write_text(f"{name} {ver}\n{p['L']}\n{origin} {commit}\n{p.get('U','')}\n")
        sources.add((origin, ver, commit))
Path('sources.txt').write_text(''.join(' '.join(t)+'\n' for t in sorted(sources)))

def fetch(url, target, digest=None):
    for attempt in range(3):
        try:
            with urlopen(url, timeout=90) as src, target.open('wb') as out:
                shutil.copyfileobj(src, out)
            if digest:
                with target.open('rb') as inp:
                    if hashlib.file_digest(inp, 'sha512').hexdigest() != digest:
                        raise ValueError(target)
            return
        except OSError:
            if attempt == 2:
                raise
            time.sleep(2)

for name in ('ffmpeg','tesseract-ocr'):
    p = records[name]
    root = f"https://raw.githubusercontent.com/alpinelinux/aports/{p['c']}/community/{name}/"
    recipe = Path('media',name+'.APKBUILD')
    fetch(root+'APKBUILD',recipe)
    text = recipe.read_text()
    files = re.findall(r'^([a-f0-9]{128})\s+([\w.+-]+)$', text, re.M)
    assert files and any(p['V'].split('-r')[0] in f for _, f in files)
    for digest, filename in files:
        mirror = 'https://distfiles.alpinelinux.org/distfiles/v3.25/'
        fetch((root if filename.endswith('.patch') else mirror)+filename, Path('media',filename), digest)
PY
sha256sum media/* > media.txt
