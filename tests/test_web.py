import json
from contextlib import closing
from pathlib import Path
import secrets
import tempfile
import unittest
from unittest.mock import patch
import sqlite3
from storiesonhand_core.acquisition import Jobs

from werkzeug.security import generate_password_hash

from storiesonhand_web.app import create_app


class FakeCatalog:
    def __init__(self):
        self.item = {'kind':'book','provider':'openlibrary','providerId':'OL1W',
                     'title':'A test book','ref':'openlibrary:book:OL1W','destination':'Books','cover':None}

    def cached(self, key, operation, **options):
        return operation()

    def discover(self, kind, allow_mature=False):
        return [self.item]

    def search(self, query, kind, allow_mature=False):
        return {'items':[self.item],'providers':[{'name':'Books','available':True}]}

    def details(self, item):
        return dict(item, description='Verified catalog details')


class FakeMedia:
    def enabled(self):return ['emby','jellyfin']
    def authenticate(self,provider,username,password):
        return {'provider':provider,'server_id':'test-server','remote_id':username,
                'name':username,'token':secrets.token_urlsafe(24),'device_id':'test-device'}
    def validate(self,identity):return True


class PersonalCatalog(FakeCatalog):
    def __init__(self):super().__init__();self.seen={}
    def recommend(self,user_id,history,kind,**options):
        self.seen[user_id]=history
        return [self.item],True


