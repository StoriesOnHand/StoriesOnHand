"""Distribution includes required notices without unused applications or private data."""
from pathlib import Path
import importlib.util
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]


class SourcePackageTests(unittest.TestCase):
    def test_source_offer_preserves_the_actual_reused_material_licenses(self):
        spec = importlib.util.spec_from_file_location('source_package', ROOT/'scripts/package_source.py')
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with tempfile.TemporaryDirectory(prefix='stories-source-package-') as folder:
            destination = Path(folder)/'source.tar.gz'
            module.package(destination)
            with tarfile.open(destination) as archive:
                names = {entry.name for entry in archive.getmembers()}
                for relative in ('LICENSE', 'NOTICE.md', 'THIRD_PARTY_NOTICES.md',
                                 'licenses/Seerr-MIT.txt', 'licenses/Shelfmark-MIT.txt',
                                 'storiesonhand_web/data/TRaSH-MIT.txt'):
                    self.assertEqual(archive.extractfile('storiesonhand/'+relative).read(),
                                     (ROOT/relative).read_bytes())
                self.assertEqual({name for name in names if '/components/' in name},
                                 {'storiesonhand/'+path.relative_to(ROOT).as_posix()
                                  for path in (ROOT/'ui/src/components').glob('*') if path.suffix in ('.tsx','.css')})
                for relative in ('ui/package-lock.json', 'ui/src/components/AppShell.tsx', 'licenses/Video-Hub.txt'):
                    self.assertEqual(archive.extractfile('storiesonhand/'+relative).read(), (ROOT/relative).read_bytes())
                self.assertFalse(any('/node_modules/' in name for name in names))
                self.assertFalse(any(Path(name).name in ('settings.json', 'connections.enc') for name in names))

    def test_image_copies_required_notices_and_licenses_before_packaging(self):
        recipe = (ROOT/'Dockerfile').read_text(encoding='utf-8')
        self.assertIn('COPY licenses ./licenses', recipe)
        self.assertIn('COPY LICENSE NOTICE.md THIRD_PARTY_NOTICES.md', recipe)
        self.assertLess(recipe.index('COPY licenses'), recipe.index('RUN python scripts/package_source.py'))
