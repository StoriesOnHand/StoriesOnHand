"""Keep published Docker and UI release versions synchronized."""
import json
from pathlib import Path
import re
import unittest

from storiesonhand_web.updates import validate_manifest

ROOT=Path(__file__).resolve().parents[1]


class ReleaseVersionTests(unittest.TestCase):
    def test_build_and_release_history_agree(self):
        manifest=json.loads((ROOT/'assets/release_notes.json').read_text(encoding='utf8'))
        self.assertEqual(json.loads((ROOT/'storiesonhand_web/release_notes.json').read_text(encoding='utf8')),manifest)
        current=validate_manifest(manifest,max_entries=1000)['releases'][0]['version']
        self.assertRegex(current,r'^(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}$')
        self.assertEqual(manifest['releases'][0]['version'],current)
        versions=re.findall(r'^ARG APP_VERSION=([^\s]+)',(ROOT/'Dockerfile').read_text(),re.M)
        self.assertEqual(versions,[current,current])
