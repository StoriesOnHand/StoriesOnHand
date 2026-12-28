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
for name, expected in [('pyvips', '3.2.0'), ('pyvips-binary', '8.18.8')]:
    dist = metadata.distribution(name)
    assert dist.version == expected
    print(name, dist.metadata.get('License-Expression') or dist.metadata.get('License'))
    print(dist.read_text('WHEEL'))
    libraries = []
    for file in dist.files:
        if 'license' in str(file).lower() or 'notice' in str(file).lower():
            print('notice', file)
        if '.so' in file.name:
            libraries.append(file)
            output = subprocess.check_output(['ldd', str(file.locate())], text=True)
            print(file, file.size, output)
            assert 'not found' not in output
    if name == 'pyvips-binary':
        assert libraries
print('Native raster dependencies resolved; no Pillow or PIL')
