#!/bin/bash
# Test-branch runners only; no registry writes and no ignore list.
set -euo pipefail
cd "$RUNNER_TEMP"
docker run --rm --network none --read-only raster:trial cat /opt/runtime/packages.tsv > installed.tsv
docker run --rm --network none --read-only raster:trial python -B -c '
import sqlite3, pyexpat
with sqlite3.connect(":memory:") as db:
    db.execute("CREATE VIRTUAL TABLE sample USING fts5(title)")
    db.execute("INSERT INTO sample VALUES (?)", ("synthetic",))
    assert db.execute("SELECT title FROM sample WHERE sample MATCH ?", ("synthetic",)).fetchall() == [("synthetic",)]
print("Runtime SQLite", sqlite3.sqlite_version, "FTS5 OK; Python Expat", pyexpat.EXPAT_VERSION)
'
case $(uname -m) in
  x86_64) arch=64bit; hash=c9504e6ff8184b91e8e7266c84ad8538f76347f1e5488e07cb083855883cd9a6 ;;
  aarch64) arch=ARM64; hash=fd74c0251b136a68532f1cdbe38c3a52c2da1b4f11b0b81f643babfbc36ca595 ;;
  *) exit 1 ;;
esac
curl --retry 3 -fsSL https://github.com/aquasecurity/trivy/releases/download/v0.77.0/trivy_0.77.0_Linux-$arch.tar.gz -o scanner.tar.gz
echo "$hash  scanner.tar.gz" | sha256sum -c -
tar -xzf scanner.tar.gz trivy
./trivy image --image-src docker --scanners vuln --list-all-pkgs --format json --output report.json raster:trial
./trivy --version
curl -fsS --retry 3 -H 'Content-Type: application/json' -d '{"commit":"e6a50357a4267357b948f8fd48bc6ec19a29ef0f"}' https://api.osv.dev/v1/query > upstream.json
python3 - <<'PY'
import json
from collections import Counter
from pathlib import Path
report = json.loads(Path('report.json').read_bytes())
print('Image', report['Metadata']['ImageID'], report['Metadata']['OS'])
assert report['Metadata']['ImageID'] == Path('runtime.id').read_text().strip()
assert report['Metadata']['OS']['Family'] == 'alpine'
assert report['Metadata']['OS']['Name'].startswith('3.25.')
packages = set()
installed = {tuple(line.split('\t')[1:3]) for line in Path('installed.tsv').read_text().splitlines()}
counts = Counter()
for row in report['Results']:
    if row.get('Type') == 'alpine':
        packages.update((p['Name'], p['Version']) for p in row['Packages'])
    if row.get('Vulnerabilities'):
        print('Target', row['Target'])
    for v in row.get('Vulnerabilities', []):
        if row['Type'] != 'alpine':
            print('Location', v.get('PkgPath'), v.get('PkgID'))
        print('FINDING', row['Type'], v['PkgName'], v['InstalledVersion'], v['VulnerabilityID'], v['Severity'], v.get('FixedVersion', '-'))
        counts[v['Severity']] += 1
print('Alpine packages', len(packages), 'findings', dict(counts))
print('Missing/extra APK versions', sorted(installed - packages), sorted(packages - installed))
assert packages == installed
assert {'ffmpeg', 'libjpeg-turbo', 'libwebp', 'libpng', 'libexif', 'lcms2', 'librist', 'libxml2',
        'mbedtls3', 'musl', 'tesseract-ocr', 'tesseract-ocr-data-eng'} <= {name for name, _ in packages}
assert any(row.get('Type') == 'python-pkg' and any(p['Name'] == 'pyvips' for p in row.get('Packages', []))
           for row in report['Results'])
upstream = json.loads(Path('upstream.json').read_bytes())
print('OSV libvips v8.18.8 Git matches', [v['id'] for v in upstream.get('vulns', [])])
assert not upstream.get('next_page_token') and not upstream.get('error')
if counts or upstream.get('vulns'):
    raise SystemExit('Distribution blocked: unresolved audit findings')
PY
