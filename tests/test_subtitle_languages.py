"""Fictional language catalogs, subtitle tags and admin-only refresh; no network."""
from contextlib import closing
from pathlib import Path
from unittest.mock import patch,Mock
import json
import sqlite3
import unittest
from storiesonhand_web.subtitle_languages import BUNDLED,SubtitleLanguages,validated,subtitle_language,sidecar_codes
from storiesonhand_web.subtitle_providers import SubtitleProviders,SubtitleProviderError
from storiesonhand_web.subtitles import Subtitles
import test_web


class SubtitleLanguageTests(unittest.TestCase):
    def test_complete_offline_catalog_and_region_tags(self):
        fetch=Mock();catalog=SubtitleLanguages(fetch)
        self.assertGreaterEqual(len(catalog.get()),105);fetch.assert_not_called()
        for code in ('af','ko','pt-br','pt-pt','zh-cn','zh-tw','zh-ca'):self.assertIn(code,BUNDLED)
        for raw,want in [('afr','af'),('ast','at'),('az','az-az'),('tok','tp'),('por','pt'),('zho','zh'),('por-BR','pt-br'),('zh_TW','zh-tw'),('zh-Hant','zh-tw')]:self.assertEqual(subtitle_language(raw),want)
        self.assertNotEqual(subtitle_language('chi'),'zh-cn');self.assertIn('afr',sidecar_codes('af'));self.assertIn('por-BR',sidecar_codes('pt-br'));self.assertNotIn('por',sidecar_codes('pt-br'))

    def test_refresh_is_bounded_cached_and_keeps_last_good_list(self):
        fetch=Mock(return_value={'data':[{'language_code':key,'language_name':name} for key,name in BUNDLED.items()]});catalog=SubtitleLanguages(fetch)
        catalog.get(refresh=True);catalog.get(refresh=True);self.assertEqual(fetch.call_count,1)
        fetch.side_effect=SubtitleProviderError('Fictional outage');catalog.next_manual_refresh=0
        self.assertEqual(catalog.get(refresh=True),BUNDLED)
        for bad in ({'data':[]},{'data':[{'language_code':'../../x','language_name':'Unsafe'}]},{'data':[{'language_code':'en','language_name':'Bad\nname'}]}):
            with self.assertRaises(ValueError):validated(bad)

    def test_region_is_sent_exactly_and_unsupported_adapters_are_not_called(self):
        providers=SubtitleProviders({'services':{'opensubtitles':{'api_key':'fictional'},'subdl':{'api_key':'fictional'}}})
        for code in ('af','pt-br','zh-tw'):
            with patch.object(providers,'opensubtitles',return_value=[]) as search,patch.object(providers,'gestdown') as gest,patch('storiesonhand_web.subdl.search') as sub:
                providers.search({'tmdbId':42,'tvdbId':42},code);self.assertEqual(search.call_args.args[1],code);gest.assert_not_called();sub.assert_not_called()

    def test_embedded_iso3_and_regional_streams_keep_their_identity(self):
        import tempfile
        with tempfile.TemporaryFile() as stream,patch('storiesonhand_web.subtitles.subprocess.run') as run:
            def probe(*args,**kwargs):
                kwargs['stdout'].write(json.dumps({'streams':[{'codec_type':'subtitle','tags':{'language':code}} for code in ('afr','por-BR','zho')]}).encode());return Mock(returncode=0)
            run.side_effect=probe
            self.assertEqual([row['language'] for row in Subtitles.embedded(stream,Path('fictional.mkv'))],['af','pt-br','zh'])
        import tempfile
        with tempfile.TemporaryDirectory() as folder:
            path=Path(folder)/'Fictional.mkv';path.with_suffix('.afr.srt').write_bytes(b'fictional')
            self.assertTrue(Subtitles.existing_sidecar(path,{'language':'af','forced':False,'hearing':'any'}))
            path.with_suffix('.por.srt').write_bytes(b'fictional')
            self.assertFalse(Subtitles.existing_sidecar(path,{'language':'pt-br','forced':False,'hearing':'any'}))


class SubtitleLanguageRoutesTests(unittest.TestCase):
    setUp=test_web.WebTests.setUp
    tearDown=test_web.WebTests.tearDown
    get=test_web.WebTests.get
    post=test_web.WebTests.post
    login=test_web.WebTests.login

    def test_catalog_is_admin_only_and_new_codes_save_without_changing_downloads(self):
        self.assertEqual(self.get('/api/admin/subtitles/settings').status_code,401);self.login()
        data=self.get('/api/admin/subtitles/settings');self.assertEqual(data.status_code,200);self.assertGreaterEqual(len(data.json['languagesAvailable']),105)
        self.assertEqual(self.post('/api/admin/subtitles/settings',{'enabled':False,'languages':['af','pt-br','zh-tw'],'hearing':'any','forced':False}).status_code,200)
        self.assertEqual(self.get('/api/admin/subtitles/settings').json['languages'],['af','pt-br','zh-tw'])
        self.assertEqual(self.post('/api/admin/subtitles/settings',{'enabled':False,'languages':['../../x'],'hearing':'any','forced':False}).status_code,400)
        for route in ('/settings/account','/settings/lists','/settings/backups'):
            with self.get(route) as response:self.assertEqual(response.status_code,200)

    def test_refresh_does_not_return_admin_settings_after_revocation(self):
        self.login();catalog=self.app.extensions['subtitles'].providers.language_catalog
        def demote():
            with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
            return {'data':[{'language_code':'en','language_name':'English'}]}
        catalog.fetch=demote
        self.assertEqual(self.get('/api/admin/subtitles/settings?refreshLanguages=1').status_code,403)
