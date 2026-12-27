"""Check public defaults, not the CI-only candidate image override."""
import json
import re
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TEMPLATES = ('compose.yaml', 'assets/compose.yaml', 'assets/compose.starter.yaml')
IMAGE = 'ghcr.io/storiesonhand/storiesonhand:latest'
READING = re.compile(r'reader|reading|books?|manga|manhwa|manhua|comic|kavita|komga|calibre|audiobookshelf', re.I)


class ComposeDefaults(unittest.TestCase):
    def test_public_installs(self):
        for filename in TEMPLATES:
            with self.subTest(template=filename):
                path = ROOT / filename
                rendered = subprocess.check_output([
                    'docker', 'compose', '-p', 'soh-defaults', '--env-file', '/dev/null', '--profile', '*',
                    '-f', str(path), 'config', '--format', 'json', '--no-path-resolution',
                ], cwd=ROOT, text=True)
                self.check_template(path, rendered)

    def check_template(self, path, rendered):
        filename = path.relative_to(ROOT).as_posix()
        self.assertNotRegex(rendered, READING)
        self.assertNotRegex(path.read_text(), READING)
        services = json.loads(rendered)['services']
        self.assertEqual(set(services), {'storiesonhand'})
        app = services['storiesonhand']
        self.assertNotIn('build', app)
        self.assertEqual(app['image'], IMAGE)
        self.assertEqual(app['pull_policy'], 'always')
        self.assertTrue(app['read_only'])
        self.assertFalse(app.get('healthcheck', {}).get('disable'))
        mounts = {v['target']: v for v in app['volumes']}
        for target in ('/data', '/testing'):
            self.assertFalse(mounts[target].get('read_only'))
        config = app['environment']['STORIESONHAND_CONFIG']
        self.assertEqual(config, '/config/settings.json' if filename == 'compose.yaml'
                 else '/data/settings.json')
        self.assertFalse(mounts[str(Path(config).parent)].get('read_only'))
        for target in ('/downloads', '/library'):
            self.assertIn(':' + target, path.read_text())


if __name__ == '__main__':
    unittest.main()
