"""Global display controls use fictional accounts and offline provider fixtures."""
from contextlib import closing
from pathlib import Path
import json,sqlite3,time,unittest
from unittest.mock import patch
from storiesonhand_core.content_policy import KINDS,ContentPolicies
from storiesonhand_core.media_types import MediaTypes
from storiesonhand_core.acquisition import Jobs
from storiesonhand_web.catalog import Catalog
from storiesonhand_web.search import ProgressiveSearch
import test_web as fixtures


class MediaTypesTests(unittest.TestCase):
    setUp=fixtures.WebTests.setUp
    tearDown=fixtures.WebTests.tearDown
    get=fixtures.WebTests.get
    post=fixtures.WebTests.post
    login=fixtures.WebTests.login

    def save(self,kinds):
        return self.client.put('/api/admin/media-types',json={'visibleKinds':kinds},base_url='https://gather.test',headers={'X-CSRF-Token':self.csrf})

    def test_defaults_and_anonymous_member_and_csrf_boundaries(self):
        self.assertEqual(self.get('/api/media-types').status_code,401)
        self.login();self.assertEqual(self.get('/api/media-types').json['visibleKinds'],list(KINDS))
        self.assertEqual(self.client.put('/api/admin/media-types',json={'visibleKinds':['movie']},base_url='https://gather.test').status_code,403)
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
        self.assertEqual(self.save(['movie']).status_code,403)
        self.assertEqual(self.get('/api/media-types').json['visibleKinds'],list(KINDS))

    def test_global_choice_survives_reload_and_keeps_history_downloads_and_access(self):
        self.login();book=self.get('/api/search?q=fictional').json['items'][0]
        request=self.post('/api/requests',{'catalogId':book['catalogId']});self.assertEqual(request.status_code,201)
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            before=[tuple(row) for row in db.execute('SELECT * FROM request')]
            policies=[tuple(row) for row in db.execute('SELECT * FROM user_content_policy')]
            enabled=Jobs(db).enabled()
        self.assertEqual(self.save(['movie','tv','anime']).status_code,200)
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            self.assertEqual(MediaTypes(db).get(),['movie','tv','anime'])
            self.assertEqual(before,[tuple(row) for row in db.execute('SELECT * FROM request')])
            self.assertEqual(policies,[tuple(row) for row in db.execute('SELECT * FROM user_content_policy')])
            self.assertEqual(enabled,Jobs(db).enabled())
            self.assertEqual(db.execute('SELECT count(*) FROM user_preferences').fetchone()[0],0)
        self.assertEqual(self.get('/api/session').json['visibleMediaKinds'],['movie','tv','anime'])
        self.assertEqual(self.get('/api/catalog/'+str(book['catalogId'])).status_code,200)

    def test_invalid_choices_do_not_replace_the_saved_selection(self):
        self.login();self.save(['book'])
        for value in ([],None,'movie',[True],['unknown'],['movie','movie'],[['book']]):
            self.assertEqual(self.save(value).status_code,400)
        self.assertEqual(self.get('/api/media-types').json['visibleKinds'],['book'])

    def test_disabled_catalogs_do_not_call_remote_discovery_or_charts(self):
        self.login();self.save(['movie'])
        with patch.object(self.app.extensions['engine'].catalog,'discover',side_effect=AssertionError('Hidden catalog queried')):
            result=self.get('/api/discover?kind=book');self.assertEqual(result.status_code,200);self.assertTrue(result.json['hidden'])
        result=self.get('/api/charts?kind=manga');self.assertEqual(result.status_code,200);self.assertTrue(result.json['hidden'])

    def test_admin_visibility_never_expands_existing_content_permissions(self):
        self.login()
        policy=self.post('/api/admin/users/1/content-policy',{'allowedKinds':['movie'],'age':None}).json['contentPolicy']
        self.save(list(KINDS))
        self.assertEqual(self.get('/api/session').json['contentPolicy']['allowedKinds'],policy['allowedKinds'])
        self.assertEqual(self.get('/api/search?q=fictional').json['items'],[])

    def test_reading_only_setup_does_not_require_a_video_key(self):
        self.login();self.app.extensions['library_setup'].config.pop('tmdb_key',None);self.save(['book','manga'])
        self.assertEqual(self.post('/api/admin/setup/finish',{'confirm':True}).status_code,200)
        self.assertEqual(self.get('/api/admin/setup').json['visibleKinds'],['book','manga'])

    def test_role_revocation_during_validation_prevents_save(self):
        self.login();original=MediaTypes.normalize
        def revoke(value):
            result=original(value)
            with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
            return result
        with patch.object(MediaTypes,'normalize',side_effect=revoke):self.assertEqual(self.save(['movie']).status_code,403)
        self.assertEqual(self.get('/api/media-types').json['visibleKinds'],list(KINDS))

    def test_visibility_changed_during_provider_work_is_rechecked(self):
        self.login();movie={'kind':'movie','provider':'tmdb','providerId':'17','ref':'tmdb:movie:17','title':'Fictional movie'}
        def change():
            with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:
                db.execute("INSERT INTO engine_setting VALUES('visible-media-types',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",(json.dumps(['book']),))
        def search(*args,**kwargs):change();return {'items':[movie],'providers':[]}
        catalog=self.app.extensions['engine'].catalog
        with patch.object(catalog,'search',side_effect=search):self.assertEqual(self.get('/api/search?q=fictional&progressive=1').json['items'],[])
        self.save(list(KINDS))
        def discover(*args,**kwargs):change();return [movie]
        with patch.object(catalog,'discover',side_effect=discover):self.assertTrue(self.get('/api/discover?kind=movie').json['hidden'])
        self.save(list(KINDS))
        def chart(*args,**kwargs):change();return {'items':[movie]}
        with patch('storiesonhand_web.browse.Browse.chart',side_effect=chart):self.assertTrue(self.get('/api/charts?kind=movie').json['hidden'])

    def test_webtoon_search_keeps_cross_category_identity(self):
        self.login();self.save(['webtoon']);item={'kind':'manhwa','categories':['manhwa','webtoon'],'provider':'native','providerId':'fictional','ref':'native:manhwa:fictional','title':'Fictional webtoon'}
        with patch.object(self.app.extensions['engine'].catalog,'search',return_value={'items':[item],'providers':[]}):
            self.assertEqual(len(self.get('/api/search?q=fictional&kind=webtoon').json['items']),1)


