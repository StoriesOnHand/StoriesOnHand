import copy,json,secrets,tempfile,unittest
from unittest.mock import patch,Mock
from storiesonhand_web import subdl
from storiesonhand_web.connections import ConnectionSettings
from storiesonhand_web.subtitle_providers import SubtitleProviders,SubtitleProviderError

SRT=b'1\n00:00:01,000 --> 00:00:03,000\nA fictional caption.\n'


class SubdlTests(unittest.TestCase):
    def setUp(self):
        self.identity={'imdbId':'tt0000042','season':2,'episode':1,'release':'Fictional.S02E01.1080p'}
        self.document={'status':True,'results':[{'imdb_id':'tt0000042','type':'tv'}],
            'subtitles':[{'n_id':'fictional-parent','unpack_files':[{'file_n_id':'fictional-file','url':'/subtitle/fictional-parent/fictional-file','name':'Fictional.srt',
                'format':'srt','language':'EN','season':2,'episode':1,'size':len(SRT),'hi':False,'release_name':self.identity['release']}]}]}
        self.settings={'api_key':'fictional-key'}

    def search(self,data=None,**kwargs):
        with patch.object(subdl,'document',return_value=data or self.document) as api:
            result=subdl.search(self.identity,'en',self.settings,hearing='any',forced=False,**kwargs)
        return result,api

    def test_exact_identity_individual_files_header_auth_and_no_season_pack_guessing(self):
        result,api=self.search();self.assertEqual(len(result),1);self.assertTrue(result[0]['exact'])
        self.assertEqual(api.call_args.args,('GET','https://api.subdl.com/api/v2/subtitles/search'))
        self.assertEqual(api.call_args.kwargs['headers']['Authorization'],'Bearer fictional-key')
        self.assertNotIn('api_key',api.call_args.kwargs['params']);self.assertEqual(api.call_args.kwargs['params']['episode'],1)
        for field,value in [('episode',2),('season',1),('format','ass'),('language','FR'),('hi',None),('size',4_000_001),('url','/subtitle/unrelated/fictional-file'),('url','https://attacker.invalid/subtitle/fictional-parent/fictional-file')]:
            data=copy.deepcopy(self.document);data['subtitles'][0]['unpack_files'][0][field]=value
            with self.subTest(field=field,value=value):self.assertEqual(self.search(data)[0],[])
        data=copy.deepcopy(self.document);data['subtitles'][0].pop('unpack_files');self.assertEqual(self.search(data)[0],[])

    def test_first_title_identity_is_binding_not_any_result_in_response(self):
        for row in [{'imdb_id':'tt0000099','type':'tv'},{'imdb_id':'tt0000042','type':'movie'}]:
            data=dict(self.document,results=[row,self.document['results'][0]])
            self.assertEqual(self.search(data)[0],[])
        with patch.object(subdl,'document',return_value=dict(self.document,status=False)),self.assertRaises(SubtitleProviderError):
            subdl.search(self.identity,'en',self.settings,hearing='any',forced=False)

    def test_forced_and_hearing_filters_do_not_guess(self):
        with patch.object(subdl,'document') as api:
            self.assertEqual(subdl.search(self.identity,'en',self.settings,hearing='any',forced=True),[]);api.assert_not_called()
        data=copy.deepcopy(self.document);data['subtitles'][0]['unpack_files'][0]['hi']=True
        with patch.object(subdl,'document',return_value=data):
            self.assertEqual(subdl.search(self.identity,'en',self.settings,hearing='exclude',forced=False),[])

    def test_download_uses_only_validated_individual_public_file_without_credentials(self):
        candidate=self.search()[0][0]
        with patch.object(subdl,'remote',return_value=SRT) as api:
            self.assertEqual(subdl.download(candidate),SRT)
            self.assertEqual(api.call_args.args,('GET','https://dl.subdl.com/subtitle/fictional-parent/fictional-file'))
            self.assertNotIn('headers',api.call_args.kwargs)
        for uri in ('/subtitle/a/b?api_key=x','/subtitle/a/../b','//attacker.invalid/x','/subtitle/a/b.zip'):
            with patch.object(subdl,'remote') as api,self.assertRaises(ValueError):subdl.download(dict(candidate,uri=uri))
            api.assert_not_called()

    def test_encrypted_connection_restart_and_fixed_official_host(self):
        with tempfile.TemporaryDirectory() as folder:
            config={'session_secret':secrets.token_urlsafe(40),'services':{}}
            settings=ConnectionSettings(config,folder)
            with patch.object(settings,'probe',return_value={}):settings.save('subdl',{'credential':'fictional-key'})
            self.assertNotIn('fictional-key',json.dumps(settings.describe()))
            self.assertNotIn(b'fictional-key',settings.path.read_bytes())
            fresh={'session_secret':config['session_secret'],'services':{}};ConnectionSettings(fresh,folder)
            self.assertEqual(fresh['services']['subdl']['api_key'],'fictional-key')
            with self.assertRaises(ValueError):settings.candidate('subdl',{'url':'https://attacker.invalid','credential':'fictional-key'})

    def test_provider_aggregator_and_removed_connection(self):
        provider=SubtitleProviders({'services':{'subdl':self.settings}})
        with patch.object(subdl,'document',return_value=self.document):
            results,partial=provider.search(self.identity,'en');self.assertEqual(len(results),1);self.assertFalse(partial)
        with patch.object(subdl,'remote',return_value=SRT):self.assertEqual(provider.download(results[0]),SRT)
        with self.assertRaises(SubtitleProviderError):SubtitleProviders({}).download(results[0])
