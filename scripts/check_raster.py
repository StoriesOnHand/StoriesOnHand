"""Offline CI evidence for both Linux runtime architectures."""
from importlib import metadata, util
import platform
import subprocess
import pyvips

print(platform.machine(), platform.libc_ver())
assert util.find_spec('PIL') is None
assert tuple(pyvips.version(i) for i in range(3)) == (8, 18, 8)
for dist in metadata.distributions():
    name = dist.metadata['Name'].lower()
    assert name != 'pillow'
    print(name, dist.version, 'requires:', [s for s in dist.requires or [] if 'extra ==' not in s])
from pathlib import Path
import hashlib
import os

assert util.find_spec('pyvips_binary') is None
assert not any(d.name.lower().replace('_', '-') == 'pyvips-binary' for d in metadata.distributions())
dist = metadata.distribution('pyvips')
assert dist.version == '3.2.0'
licenses = [p.locate() for p in dist.files if 'license' in str(p).lower() and p.locate().is_file()]
assert licenses
for notice in licenses:
    print(notice, notice.read_text())
paths = {Path(line.split()[-1]) for line in Path('/proc/self/maps').read_text().splitlines()
         if '/libvips.so.' in line}
assert len(paths) == 1, paths
library = paths.pop()
assert library.parent == Path(os.environ.get('EXPECTED_VIPS', '/opt/vips/lib')), library
print('loaded', library, hashlib.sha256(library.read_bytes()).hexdigest())
output = subprocess.check_output(['ldd', str(library)], text=True)
print(output)
assert 'not found' not in output
for soname in ('libjpeg.', 'libpng16.', 'libwebp.', 'liblcms2.', 'libexif.'):
    assert soname in output, soname
print('Native raster dependencies resolved; no Pillow or PIL')
