from contextlib import closing
from pathlib import Path
import json,secrets,sqlite3,tempfile,unittest
from unittest.mock import patch
from werkzeug.security import generate_password_hash

from storiesonhand_web.app import create_app
from storiesonhand_core.acquisition import Jobs
from test_web import FakeCatalog,FakeMedia


class GuideAPITests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.password=secrets.token_urlsafe(24)
        self.url='https://stories.example.invalid'
        self.config={'data_dir':self.temp.name,'public_url':self.url,'session_secret':secrets.token_urlsafe(40),'disable_background':True,
            'owner':{'username':'owner','password_hash':generate_password_hash(self.password,method='pbkdf2:sha256:1000')}}
        self.app=create_app(self.config,catalog=FakeCatalog(),media_auth=FakeMedia());self.client=self.app.test_client()
        self.csrf=self.get('/api/session').json['csrf']

    def tearDown(self):self.temp.cleanup()
    def get(self,path):return self.client.get(path,base_url=self.url)
    def post(self,path,body,csrf=True):return self.client.post(path,json=body,headers={'X-CSRF-Token':self.csrf} if csrf else {},base_url=self.url)
    def login(self):
        result=self.post('/api/login',{'username':'owner','password':self.password});self.assertEqual(result.status_code,200);self.csrf=result.json['csrf']
    def reviewed(self):
        listing=self.get('/api/admin/guides').json
        body={'path':'docs/json/radarr/quality-profiles/hd-bluray-web.json','revision':listing['revision']}
        first=self.post('/api/admin/guides/preview',body);self.assertEqual(first.status_code,200)
        body['scores']={row['id']:0 for row in first.json['customFormats'] if row['score'] is None}
        review=self.post('/api/admin/guides/preview',body);self.assertEqual(review.status_code,200);self.assertTrue(review.json['ready'])
        return dict(body,digest=review.json['digest'],maxSizeGB=review.json['maxSizeGB'])

    def test_sample_requires_current_review_and_admin(self):
        path = '/api/admin/guides/sample'
        self.assertIn(self.post(path, {}).status_code, (401, 403))
        self.login()
        body = dict(self.reviewed(), title='Fictional.Harbor.2024.1080p.WEB-DL', sizeGB=4,
                    audio='en', original='en')
        before = self.get('/api/admin/profiles').json
        response = self.post(path, body)
        self.assertEqual(response.status_code, 200, response.json)
        self.assertTrue(response.json['previewOnly'])
        self.assertIn('customFormatScore', response.json['result'])
        self.assertTrue(response.json['result']['formatReview'])
        for label in ('1080p','1920x1080'):
            sample=self.post(path,dict(body,title='Fictional Harbor 2024 '+label+' Blu-ray'))
            self.assertEqual(sample.status_code,200)
            self.assertEqual(sample.json['result']['quality'],'Bluray-1080p')
        self.assertEqual(self.post(path,dict(body,title='Fictional Harbor 4K 1080p WEB-DL')).status_code,400)
        self.assertEqual(self.post(path,dict(body,indexerFlags=['internal','scene'])).status_code,200)
        for bad in (1, None, ['unknown'], ['internal','internal'], [{}]):
            self.assertEqual(self.post(path,dict(body,indexerFlags=bad)).status_code,400)
        for change in [dict(digest='expired'), dict(sizeGB=-1), dict(title=''), dict(audio=5)]:
            self.assertEqual(self.post(path, dict(body, **change)).status_code, 400)
        self.assertEqual(self.get('/api/admin/profiles').json, before)

    def test_browse_and_preview_are_offline_and_do_not_change_profiles(self):
        self.login()
        before=self.get('/api/admin/profiles').json['profiles']
        with patch('requests.sessions.Session.request',side_effect=AssertionError('Guide browsing must be offline')):
            body=self.reviewed()
        self.assertEqual(len(before),len(self.get('/api/admin/profiles').json['profiles']))
        self.assertEqual(len(body['digest']),64)

    def test_only_admin_can_review_or_activate(self):
        self.assertEqual(self.get('/api/admin/guides').status_code,401)
        signed=self.post('/api/auth/media/emby',{'username':'Fictional Member','password':'fixture-only'})
        self.assertEqual(signed.status_code,200);self.csrf=signed.json['csrf']
        self.assertEqual(self.get('/api/admin/guides').status_code,403)
        self.assertEqual(self.post('/api/admin/guides/schedule',{'interval':1}).status_code,403)
        self.assertEqual(self.post('/api/admin/guides/preview',{}).status_code,403)
        self.assertEqual(self.post('/api/admin/profiles/import',{}).status_code,403)

    def test_scheduled_refresh(self):
        import sqlite3
        from pathlib import Path
        from contextlib import closing
        from storiesonhand_web import guide_updates as updates
        self.login()
        route='/api/admin/guides/schedule'
        old=self.reviewed()
        before=self.get('/api/admin/profiles').json['profiles']
        self.assertEqual(self.post(route,{'interval':7},csrf=False).status_code,403)
        self.assertEqual(self.post(route,{'interval':2}).status_code,400)
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            data=dict(updates.catalog(db),revision='a'*40)
            with patch.object(updates,'pull',return_value=data) as fetch:
                updates.tick(db)
                fetch.assert_not_called()
                self.assertEqual(self.post(route,{'interval':7}).status_code,200)
                updates.tick(db)
                updates.tick(db)
                fetch.assert_called_once()
            info=self.get('/api/admin/guides').json
            self.assertEqual(info['revision'],data['revision'])
            self.assertEqual(info['updates']['nextCheck']-info['updates']['checked'],604800)
            self.assertEqual(self.post('/api/admin/profiles/import',old).status_code,400)
            self.assertEqual(self.reviewed()['revision'],data['revision'])
            self.assertEqual(self.post(route,{'interval':1}).status_code,200)
            with patch.object(updates,'time') as clock, patch.object(updates,'pull',side_effect=OSError):
                clock.time.return_value=info['updates']['checked']+61
                updates.tick(db)
            self.assertTrue(updates.status(db)['failed'])
            self.assertEqual(updates.catalog(db),data)
            self.assertEqual(self.post(route,{'interval':0}).status_code,200)
            self.assertIsNone(updates.status(db)['nextCheck'])
        self.assertEqual(self.get('/api/admin/profiles').json['profiles'],before)

    def test_activation_requires_current_review_and_csrf(self):
        self.login();body=self.reviewed()
        self.assertEqual(self.post('/api/admin/profiles/import',body,csrf=False).status_code,403)
        self.assertEqual(self.post('/api/admin/profiles/import',dict(body,maxSizeGB=body['maxSizeGB']+1)).status_code,400)
        self.assertEqual(self.post('/api/admin/profiles/import',dict(body,digest='0'*64)).status_code,400)
        self.assertEqual(self.post('/api/admin/profiles/import',body).status_code,201)
        self.assertEqual(self.post('/api/admin/profiles/import',body).status_code,201)
        profiles=self.get('/api/admin/profiles').json['profiles'];active=[p for p in profiles if p['definition'].get('source')]
        self.assertEqual(len(active),1);self.assertTrue(active[0]['definition']['acquisitionReady'])
        self.assertTrue(all('specifications' not in row for row in active[0]['definition']['formats']))
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            self.assertFalse(Jobs(db).enabled());self.assertEqual(db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)

    def test_invalid_snapshot_paths_scores_and_oversized_limits_fail(self):
        self.login();body=self.reviewed()
        cases=[dict(body,path='https://outside.example.invalid/private'),dict(body,path='../private.json'),
               dict(body,revision='master'),dict(body,scores={'f'*32:0}),dict(body,maxSizeGB=True),dict(body,maxSizeGB=501)]
        for invalid in cases:
            invalid.pop('digest',None)
            with self.subTest(invalid=invalid):self.assertEqual(self.post('/api/admin/guides/preview',invalid).status_code,400)

    def test_update_preserves_local_edits_and_rejects_stale_review(self):
        self.login()
        path='/api/admin/guides/preview'
        save='/api/admin/profiles/import'
        body=self.reviewed()
        body.pop('digest')
        key=self.post(path,body).json['customFormats'][0]['id']
        body['scores'][key]=321
        body['maxSizeGB']=33
        identity=self.post(save,dict(body,digest=self.post(path,body).json['digest'])).json['id']
        base=dict(path=body['path'],revision=body['revision'])
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:
            db.execute("UPDATE quality_profile SET source_key=? WHERE id=?",('trash:'+base['path']+'@old',identity))
        review=self.post(path,base).json
        self.assertEqual(review['scores'][key],321)
        self.assertEqual(review['maxSizeGB'],33)
        self.assertEqual(review['sync']['profileId'],identity)
        self.assertFalse(review['sync']['changes'])
        body['scores'][key]=123
        changed=self.post(path,body).json
        self.assertEqual(changed['sync']['changes'][0]['previous'],321)
        self.assertEqual(changed['sync']['changes'][0]['current'],123)
        policy=dict(upgrades=False,seasonPacks=False,corrections='prefer',sizes=[])
        self.assertEqual(self.post(f'/api/admin/profiles/{identity}/video-policy',policy).status_code,200)
        self.assertEqual(self.post(save,dict(body,digest=changed['digest'])).status_code,400)
        fresh=self.post(path,body).json
        self.assertTrue(fresh['sync']['keepsPolicy'])
        self.assertEqual(self.post(save,dict(body,digest=fresh['digest'])).json['id'],identity)
        active=[p for p in self.get('/api/admin/profiles').json['profiles'] if p['definition'].get('source')]
        self.assertEqual(len(active),1)
        self.assertEqual(active[0]['definition']['videoPolicy'],policy)
