"""Behavioral browser-state regressions using fictional accounts and no network."""
from pathlib import Path
import shutil
import subprocess
import unittest


class BrowserAccountStateTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which('node'), 'Node.js is required for browser-state regressions')
    def test_mihon_import_only_exposes_canonical_series_links(self):
        result = subprocess.run(['node', '--test', str(Path(__file__).with_name('browser_mihon_import.cjs'))],
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    @unittest.skipUnless(shutil.which('node'), 'Node.js is required for browser-state regressions')
    def test_episode_monitoring(self):
        result = subprocess.run(['node', '--test', str(Path(__file__).with_name('browser_episode_monitoring.cjs'))],
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    @unittest.skipUnless(shutil.which('node'), 'Node.js is required for browser-state regressions')
    def test_recycle_settings_races(self):
        result = subprocess.run(['node', '--test', str(Path(__file__).with_name('browser_recycle_settings.cjs'))],
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    @unittest.skipUnless(shutil.which('node'), 'Node.js is required for browser-state regressions')
    def test_admin_media_type_visibility(self):
        result = subprocess.run(['node', '--test', str(Path(__file__).with_name('browser_media_types.cjs'))],
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    @unittest.skipUnless(shutil.which('node'), 'Node.js is required for browser-state regressions')
    def test_onboarding_catalog_requirements(self):
        result = subprocess.run(['node', '--test', str(Path(__file__).with_name('browser_onboarding.cjs'))],
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    @unittest.skipUnless(shutil.which('node'), 'Node.js is required for browser-state regressions')
    def test_native_settings_races(self):
        result = subprocess.run(['node', '--test', str(Path(__file__).with_name('browser_native_settings.cjs'))],
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    @unittest.skipUnless(shutil.which('node'), 'Node.js is required for browser-state regressions')
    def test_version_picker_races(self):
        result = subprocess.run(['node', '--test', str(Path(__file__).with_name('browser_version_picker.cjs'))],
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    @unittest.skipUnless(shutil.which('node'), 'Node.js is required for browser-state regressions')
    def test_account_changes_and_calendar_dates(self):
        result = subprocess.run(['node', '--test', str(Path(__file__).with_name('browser_account_state.cjs'))],
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


if __name__ == '__main__':
    unittest.main()
