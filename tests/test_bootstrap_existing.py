"""Fresh-install permissions must never rewrite an existing installation."""
import os,tempfile,unittest
from pathlib import Path
from unittest.mock import patch
from storiesonhand_web.bootstrap import main

class ExistingBootstrapTests(unittest.TestCase):
    def test_existing_configuration_refuses_before_prompts_or_permission_changes(self):
        with tempfile.TemporaryDirectory() as folder:
            root=Path(folder);path=root/'settings.json';path.write_text('fictional existing settings',encoding='utf-8')
            before=(root.stat().st_mode,path.stat().st_mode,path.read_bytes())
            with patch.dict(os.environ,{'STORIESONHAND_CONFIG':str(path)}),patch('builtins.input',side_effect=AssertionError('Must not prompt')),patch('getpass.getpass',side_effect=AssertionError('Must not prompt')):
                with self.assertRaises(SystemExit):main()
            self.assertEqual((root.stat().st_mode,path.stat().st_mode,path.read_bytes()),before)
