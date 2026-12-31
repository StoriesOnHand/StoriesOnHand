import json
from contextlib import closing
from pathlib import Path
import secrets
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

from storiesonhand_core.accounts import Accounts
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.content_policy import ContentPolicies,KINDS
from storiesonhand_core.library import Library,Principal
from storiesonhand_web.app import create_app
from storiesonhand_web.engine import Engine
from owner_fixture import owner_proof


def movie(rating='PG',kind='movie',identity='1'):
    return {'title':'Test title','kind':kind,'provider':'tmdb','providerId':identity,'ref':f'tmdb:{kind}:{identity}',
            'destination':'Movies' if kind=='movie' else 'TV Shows','usRatings':[rating] if rating else [],'usRatingChecked':True}


class PolicyTests(unittest.TestCase):
    def setUp(self):
        self.db=sqlite3.connect(':memory:');self.db.row_factory=sqlite3.Row
        self.policies=ContentPolicies(self.db)

    def tearDown(self):self.db.close()

    def test_no_assumed_age_preserves_current_access(self):
        p=self.policies.get(1);self.assertIsNone(p['age']);self.assertEqual(set(p['allowedKinds']),set(KINDS))
        self.assertTrue(self.policies.permits(p,movie(None)))

    def test_minor_caps_use_separate_us_movie_and_tv_scales(self):
        p=self.policies.save(2,{'age':12})
        for rating in ('G','PG'):self.assertTrue(self.policies.permits(p,movie(rating)))
        for rating in ('PG-13','R','NC-17',None):self.assertFalse(self.policies.permits(p,movie(rating)))
        for rating in ('TV-Y','TV-G','TV-Y7','TV-Y7-FV','TV-PG'):self.assertTrue(self.policies.permits(p,movie(rating,'tv')))
        for rating in ('TV-14','TV-MA',None):self.assertFalse(self.policies.permits(p,movie(rating,'anime')))

    def test_highest_known_rating_is_used(self):
        p=self.policies.save(2,{'age':12})
        self.assertFalse(self.policies.permits(p,dict(movie('PG'),usRatings=['PG','R'])))

    def test_local_video_review_only_tightens_official_caps(self):
        p=self.policies.save(2,{'age':12})
        item=movie('PG')
        self.policies.audience(item['ref'],13)
        self.assertFalse(self.policies.permits(p,item))
        self.policies.audience(item['ref'],0)
        self.assertFalse(self.policies.permits(p,movie('R')))
        self.assertFalse(self.policies.permits(p,movie(None)))
        self.policies.audience(item['ref'],None)
        self.assertTrue(self.policies.permits(p,item))

    def test_manga_provider_label_does_not_imply_reviewed_age(self):
        p=self.policies.save(2,{'age':12})
        item={'kind':'manga','ref':'manga:source:fixture','sourceMaturity':'safe','sourceMaturityProvider':'MangaDex'}
        self.assertFalse(self.policies.permits(p,item))
        self.policies.audience(item['ref'],10)
        self.assertTrue(self.policies.permits(p,item))
        self.assertFalse(self.policies.permits(p,dict(item,sourceMaturity='adult')))

    def test_comicinfo_only_retains_recognized_labels_as_evidence(self):
        from zipfile import ZipFile
        from storiesonhand_web.inventory import bibliographic
        with tempfile.TemporaryDirectory() as directory:
            path=Path(directory)/'fictional.cbz'
            for label in ('Mature 17+','Unknown','G (probably)'):
                with ZipFile(path,'w') as archive:
                    archive.writestr('ComicInfo.xml',f'<ComicInfo><Title>Test</Title><AgeRating>{label}</AgeRating></ComicInfo>')
                record=bibliographic(path,'comic')
                self.assertEqual(record.get('comicAgeRating'),'Mature 17+' if label=='Mature 17+' else None)

    def test_reading_requires_explicit_audience_review_for_age_limited_user(self):
        p=self.policies.save(2,{'age':12});book=dict(movie(),kind='book',ref='openlibrary:book:OL1W')
        self.assertFalse(self.policies.permits(p,book))
        self.policies.audience(book['ref'],10);self.assertTrue(self.policies.permits(p,book))
        self.policies.audience(book['ref'],15);self.assertFalse(self.policies.permits(p,book))

    def test_category_toggle_is_independent_of_age(self):
        p=self.policies.save(2,{'age':None,'allowedKinds':['movie','book']})
        self.assertFalse(self.policies.permits(p,dict(movie(),kind='manhwa')))
        self.assertTrue(self.policies.permits(p,movie('R')))

    def test_invalid_ratings_or_categories_are_not_accepted(self):
        for p in ({'age':-1},{'age':True},{'movieRating':'TV-14'},{'tvRating':'PG-13'},{'allowedKinds':['music']},{'allowedKinds':'movie'}):
            with self.assertRaises(ValueError):self.policies.save(2,p)

    def test_merge_keeps_the_stricter_policy(self):
        Library(self.db);accounts=Accounts(self.db,{'username':'owner'})
        source=accounts.external('plex','server','member','Member')['id']
        self.policies.save(source,{'age':12,'allowedKinds':['movie','book']})
        accounts.merge(Principal(1,is_admin=True),target_id=1,source_ids=[source])
        p=self.policies.get(1);self.assertEqual(p['age'],12);self.assertEqual(p['allowedKinds'],['movie','book'])

    def test_mature_reading_sources_default_off_and_round_trip(self):
        self.assertFalse(self.policies.get(1)['matureSources'])
        self.assertTrue(self.policies.save(2,{'age':None,'matureSources':True})['matureSources'])
        self.assertTrue(self.policies.get(2)['matureSources'])

    def test_age_limit_always_forces_family_safe_reading(self):
        p=self.policies.save(2,{'age':12,'matureSources':True})
        self.assertFalse(p['matureSources'])

    def test_merge_requires_every_member_to_allow_mature_sources(self):
        Library(self.db);accounts=Accounts(self.db,{'username':'owner'})
        source=accounts.external('plex','server','member','Member')['id']
        self.policies.save(1,{'matureSources':True});self.policies.save(source,{'matureSources':False})
        accounts.merge(Principal(1,is_admin=True),target_id=1,source_ids=[source])
        self.assertFalse(self.policies.get(1)['matureSources'])

    def test_mature_sources_must_be_a_boolean(self):
        for value in ('yes',1,'true'):
            with self.assertRaises(ValueError):self.policies.save(2,{'matureSources':value})


