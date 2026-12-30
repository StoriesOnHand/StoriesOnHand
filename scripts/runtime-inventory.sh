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
        ver = p['V']
        if name == '.python-rundeps':
            # Official Python Dockerfile creates this virtual dependency group.
            assert p.get('D') and not p.get('R')
            print('installed', name, ver, 'docker-library/python', p['D'], sep='\t', file=packages)
            print(name, 'https://github.com/docker-library/python/blob/fe8f639a49fc86ff2976eabe836322d4c6ccc360/3.13/alpine3.25/Dockerfile', file=urls)
            Path('notices', name+'.txt').write_text('Virtual dependency group: '+p['D']+'\n')
            continue
        assert p.get('o') and p.get('c'), (name, sorted(p))
        origin, commit = p['o'], p['c']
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

# Freeze source recipes independently of the archive mirror. Changes require review.
pins = {
    "gcc": "1a6fee3f636f265e2b978f672558a9abe24d1c4085ce8dde006b7cf0dd099680",
    "expat": "639f1221c09ac2f3598cd8b4497c78be21a9e20ce671b298becf8531473ddf57",
    "ffmpeg": "597aa1948baa9bf560457705b5905f4b58477306cf38920591d17d4110a392c3",
    "gettext": "e22f0eecaf4e5f1f5febe725f47ee019481ded75cdcf76d3c9dd5e7a9e590d13",
    "glib": "c830d3fe2f5f807c146237671ff83cae7357572e6253b82c4d380f9c1be6983a",
    "lcms2": "c5139c147717cf1a3fbe40393f518ec959a52657ba15acb7d1ea134c924b779b",
    "libeconf": "a2161821e925fdf8d827ce204c56fbd6375424884853f1ffcd0dfc753c770444",
    "libexif": "b34d0cf2282ed717f364e7098cf39967a4720d503f6490d095d917b33a755cf6",
    "libffi": "65191ffc0078890e3ff2c3632f77338e77858b2fc0755431445b8649a5d5ebb3",
    "libjpeg-turbo": "1218c9432f4de37d43ed320d4ddb78989f0e9f8660f00c67df8505240821de61",
    "libpng": "1de1354d00b75a9acec130edbcc5c3eeceb8d65a37b73737c6e716fe2dc176b2",
    "libwebp": "fa01d83adb827d69372ef67b622ad667f4e39f94b4a85aeabef733e88d9f3d8a",
    "musl": "48d934ed0eaac7737f888db8629fc64b9afbd23a669c7959c1173536d4cf62f7",
    "pcre2": "49a612c42929ff12532525282be2e7bb2146b40321e170ca8c03ec6824de25be",
    "tesseract-ocr": "a8a536d15b32426bd22ca6bf2dcdbd5e5b86e7cb02825dea405226581bc2ffd3",
    "util-linux": "6ebbc22778fbd7945fc6bf9fd04f381fe2a2557e9a2bc1bab0262c7589559ed4",
    "zlib": "f03e134596ecd53717a25715fd7b7616a0ad42a151246ee9c2a06242370ec51b"
}
owners = {line.split(' is owned by ')[1] for line in Path('/opt/vips/source/packages.txt').read_text().splitlines()}
linked = {key+'-'+p['V']: p for key,p in records.items() if key+'-'+p['V'] in owners}
assert set(linked) == owners
required = {p['o']:p for p in linked.values()}
required.update({key: records[key] for key in ('ffmpeg','tesseract-ocr')})
for name,p in sorted(required.items()):
    repo = 'community' if name in ('ffmpeg','tesseract-ocr','libexif') else 'main'
    root = f"https://raw.githubusercontent.com/alpinelinux/aports/{p['c']}/{repo}/{name}/"
    recipe = Path('media',name+'.APKBUILD')
    fetch(root+'APKBUILD',recipe)
    assert hashlib.sha256(recipe.read_bytes()).hexdigest() == pins[name], name
    text = recipe.read_text()
    files = re.findall(r'^([a-f0-9]{128})\s+([\w.+-]+)$', text, re.M)
    assert files and len(files) == len(re.findall(r'^[a-f0-9]{128}', text, re.M)), name
    for digest, filename in files:
        mirror = 'https://distfiles.alpinelinux.org/distfiles/v3.25/'
        url = (mirror if '.tar.' in filename or filename.endswith('.patch.gz') else root)+filename
        print('Source', url, flush=True)
        fetch(url, Path('media',filename), digest)
PY
sha256sum media/* > media.txt