class MediaSearchTests(unittest.TestCase):
    def test_webtoon_only_catalog_and_progressive_search_keep_overlapping_types(self):
        catalog=Catalog({});search=ProgressiveSearch(catalog);self.addCleanup(search.close)
        item={'kind':'manhwa','categories':['manhwa','webtoon'],'provider':'native','providerId':'fictional','ref':'native:manhwa:fictional','title':'Fictional webtoon'}
        with patch.object(catalog,'illustrated_catalog',return_value=[item]),patch.object(catalog,'illustrated_search',return_value=[item]):
            self.assertEqual(catalog.search('fictional',enabled_kinds=['webtoon'])['items'],[item])
            for attempt in range(100):
                result=search.snapshot(1,'fictional',enabled_kinds=['webtoon'])
                if not result.get('pending'):break
                time.sleep(.002)
            self.assertEqual(result['items'],[item])

    def test_unused_provider_families_are_not_queried_in_either_search_path(self):
        for progressive in (False,True):
            with self.subTest(progressive=progressive):
                catalog=Catalog({});search=ProgressiveSearch(catalog)
                self.addCleanup(search.close)
                movie={'kind':'movie','provider':'tmdb','providerId':'1','title':'Fictional movie','ref':'tmdb:movie:1'}
                with patch.object(catalog,'video_search',return_value=[movie]) as video,patch.object(catalog,'book_search',side_effect=AssertionError('Books queried')) as books,patch.object(catalog,'illustrated_search',side_effect=AssertionError('Illustrated queried')) as illustrated:
                    for attempt in range(100):
                        result=search.snapshot(1,'fictional',enabled_kinds=['movie','tv']) if progressive else catalog.search('fictional',enabled_kinds=['movie','tv'])
                        if not result.get('pending'):break
                        time.sleep(.002)
                    self.assertEqual(result['items'],[movie]);video.assert_called_once();books.assert_not_called();illustrated.assert_not_called()

    def test_audiobook_only_search_uses_audio_metadata_and_never_tmdb(self):
        catalog=Catalog({});item={'kind':'audiobook','title':'Fictional audio'}
        with patch.object(catalog,'video_search',side_effect=AssertionError('TMDB queried')),patch.object(catalog,'book_search',return_value=[item]) as books:
            self.assertEqual(catalog.search('fictional',enabled_kinds=['audiobook'])['items'],[item])
            self.assertEqual(books.call_args.args[1],'audiobook')