class PolicyCatalog:
    def __init__(self):self.items=[movie('PG',identity='1'),movie('R',identity='2'),movie(None,identity='3'),dict(movie(),kind='manhwa',provider='anilist',providerId='4',ref='anilist:manhwa:4',destination='Manhwa')]
    def cached(self,key,operation,**options):return operation()
    def search(self,q,kind,allow_mature=False):return {'items':self.items,'providers':[]}
    def discover(self,kind,allow_mature=False):return self.items
    def details(self,item):return item


class ContentEnforcementTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.catalog=PolicyCatalog()
        self.config={'data_dir':self.temp.name,'public_url':'https://storiesonhand.test','session_secret':secrets.token_urlsafe(40),'owner':{'username':'owner','password_hash':'unused'}}
        self.app=create_app(self.config,catalog=self.catalog);self.app.config['TESTING']=True
        self.admin=self.app.test_client();self.member=self.app.test_client()
        with self.admin.session_transaction(base_url='https://storiesonhand.test') as session:session.update(owner_session=owner_proof(self.config),user_id=1,csrf='admin-csrf')
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            db.row_factory=sqlite3.Row;accounts=Accounts(db,self.config['owner'])
            self.member_id=accounts.external('plex','server','member','Member')['id']
            ContentPolicies(db).save(self.member_id,{'age':12,'allowedKinds':['movie','book']})
            from storiesonhand_core.accounts import AuthSessions
            self.media_proof=AuthSessions(db,self.config['session_secret']).create(self.member_id,{'provider':'plex','server_id':'server','remote_id':'member','name':'Member','token':secrets.token_urlsafe(24),'device_id':'test'})
        with self.member.session_transaction(base_url='https://storiesonhand.test') as session:session.update(user_id=self.member_id,media_session=self.media_proof,csrf='member-csrf')

    def tearDown(self):self.temp.cleanup()

    def get(self,path,admin=False):return (self.admin if admin else self.member).get(path,base_url='https://storiesonhand.test')
    def post(self,path,body,admin=False):
        return (self.admin if admin else self.member).post(path,json=body,base_url='https://storiesonhand.test',headers={'X-CSRF-Token':'admin-csrf' if admin else 'member-csrf','Origin':'https://storiesonhand.test'})

    def test_only_stale_ratings_use_workers_and_unrated_titles_stay_hidden(self):
        import time
        for item in self.catalog.items:
            item['usRatingCheckedAt']=time.time()
        with patch('storiesonhand_web.app.ThreadPoolExecutor',side_effect=AssertionError('fresh ratings')):
            self.assertEqual([i['providerId'] for i in self.get('/api/search?q=title').json['items']],['1'])
        self.catalog.items[1]['usRatingCheckedAt']=0
        with patch.object(self.catalog,'details',wraps=self.catalog.details) as details:
            self.assertEqual([i['providerId'] for i in self.get('/api/search?q=title').json['items']],['1'])
            self.assertEqual([call.args[0]['providerId'] for call in details.call_args_list],['2'])

    def test_search_and_recommendations_filter_on_server(self):
        for path in ('/api/search?q=title','/api/discover?kind=movie'):
            self.assertEqual(len(self.get(path).json['items']),1)
            self.assertEqual(len(self.get(path,True).json['items']),4)

    def test_direct_details_request_feedback_and_files_do_not_bypass_policy(self):
        items=self.get('/api/search?q=title',True).json['items'];adult=next(i for i in items if i['providerId']=='2')
        identity=adult['catalogId']
        self.assertEqual(self.get('/api/catalog/'+str(identity)).status_code,403)
        self.assertEqual(self.post('/api/requests',{'catalogId':identity}).status_code,403)
        self.assertEqual(self.post('/api/feedback',{'catalogId':identity,'value':1}).status_code,403)
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            db.row_factory=sqlite3.Row;policies=ContentPolicies(db);restricted=policies.get(self.member_id)
            policies.save(self.member_id,{'age':None,'allowedKinds':['movie','book']})
            r=Library(db).request(Principal(self.member_id,True),identity)
            policies.save(self.member_id,{k:v for k,v in restricted.items() if k in ('age','allowedKinds','movieRating','tvRating','matureSources')})
        self.assertEqual(self.get('/api/requests').json['items'],[])
        self.assertEqual(self.get('/api/requests/'+str(r)+'/files').status_code,403)

    def test_library_does_not_expose_another_members_requests(self):
        items=self.get('/api/search?q=title',True).json['items'];allowed=next(i for i in items if i['providerId']=='1')
        self.post('/api/requests',{'catalogId':allowed['catalogId']},True)
        self.assertEqual(self.get('/api/library').json['items'],[])
        self.assertEqual(len(self.get('/api/library',True).json['items']),1)

    def test_user_cannot_change_own_policy_or_title_audience(self):
        self.assertEqual(self.post(f'/api/admin/users/{self.member_id}/content-policy',{'age':18}).status_code,403)
        self.assertEqual(self.post('/api/admin/catalog/1/audience',{'minimumAge':0}).status_code,403)

    def test_video_audience_review_and_verified_nfo_export(self):
        from xml.etree import ElementTree as ET
        allowed=next(i for i in self.get('/api/search?q=title',True).json['items'] if i['providerId']=='1')
        identity=allowed['catalogId']
        url=f'/api/admin/catalog/{identity}/audience'
        self.assertEqual(self.get(url).status_code,403)
        self.assertEqual(self.get(url,True).json['certification'],'PG')
        self.assertEqual(self.post(url,{'minimumAge':15},True).status_code,200)
        self.assertEqual(self.get(f'/api/catalog/{identity}').status_code,403)
        self.assertEqual(self.get(f'/api/catalog/{identity}',True).json['audience']['minimumAge'],15)
        self.assertEqual(self.get(url+'/nfo').status_code,403)
        with self.get(url+'/nfo',True) as export:
            self.assertEqual(export.status_code,200)
            doc=ET.fromstring(export.data)
            self.assertEqual((doc.tag,doc.findtext('tmdbid'),doc.findtext('mpaa')),('movie','1','PG'))
            self.assertIsNone(doc.find('customrating'))
        self.assertEqual(self.post(url,{'minimumAge':None},True).status_code,200)
        self.assertEqual(self.get(f'/api/catalog/{identity}').status_code,200)

    def test_confirmed_handoff_requires_admin_and_rechecks_preview(self):
        from test_audience_sync import Player
        from contextlib import nullcontext
        player=Player('jellyfin')
        player.verify=lambda:None
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:
            db.execute('INSERT INTO media_identity VALUES(?,?,?,?)',('jellyfin',player.identity,'member',self.member_id))
        url=f'/api/admin/users/{self.member_id}/audience/sync/jellyfin'
        with patch('storiesonhand_web.audience_sync.Server',side_effect=lambda *_:nullcontext(player)):
            self.assertEqual(self.get(url).status_code,403)
            self.assertEqual(self.post(url,{'preview':'not-a-preview'},True).status_code,400)
            review=f'/api/admin/users/{self.member_id}/jellyfin-access'
            self.assertEqual(self.get(review).status_code,403)
            self.assertEqual(self.get('/api/admin/users/1/jellyfin-access',True).status_code,400)
            for all_folders,folders,expected in ((None,[],'unknown'),(1,[],'unknown'),(True,[],'all'),
                    (False,['private-fixture'],'selected'),(False,[],'none'),(False,[None],'unknown')):
                player.policy.update(EnableAllFolders=all_folders,EnabledFolders=folders,
                    EnableMediaPlayback=True,EnableLiveTvAccess=False,EnableContentDownloading='false')
                report=self.get(review,True)
                self.assertEqual(report.status_code,200,report.text)
                self.assertEqual(report.json,dict(playbackVerified=False,libraryAccess=expected,
                    mediaPlayback=True,liveTV=False,downloads=None))
                self.assertTrue(report.cache_control.no_store)
            player.policy.update(EnableAllFolders=False,EnabledFolders=[])
            preview=self.get(url,True).json
            self.assertNotIn('member',preview)
            self.assertEqual(player.writes,[])
            player.policy['MaxParentalRating']=6
            self.assertEqual(self.post(url,{'preview':preview['preview']},True).status_code,409)
            self.assertEqual(player.writes,[])
            latest=self.get(url,True).json['preview']
            self.assertFalse(preview['changes']['playbackVerified'])
            self.assertIn('12.4.0',preview['changes']['playbackWarning'])
            for extra in ({},{'acknowledgeCatalogOnly':False},{'acknowledgeCatalogOnly':1}):
                self.assertEqual(self.post(url,{'preview':latest,**extra},True).status_code,400)
            self.assertEqual(player.writes,[])
            sent=self.post(url,{'preview':latest,'acknowledgeCatalogOnly':True},True)
            self.assertEqual(sent.status_code,200)
            self.assertFalse(sent.json['playbackVerified'])
            self.assertIn('catalog settings only',sent.json['message'])
            self.assertEqual(len(player.writes),1)
            self.assertEqual(player.policy['MaxParentalRating'],6)

    def test_admin_policy_changes_apply_immediately_and_session_lists_categories(self):
        self.assertEqual(self.get('/api/session').json['contentPolicy']['allowedKinds'],['movie','book'])
        result=self.post(f'/api/admin/users/{self.member_id}/content-policy',{'age':None,'allowedKinds':['manhwa']},True)
        self.assertEqual(result.status_code,200)
        self.assertEqual([i['kind'] for i in self.get('/api/search?q=title').json['items']],['manhwa'])

    def test_admin_grants_mature_reading_to_one_user_only(self):
        self.assertEqual(self.get('/api/session').json['contentPolicy']['matureSources'],False)
        result=self.post(f'/api/admin/users/{self.member_id}/content-policy',{'age':None,'allowedKinds':['movie','book','manhwa'],'matureSources':True},True)
        self.assertEqual(result.status_code,200);self.assertTrue(result.json['contentPolicy']['matureSources'])
        self.assertTrue(self.get('/api/session').json['contentPolicy']['matureSources'])
        other=self.post('/api/admin/users/1/content-policy',{'age':None,'matureSources':False},True)
        self.assertEqual(other.json['contentPolicy']['matureSources'],False)
        self.assertFalse(self.get('/api/session',True).json['contentPolicy']['matureSources'])

    def test_age_limited_user_cannot_be_granted_mature_reading(self):
        result=self.post(f'/api/admin/users/{self.member_id}/content-policy',{'age':12,'matureSources':True},True)
        self.assertEqual(result.status_code,200);self.assertFalse(result.json['contentPolicy']['matureSources'])

    def test_worker_will_not_start_a_restricted_title(self):
        items=self.get('/api/search?q=title',True).json['items'];adult=next(i for i in items if i['providerId']=='2')
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            db.row_factory=sqlite3.Row;policies=ContentPolicies(db);restricted=policies.get(self.member_id)
            policies.save(self.member_id,{'age':None,'allowedKinds':['movie','book']})
            r=Library(db).request(Principal(self.member_id,True),adult['catalogId']);jobs=Jobs(db);j=jobs.enqueue(r,adult['catalogId'])
            policies.save(self.member_id,{k:v for k,v in restricted.items() if k in ('age','allowedKinds','movieRating','tvRating','matureSources')})
            job=db.execute('SELECT * FROM acquisition_job WHERE id=?',(j,)).fetchone()
            engine=Engine(self.config,self.catalog)
            with patch.object(engine.services,'submit') as submit:engine.process(db,job);submit.assert_not_called()
            self.assertEqual(db.execute('SELECT state FROM acquisition_job WHERE id=?',(j,)).fetchone()[0],'blocked')