class WebTests(unittest.TestCase):
    def test_admin_removal_api_deletes_only_temporary_library_and_keeps_request(self):
        root=Path(self.temp.name)/'library';category=root/'books';category.mkdir(parents=True)
        file=category/'fictional.epub';file.write_bytes(b'fictional test file')
        self.config['engine']={'import_mode':'shared-library','library_root':str(root),'library_write_roots':[str(category)],'downloads_root':str(Path(self.temp.name)/'downloads')}
        self.app=create_app(self.config,catalog=FakeCatalog());self.client=self.app.test_client();self.csrf=self.get('/api/session').json['csrf'];self.login()
        item=self.get('/api/search?q=test').json['items'][0];identity=item['catalogId']
        request_id=self.post('/api/requests',{'catalogId':identity}).json['id']
        with patch('storiesonhand_web.inventory.LibraryInventory.matches',return_value=[str(file)]):
            preview=self.post(f'/api/admin/catalog/{identity}/removal-preview',{})
            self.assertEqual(preview.status_code,200);self.assertTrue(file.exists())
            rejected=self.post(f'/api/admin/catalog/{identity}/remove-library',{'planId':preview.json['planId'],'confirmation':'incorrect'})
            self.assertEqual(rejected.status_code,400);self.assertTrue(file.exists())
            deleted=self.post(f'/api/admin/catalog/{identity}/remove-library',{'planId':preview.json['planId'],'confirmation':item['title']})
            self.assertEqual(deleted.status_code,200);self.assertFalse(file.exists())
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            self.assertIsNotNone(db.execute('SELECT id FROM request WHERE id=?',(request_id,)).fetchone())
        self.assertTrue(self.get(f'/api/catalog/{identity}').json['acquisitionPaused'])
        self.assertEqual(self.post(f'/api/admin/catalog/{identity}/resume-acquisition',{'confirmation':item['title']}).status_code,200)
        self.assertFalse(self.get(f'/api/catalog/{identity}').json['acquisitionPaused'])

    def test_naming_admin_save_preview_and_validation(self):
        self.assertEqual(self.get('/api/admin/naming').status_code,401)
        self.login()
        self.assertEqual(self.get('/api/admin/naming').status_code,200)
        before=list(Path(self.temp.name).iterdir())
        result=self.post('/api/admin/naming/preview',{'movieFile':'{Movie Title} {imdb-{ImdbId}}'})
        self.assertEqual(result.status_code,200)
        self.assertTrue(result.json['sampleOnly'])
        self.assertEqual(list(Path(self.temp.name).iterdir()),before)
        self.assertEqual(self.post('/api/admin/naming',{'movieFolder':'../../{Movie Title}'}).status_code,400)
        self.assertEqual(self.post('/api/admin/naming',{'renameMovies':False}).status_code,200)
        self.assertFalse(self.get('/api/admin/naming').json['settings']['renameMovies'])

    def test_free_sources_require_sign_in_and_support_filtered_official_links(self):
        self.assertEqual(self.get('/api/free-sources').status_code,401)
        self.login()
        result=self.get('/api/free-sources?q=austen&kind=book')
        self.assertEqual(result.status_code,200)
        self.assertEqual([r['title'] for r in result.json['items']],['Pride and Prejudice'])
        self.assertFalse(result.json['automaticImports'])
        with self.get('/free') as response:self.assertEqual(response.status_code,200)
        self.assertEqual(self.get('/api/free-sources?kind=private').status_code,400)

    def test_free_sources_do_not_bypass_age_or_rating_restrictions(self):
        self.login()
        result=self.post('/api/admin/users/1/content-policy',{'age':12,'movieRating':'PG','matureSources':False})
        self.assertEqual(result.status_code,200)
        # Neither a historic publication date nor a free license is an age review.
        self.assertEqual(self.get('/api/free-sources').json['items'],[])

    def test_previous_login_and_discover_bookmarks_open_application(self):
        for path in ('/login','/login/','/login/local?redirect=https://elsewhere.invalid','/discover','/discover/movies','/charts?kind=movie'):
            with self.client.get(path,base_url='https://gather.test',headers={'Accept':'text/html'}) as response:
                self.assertEqual(response.status_code,200,path)
                self.assertEqual(response.mimetype,'text/html')
                self.assertIn(b'<title>Stories on Hand</title>',response.data)
                self.assertNotIn('Location',response.headers)

    def test_unknown_browser_bookmark_goes_home_but_api_errors_stay_json(self):
        response=self.client.get('/movie/123?redirect=https://elsewhere.invalid',base_url='https://gather.test',headers={'Accept':'text/html'})
        self.assertEqual(response.status_code,302);self.assertEqual(response.headers['Location'],'/')
        for path in ('/api/v1/auth/me','/assets/missing.js'):
            response=self.client.get(path,base_url='https://gather.test',headers={'Accept':'text/html'})
            self.assertEqual(response.status_code,404);self.assertEqual(response.mimetype,'application/json')
        self.assertEqual(self.client.get('/api/requests',base_url='https://gather.test').status_code,401)

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.password = secrets.token_urlsafe(20)
        self.config = {'data_dir':self.temp.name,'public_url':'https://gather.test',
                       'session_secret':secrets.token_urlsafe(40),
                       'owner':{'username':'owner','password_hash':generate_password_hash(self.password, method='pbkdf2:sha256:1000')},
                       'tmdb_key':secrets.token_urlsafe(20),'indexers':[
                           {'id':1,'name':'Provider','url':'https://indexer.test','api_key':secrets.token_urlsafe(20),
                            'adapter':'Newznab','protocol':'usenet'}]}
        self.app = create_app(self.config, catalog=FakeCatalog())
        self.app.config['TESTING'] = True
        self.client = self.app.test_client()
        self.csrf = self.get('/api/session').json['csrf']

    def tearDown(self):
        self.temp.cleanup()

    def get(self, path):
        return self.client.get(path, base_url='https://gather.test')

    def post(self, path, data, **headers):
        return self.client.post(path, json=data, base_url='https://gather.test',
                                headers={'X-CSRF-Token':self.csrf,**headers})

    def login(self):
        result = self.post('/api/login', {'username':'owner','password':self.password})
        self.assertEqual(result.status_code,200)
        self.csrf = result.json['csrf']

    def test_catalog_requires_authentication(self):
        self.assertEqual(self.get('/api/search?q=test').status_code,401)

    def test_indexers_require_authentication(self):
        self.assertEqual(self.get('/api/admin/settings').status_code,401)

    def test_login_requires_csrf(self):
        response=self.client.post('/api/login', json={'username':'owner','password':self.password},base_url='https://gather.test')
        self.assertEqual(response.status_code,403)

    def test_foreign_origin_cannot_change_state(self):
        self.assertEqual(self.post('/api/login',{'username':'owner','password':self.password}, Origin='https://other.test').status_code,403)

    def test_previous_name_redirect_preserves_page_and_query(self):
        config = dict(self.config, public_url='https://storiesonhand.test', public_url_aliases=['https://gather.test'])
        client = create_app(config, catalog=FakeCatalog()).test_client()
        response = client.get('/settings/users?filter=active', base_url='https://gather.test')
        self.assertEqual(response.status_code, 308)
        self.assertEqual(response.headers['Location'], 'https://storiesonhand.test/settings/users?filter=active')
        with client.get('/', base_url='https://storiesonhand.test') as page:
            self.assertEqual(page.status_code, 200)
            self.assertIn(b'Stories on Hand', page.data)

    def test_previous_name_keeps_existing_session_and_rejects_foreign_origin(self):
        self.login()
        config = dict(self.config, public_url='https://storiesonhand.test', public_url_aliases=['https://gather.test'])
        client = create_app(config, catalog=FakeCatalog()).test_client()
        cookie = self.client.get_cookie('gather_session', domain='gather.test')
        client.set_cookie('gather_session', cookie.value, domain='gather.test')
        response = client.get('/api/session', base_url='https://gather.test')
        self.assertEqual(response.status_code, 200)
        self.assertNotIn('Location', response.headers)
        for origin, expected in [('https://gather.test', 200), ('https://untrusted.test', 403)]:
            result = client.post('/api/login', json={'username':'owner', 'password':self.password},
                                 base_url='https://gather.test',
                                 headers={'Origin':origin, 'X-CSRF-Token':response.json['csrf']})
            self.assertEqual(result.status_code, expected)
            response = client.get('/api/session', base_url='https://gather.test')
        self.assertEqual(client.get('/health', base_url='https://gather.test').status_code, 200)
        self.assertNotIn('Domain=', response.headers.get('Set-Cookie', ''))

    def test_login_rotates_csrf(self):
        previous=self.csrf
        self.login()
        self.assertTrue(previous != self.csrf)

    def test_cookie_is_secure_and_http_only(self):
        response=self.get('/api/session')
        cookie=response.headers.get('Set-Cookie','')
        # Force a fresh browser so a cookie is issued.
        response=self.app.test_client().get('/api/session',base_url='https://gather.test')
        cookie=response.headers.get('Set-Cookie','')
        self.assertIn('Secure',cookie)
        self.assertIn('HttpOnly',cookie)
        self.assertIn('SameSite=Lax',cookie)

    def test_login_does_not_echo_credentials(self):
        self.login()
        serialized=self.get('/api/session').data.decode()
        self.assertFalse(self.password in serialized)
        self.assertFalse(self.config['session_secret'] in serialized)

    def test_unauthenticated_failed_login_is_generic(self):
        response=self.post('/api/login',{'username':'unknown','password':secrets.token_urlsafe(20)})
        self.assertEqual(response.status_code,401)
        self.assertNotIn('unknown',response.json['message'])

    def test_owner_can_search_and_request_without_downloader(self):
        self.login()
        item=self.get('/api/search?q=test').json['items'][0]
        response=self.post('/api/requests',{'catalogId':item['catalogId']})
        self.assertEqual(response.status_code,201)
        self.assertFalse(response.json['downloadsEnabled'])
        self.assertEqual(response.json['status'],'saved')
        self.assertEqual(len(self.get('/api/requests?kind=book').json['items']),1)

    def test_repeated_request_does_not_duplicate(self):
        self.login()
        item=self.get('/api/search?q=test').json['items'][0]
        first=self.post('/api/requests',{'catalogId':item['catalogId']}).json['id']
        second=self.post('/api/requests',{'catalogId':item['catalogId']}).json['id']
        self.assertEqual(first,second)

    def test_client_cannot_invent_catalog_metadata(self):
        self.login()
        response=self.post('/api/requests',{'catalogId':999,'title':'untrusted title','url':'https://untrusted.test'})
        self.assertEqual(response.status_code,404)
        self.assertEqual(self.get('/api/requests').json['items'],[])

    def test_settings_do_not_expose_keys_or_password_hash(self):
        self.login()
        response=self.get('/api/admin/settings')
        self.assertEqual(response.status_code,200)
        body=response.data.decode()
        for value in [self.config['tmdb_key'],self.config['indexers'][0]['api_key'],self.config['owner']['password_hash']]:
            self.assertFalse(value in body)

    def test_logout_invalidates_authenticated_session(self):
        self.login()
        self.assertEqual(self.post('/api/logout',{}).status_code,200)
        self.assertEqual(self.get('/api/requests').status_code,401)

    def test_login_rate_limit(self):
        for _ in range(10):
            self.assertEqual(self.post('/api/login',{'username':'owner','password':'wrong'}).status_code,401)
        self.assertEqual(self.post('/api/login',{'username':'owner','password':'wrong'}).status_code,429)

    def test_pages_have_no_external_scripts(self):
        response=self.get('/')
        self.assertEqual(response.status_code,200)
        self.assertIn("script-src 'self'",response.headers['Content-Security-Policy'])
        self.assertNotIn('<script src="https:',response.data.decode())
        response.close()

    def test_media_user_cannot_access_administrator_routes(self):
        self.app=create_app(self.config,catalog=FakeCatalog(),media_auth=FakeMedia())
        self.client=self.app.test_client();self.csrf=self.get('/api/session').json['csrf']
        response=self.post('/api/auth/media/emby',{'username':'Sam','password':self.password})
        self.assertEqual(response.status_code,200);self.csrf=response.json['csrf']
        self.assertFalse(self.get('/api/session').json['user']['admin'])
        for path in ('/api/admin/settings','/api/admin/profiles','/api/admin/guides'):
            self.assertEqual(self.get(path).status_code,403)
        self.assertEqual(self.get('/api/preferences').status_code,200)

    def test_two_verified_media_users_cannot_see_each_others_requests(self):
        self.app=create_app(self.config,catalog=FakeCatalog(),media_auth=FakeMedia())
        self.client=self.app.test_client();self.csrf=self.get('/api/session').json['csrf']
        response=self.post('/api/auth/media/emby',{'username':'One','password':self.password});self.csrf=response.json['csrf']
        item=self.get('/api/search?q=test').json['items'][0]
        self.post('/api/requests',{'catalogId':item['catalogId']})
        self.assertEqual(len(self.get('/api/requests').json['items']),1)
        self.post('/api/logout',{});self.csrf=self.get('/api/session').json['csrf']
        response=self.post('/api/auth/media/emby',{'username':'Two','password':self.password});self.csrf=response.json['csrf']
        self.assertEqual(self.get('/api/requests').json['items'],[])

    def test_personal_preference_is_not_a_global_setting(self):
        self.login()
        response=self.post('/api/preferences',{'recommendationsEnabled':False,'hideRequested':True})
        self.assertEqual(response.status_code,200)
        self.assertFalse(self.get('/api/preferences').json['recommendationsEnabled'])

    def test_verified_identity_receives_only_its_legacy_history(self):
        catalog=PersonalCatalog()
        self.config['legacy_histories']=[
            {'provider':'emby','server_id':'test-server','remote_id':'One','items':[{'ref':'one-action','genreIds':[28]}]},
            {'provider':'emby','server_id':'test-server','remote_id':'Two','items':[{'ref':'two-romance','genreIds':[10749]}]}]
        self.app=create_app(self.config,catalog=catalog,media_auth=FakeMedia())
        self.client=self.app.test_client();self.csrf=self.get('/api/session').json['csrf']
        response=self.post('/api/auth/media/emby',{'username':'One','password':self.password});self.csrf=response.json['csrf']
        user_id=self.get('/api/session').json['user']['id']
        response=self.get('/api/discover?kind=movie')
        self.assertEqual(response.status_code,200)
        self.assertEqual([item['ref'] for item in catalog.seen[user_id]],['one-action'])

    def test_personal_discover_explains_matches_without_storing_them(self):
        catalog=PersonalCatalog();catalog.item=dict(catalog.item,kind='movie',provider='tmdb',providerId='9',ref='tmdb:movie:9',genreIds=[28])
        self.config['owner_bindings']=[{'provider':'emby','server_id':'test-server','remote_id':'owner'}]
        self.config['legacy_histories']=[{'provider':'emby','server_id':'test-server','remote_id':'owner','items':[{'ref':'seen-action','genreIds':[28]}]}]
        self.app=create_app(self.config,catalog=catalog);self.client=self.app.test_client();self.csrf=self.get('/api/session').json['csrf'];self.login()
        response=self.get('/api/discover?kind=movie')
        self.assertEqual(response.status_code,200);self.assertTrue(response.json['personalized'])
        identity=str(response.json['items'][0]['catalogId'])
        self.assertEqual(response.json['matches'][identity],{'score':100,'genres':['Action']})
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            stored=json.loads(db.execute('SELECT metadata FROM catalog WHERE id=?',(int(identity),)).fetchone()[0])
        self.assertNotIn('matches',stored);self.assertNotIn('score',stored)

    def test_profile_defaults_and_folder_inheritance_are_saved_without_media_access(self):
        self.login()
        response=self.get('/api/admin/profiles')
        self.assertEqual(response.status_code,200)
        self.assertTrue(all(item['description'] for item in response.json['profiles']))
        self.assertEqual(len(set(response.json['defaults'].values())),3)
        self.app.extensions['library_setup'].config.setdefault('engine',{})['library_root']='/test-only'
        created=self.post('/api/admin/folders',{'name':'Kids','kind':'movie','path':'/test-only/kids','profileId':None})
        self.assertEqual(created.status_code,201)
        self.assertEqual(self.get('/api/admin/profiles').json['folders'][0]['profileMode'],'default')

    def test_profile_page_has_a_direct_address(self):
        response=self.get('/settings/profiles')
        self.assertEqual(response.status_code,200);response.close()

    def test_request_delete_preserves_catalog_and_can_be_requested_again(self):
        self.login();item=self.get('/api/search?q=test').json['items'][0]
        identity=self.post('/api/requests',{'catalogId':item['catalogId']}).json['id']
        response=self.client.delete('/api/requests/'+str(identity),json={},base_url='https://gather.test',headers={'X-CSRF-Token':self.csrf})
        self.assertEqual(response.status_code,200);self.assertEqual(self.get('/api/requests').json['items'],[])
        self.assertEqual(self.get('/api/catalog/'+str(item['catalogId'])).status_code,200)
        self.assertEqual(self.post('/api/requests',{'catalogId':item['catalogId']}).status_code,201)

    def test_member_cannot_delete_others_requests_or_select_releases(self):
        self.app=create_app(self.config,catalog=FakeCatalog(),media_auth=FakeMedia());self.client=self.app.test_client();self.csrf=self.get('/api/session').json['csrf']
        response=self.post('/api/auth/media/emby',{'username':'One','password':self.password});self.csrf=response.json['csrf']
        item=self.get('/api/search?q=test').json['items'][0];identity=self.post('/api/requests',{'catalogId':item['catalogId']}).json['id']
        self.post('/api/logout',{});self.csrf=self.get('/api/session').json['csrf']
        response=self.post('/api/auth/media/emby',{'username':'Two','password':self.password});self.csrf=response.json['csrf']
        deleted=self.client.delete('/api/requests/'+str(identity),json={},base_url='https://gather.test',headers={'X-CSRF-Token':self.csrf})
        self.assertEqual(deleted.status_code,403)
        self.assertEqual(self.post('/api/admin/jobs/1/select',{'releaseId':1}).status_code,403)
        self.assertEqual(self.get('/api/admin/connections/configuration').status_code,403)
        self.assertEqual(self.get('/api/admin/naming').status_code,403)
        self.assertEqual(self.post('/api/admin/naming',{}).status_code,403)
        self.assertEqual(self.post('/api/admin/naming/preview',{}).status_code,403)
        self.assertEqual(self.post('/api/admin/catalog/1/removal-preview',{}).status_code,403)
        self.assertEqual(self.post('/api/admin/catalog/1/remove-library',{}).status_code,403)
        self.assertEqual(self.post('/api/admin/catalog/1/resume-acquisition',{}).status_code,403)
        self.assertEqual(self.post('/api/admin/connections/prowlarr/test',{}).status_code,403)
        self.assertEqual(self.post('/api/admin/connections/prowlarr',{}).status_code,403)
        self.assertEqual(self.post('/api/admin/download-preference',{'preference':'torrent-first'}).status_code,403)
        self.assertEqual(self.get('/api/requests/'+str(identity)+'/releases').status_code,403)
        self.assertEqual(self.get('/api/requests/'+str(identity)+'/files').status_code,403)
        self.assertEqual(self.get('/api/requests?scope=all').json['items'],[])
        self.assertEqual(self.post('/api/requests',{'catalogId':item['catalogId'],'manual':True}).status_code,403)
        self.assertEqual(self.post('/api/admin/engine',{'enabled':True}).status_code,403)
        self.assertEqual(self.get('/api/admin/connections').status_code,403)
        self.assertEqual(self.get('/api/admin/users').status_code,403)
        self.assertEqual(self.post('/api/admin/users/merge',{'targetId':1,'sourceIds':[2],'confirmed':True}).status_code,403)
        self.assertEqual(self.get('/api/account/sign-ins').status_code,200)

    def test_delete_requires_csrf(self):
        self.login()
        response=self.client.delete('/api/requests/1',json={},base_url='https://gather.test')
        self.assertEqual(response.status_code,403)

    def test_admin_can_request_a_manual_version_without_auto_downloading(self):
        self.config['engine']={'configured':True}
        with patch('storiesonhand_web.app.Engine.start'):
            self.app=create_app(self.config,catalog=FakeCatalog())
        self.client=self.app.test_client();self.csrf=self.get('/api/session').json['csrf'];self.login()
        with sqlite3.connect(Path(self.temp.name)/'gather.sqlite3') as db:Jobs(db).set_enabled(True)
        db.close()
        item=self.get('/api/search?q=test').json['items'][0]
        response=self.post('/api/requests',{'catalogId':item['catalogId'],'manual':True})
        self.assertEqual(response.status_code,201)
        self.assertEqual(self.get('/api/requests').json['items'][0]['state'],'manual')

    def test_user_directory_does_not_expose_its_server_credentials(self):
        credential=secrets.token_urlsafe(24)
        self.config['user_directory']={'emby':{'api_key':credential}}
        with patch('storiesonhand_web.app.UserDirectory.start'):
            self.app=create_app(self.config,catalog=FakeCatalog())
        self.client=self.app.test_client();self.csrf=self.get('/api/session').json['csrf'];self.login()
        response=self.get('/api/admin/users')
        self.assertEqual(response.status_code,200)
        self.assertTrue(credential not in response.data.decode())
        self.assertEqual(len(response.json['items']),1)

    def test_download_preference_requires_admin_and_persists(self):
        self.assertEqual(self.post('/api/admin/download-preference',{'preference':'torrent-first'}).status_code,401)
        self.login()
        result=self.post('/api/admin/download-preference',{'preference':'usenet-first'})
        self.assertEqual(result.status_code,200)
        self.assertEqual(self.get('/api/admin/settings').json['downloadPreference'],'usenet-first')

    def test_connection_credentials_are_not_returned_to_admin(self):
        self.login()
        response=self.get('/api/admin/connections/configuration')
        self.assertEqual(response.status_code,200)
        self.assertTrue(all('credential' not in row['fields'] and 'password' not in row['fields'] for row in response.json['items']))
        with patch('storiesonhand_web.connections.ConnectionSettings.probe',return_value={}):
            result=self.post('/api/admin/connections/prowlarr',{'url':'http://connector.test','credential':secrets.token_urlsafe(24)})
        self.assertEqual(result.status_code,200)
        self.assertEqual(self.get('/api/admin/connections/configuration').json['items'][0]['fields']['url'],'http://connector.test')

    def test_charts_require_login_and_return_at_most_fifty_ranked_titles(self):
        self.assertEqual(self.get('/api/charts?kind=movie').status_code,401)
        self.login()
        items=[{'provider':'tmdb','providerId':str(i),'ref':'tmdb:movie:'+str(i),'kind':'movie','title':'Movie '+str(i),'destination':'Movies'} for i in range(1,81)]
        with patch('storiesonhand_web.browse.Browse.chart',return_value={'items':items,'source':'TMDB','region':'world','period':'week','note':'Weekly trends'}):
            data=self.get('/api/charts?kind=movie').json
        self.assertEqual(len(data['items']),50);self.assertEqual([r['chartRank'] for r in data['items']],list(range(1,51)))
        connection=sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')
        try:self.assertTrue(all('chartRank' not in json.loads(row[0]) for row in connection.execute('SELECT metadata FROM catalog')))
        finally:connection.close()
        self.assertEqual(self.get('/api/charts?kind=unknown').status_code,400)

    def test_expanded_discover_pages_are_distinct_and_bounded(self):
        self.login()
        items=[{'provider':'tmdb','providerId':str(i),'ref':'tmdb:movie:'+str(i),'kind':'movie','title':'Movie '+str(i),'destination':'Movies'} for i in range(1,121)]
        with patch('storiesonhand_web.browse.Browse.expanded',return_value=items):
            first=self.get('/api/discover?kind=movie&page=1&per_page=48').json
            second=self.get('/api/discover?kind=movie&page=2&per_page=48').json
            last=self.get('/api/discover?kind=movie&page=3&per_page=48').json
        self.assertEqual(len(first['items']),48);self.assertTrue(first['hasMore'])
        self.assertFalse({r['catalogId'] for r in first['items']}&{r['catalogId'] for r in second['items']})
        self.assertEqual(len(last['items']),24);self.assertFalse(last['hasMore'])
        self.assertEqual(self.get('/api/discover?kind=movie&page=0').status_code,400)
