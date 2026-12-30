import unittest
from unittest.mock import Mock,patch
from flask import Flask
from storiesonhand_web.provider_engine import register

class MigrationTests(unittest.TestCase):
    def test_effective_summary_only_exports_non_secret_state(self):
        from storiesonhand_web.onboarding import effective_settings
        import tempfile,sqlite3,json
        from pathlib import Path
        from contextlib import closing
        with tempfile.TemporaryDirectory() as root,closing(sqlite3.connect(':memory:')) as db:
            db.execute('CREATE TABLE engine_setting(key,value)')
            db.execute("INSERT INTO engine_setting VALUES('onboarding-complete','1')")
            effective_settings(db,dict(data_dir=root,initial_setup_required=True,engine=dict(import_mode='shared-library'),session_secret='private-example'))
            self.assertEqual(json.loads((Path(root)/'effective-settings.json').read_text()),
                dict(initial_setup_required=False,engine=dict(import_mode='shared-library')))

    def test_preview_import_and_protected_fields(self):
        engine=Mock()
        schema=dict(name='Generic',protocol='usenet',implementation='Newznab',definitionName='Newznab',fields=[dict(name='apiKey')])
        engine.schemas={'example':schema}
        engine.configured.return_value=[]
        app=Flask(__name__)
        with patch('storiesonhand_web.provider_engine.Engine',return_value=engine):
            import threading
            engine.lock=threading.RLock()
            register(app,{'indexer_connector':{'url':'https://example.invalid'}},lambda f:f)
        client=app.test_client()
        path='/api/admin/provider-migration'
        source=dict(schema,id=8,name='Original',enable=True,fields=[dict(name='apiKey',value='private-example')])
        with patch('storiesonhand_web.release_feed.bounded_get',return_value=[source]):
            preview=client.post(path,json={})
            self.assertNotIn('private-example',preview.text)
            item=preview.json['items'][0]
            self.assertTrue(client.post(path,json=item).json['ok'])
            args=engine.call.call_args.args
            self.assertEqual(args[:2],('','POST'))
            self.assertFalse(args[2]['enable'])
            self.assertNotIn('id',args[2])
            self.assertEqual(args[2]['fields'][0]['value'],'private-example')
            source['fields'][0]['value']='********'
            self.assertEqual(client.post(path,json=item).status_code,422)
            engine.configured.return_value=[dict(name='original')]
            self.assertIn('Already',client.post(path,json={}).text)
            engine.call.assert_called_once()
