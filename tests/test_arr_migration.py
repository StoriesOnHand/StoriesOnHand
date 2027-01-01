import json
import sqlite3
import unittest
from unittest.mock import patch
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread

from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.custom_formats import evaluate
from storiesonhand_core.profiles import Profiles
from storiesonhand_core.library import Principal
from storiesonhand_core.naming import DEFAULTS, Naming
from storiesonhand_core.schema import apply
from storiesonhand_web.arr_migration import ArrSource, history, preview, transition
from storiesonhand_web.services import ServiceError
import test_request_visibility as fixture


class ArrMigrationTests(unittest.TestCase):
    def setUp(self):
        self.db=sqlite3.connect(':memory:')
        self.addCleanup(self.db.close)
        self.db.row_factory=sqlite3.Row
        self.db.executescript("CREATE TABLE gather_user(id INTEGER PRIMARY KEY);INSERT INTO gather_user VALUES(1),(2);")
        apply(self.db)
        Jobs(self.db)
        self.payload={'source':'sonarr','url':'fixture-address','apiKey':'fictional-key'}

    def plan(self, source=None, body=None):
        class Fake:
            def __init__(self,url,key):pass
            def snapshot(self,kind):
                return source if source is not None else ({
                    'renameEpisodes':False,'seasonFolderFormat':'Series Season {season:00}',
                    'dailyEpisodeFormat':'{Series Title} - {Air-Date}', 'colonReplacementFormat':'delete',
                    'multiEpisodeStyle':4},[{},{}],[{}],None)
        return preview(self.db,1,body or self.payload,source_factory=Fake)

    def test_preview_apply_undo_only_reviewed_fields_and_preserve_later_edits(self):
        data=self.plan()
        self.assertEqual({row['id'] for row in data['changes']},{'renameEpisodes','seasonFolder','multiEpisodeStyle'})
        self.assertEqual((data['profileCount'], data['exclusionCount']),(2,1))
        self.assertEqual(Naming(self.db).get(),DEFAULTS)
        self.assertTrue(any('Daily episode' in note for note in data['skipped']))
        journal=self.db.execute('SELECT * FROM arr_naming_migration').fetchone()
        self.assertNotIn('fixture-address',str(dict(journal)))
        self.assertNotIn('fictional-key',str(dict(journal)))
        plan=data['planId']
        transition(self.db,1,plan,{'fields':['renameEpisodes','seasonFolder']},'apply')
        self.assertEqual(Naming(self.db).get()['multiEpisodeStyle'],DEFAULTS['multiEpisodeStyle'])
        self.assertFalse(Naming(self.db).get()['renameEpisodes'])
        settings=Naming(self.db).get();settings['seasonFolder']='Manually edited {season:0}'
        with self.db:self.db.execute('UPDATE media_naming SET settings=?',(json.dumps(settings),))
        result=transition(self.db,1,plan,{'confirmed':True},'undo')
        self.assertIn('Restored 1',result['message'])
        self.assertTrue(Naming(self.db).get()['renameEpisodes'])
        self.assertEqual(Naming(self.db).get()['seasonFolder'],'Manually edited {season:0}')
        self.assertEqual(history(self.db,1)[0]['status'],'undone')
        self.assertEqual(history(self.db,2),[])

    def test_stale_foreign_unselected_and_running_import_is_refused(self):
        plan=self.plan()['planId']
        for actor, fields in ((2,['seasonFolder']),(1,['renameMovies']),(1,['renameEpisodes','renameEpisodes'])):
            with self.subTest(actor=actor,fields=fields),self.assertRaises(ValueError):
                transition(self.db,actor,plan,{'fields':fields},'apply')
        Jobs(self.db).set_enabled(True)
        with self.assertRaisesRegex(ValueError,'Pause'):transition(self.db,1,plan,{'fields':['seasonFolder']},'apply')
        Jobs(self.db).set_enabled(False)
        settings=dict(DEFAULTS,seasonFolder='New {season:00}')
        Naming(self.db)
        with self.db:self.db.execute('INSERT INTO media_naming VALUES(1,?)',(json.dumps(settings),))
        with self.assertRaisesRegex(ValueError,'changed since'):transition(self.db,1,plan,{'fields':['seasonFolder']},'apply')
        transition(self.db,1,plan,{'fields':['renameEpisodes']},'apply')
        with self.assertRaises(ValueError):transition(self.db,1,plan,{'fields':['renameEpisodes']},'apply')

    def test_radarr_preview_and_unavailable_counts_are_distinct(self):
        data=self.plan(({'renameMovies':False,'movieFolderFormat':'{Movie Title} - {Release Year}'},None,[],None),
                       dict(self.payload,source='radarr'))
        self.assertIsNone(data['profileCount'])
        self.assertEqual(data['exclusionCount'],0)
        self.assertIn('Example Movie - 2010',data['examples']['after']['movie'])

    def test_verified_exclusions_are_opt_in_deduplicated_and_undo_is_scoped(self):
        body=dict(self.payload,source='radarr')
        with self.db:
            self.db.execute("INSERT INTO import_list_exclusion VALUES('tmdb-movie',1,'already-existed')")
            self.db.execute("INSERT INTO import_list_exclusion VALUES('tvdb-series',2,'other-source')")
        rows=[{'tmdbId':1},{'tmdbId':2},{'tmdbId':2},{'tmdbId':True},{'tmdbId':'3'},{'tvdbId':4}]
        data=self.plan(({},[],rows,None),body)
        self.assertEqual((data['exclusionCount'],data['newExclusions']),(6,1))
        self.assertEqual(self.db.execute('SELECT count(*) FROM import_list_exclusion').fetchone()[0],2)
        with self.assertRaises(ValueError):transition(self.db,1,data['planId'],{'fields':[]},'apply')
        Jobs(self.db).set_enabled(True)
        transition(self.db,1,data['planId'],{'fields':[],'exclusions':True},'apply')
        self.assertEqual(history(self.db,1)[0]['fields'],['1 list exclusions'])
        repeat=self.plan(({},[],rows,None),body)
        self.assertEqual(repeat['newExclusions'],0)
        transition(self.db,1,data['planId'],{'confirmed':True},'undo')
        self.assertEqual([(r[0],r[1]) for r in self.db.execute(
            'SELECT external_id,plan FROM import_list_exclusion ORDER BY plan')],[(1,'already-existed'),(2,'other-source')])

    def test_read_only_wire_protocol_and_redirect_refusal(self):
        seen=[]
        class Handler(BaseHTTPRequestHandler):
            def log_message(self,*args):pass
            def do_GET(self):
                self.server.seen.append((self.path,self.headers.get('X-Api-Key')==self.server.key))
                if self.server.redirect:
                    self.send_response(302);self.send_header('Location','/untrusted');self.end_headers();return
                value={'system/status':{'appName':'Radarr'},'config/naming':{'renameMovies':False},
                       'qualityprofile':[{'name':'Fiction HD','formatItems':[{'format':4,'score':9}]}],
                       'customformat':[{'name':'Example','id':4}],'exclusions':[]}[self.path.removeprefix('/api/v3/')]
                self.send_response(200);self.end_headers();self.wfile.write(json.dumps(value).encode())
        server=ThreadingHTTPServer(('127.0.0.1',0),Handler);server.seen=seen
        server.key='FictionalTokenForTestsOnly';server.redirect=False
        thread=Thread(target=server.serve_forever,daemon=True);thread.start()
        try:
            url='http://127.0.0.1:'+str(server.server_port)
            source=ArrSource(url,server.key)
            naming, profiles, exclusions, formats=source.snapshot('radarr')
            self.assertEqual((naming['renameMovies'],len(profiles),len(exclusions),len(formats)),(False,1,0,1))
            self.assertEqual(seen,[('/api/v3/'+suffix,True) for suffix in ('system/status','config/naming','qualityprofile','customformat','exclusions')])
            with self.assertRaisesRegex(ValueError,'selected app'):source.snapshot('sonarr')
            seen.clear();server.redirect=True
            with self.assertRaises(ServiceError):source.snapshot('radarr')
            self.assertEqual(seen,[('/api/v3/system/status',True)])
        finally:
            server.shutdown();server.server_close();thread.join(2)

    @staticmethod
    def profile_records():
        def tier(key,name,allowed=True):
            return {'quality':{'id':key,'name':name},'allowed':allowed,'items':[]}
        profile={'id':6,'name':'Fiction HQ','upgradeAllowed':True,'cutoff':10,'minFormatScore':-20,
                 'cutoffFormatScore':90,'minUpgradeFormatScore':8,
                 'items':[tier(0,'Unknown',False),tier(7,'Bluray-1080p'),
                          {'id':10,'name':'Preferred WEB','allowed':True,'items':[tier(4,'WEBRip-1080p'),tier(5,'WEBDL-1080p')]}],
                 'formatItems':[{'format':51,'name':'Preferred tag','score':35},{'format':52,'name':'Avoid tag','score':-13},
                                {'format':53,'name':'Shown but not scored','score':0}]}
        formats=[{'id':i,'name':'Fiction tag','specifications':[{'implementation':'ReleaseTitleSpecification','negate':False,
                     'required':True,'fields':[{'name':'value','value':pattern,'unusedUiProperty':'ignored'}]}]}
                 for i,pattern in [(51,'FAVOR'),(52,'AVOID')]]
        return profile,formats

    def test_indexer_flags_are_reviewed_for_the_source_application(self):
        from storiesonhand_web.arr_profiles import preview_rows
        for source,known,unknown in [('sonarr',8,32),('radarr',32,8)]:
            for flag in (known,unknown,3,True,1<<30):
                raw,formats=self.profile_records()
                spec=formats[0]['specifications'][0]
                spec.update(implementation='IndexerFlagSpecification',negate=True,
                            fields=[{'name':'value','value':flag}])
                incoming,view,warnings=preview_rows(self.db,source,[raw],formats)
                self.assertFalse(warnings)
                self.assertEqual(view[0]['ready'],flag==known)
                if flag==known:
                    definition=incoming[0]['definition']
                    sample=dict(title='Fiction.1080p.WEB-DL',indexerFlags=['internal'],size=1024**3)
                    result=evaluate(definition,sample,{},explain=True)
                    self.assertIn('IndexerFlag',[f['condition'] for row in result['formatReview'] for f in row['failures']])
                    sample['indexerFlags']=[]
                    clean=evaluate(definition,sample,{},explain=True)
                    self.assertNotIn('IndexerFlag',[f['condition'] for row in clean['formatReview'] for f in row['failures']])
                else:
                    self.assertEqual(incoming[0]['definition']['formats'],[])
                    self.assertIn('Condition 1',view[0]['issues'][0])
                    self.assertEqual([s['score'] for s in view[0]['scores']],[35,-13,0])

    def test_ambiguous_tiers_and_incomplete_groups_stay_under_review(self):
        from storiesonhand_web.arr_profiles import preview_rows
        for source in ('sonarr','radarr'):
            for problem in ('duplicate','boolean','fraction','nested','disabled','ambiguous member','unknown rule'):
                with self.subTest(source=source,problem=problem):
                    raw,formats=self.profile_records()
                    group=raw['items'][-1]
                    leaf=group['items'][0]
                    if problem=='duplicate':raw['items'][1]['quality']['id']=group['id']
                    if problem=='boolean':
                        group['id']=1
                        raw['cutoff']=True
                    if problem=='fraction':raw['cutoff']=10.0
                    if problem=='nested':leaf['items']=[group['items'][1]]
                    if problem=='disabled':leaf['allowed']=False
                    if problem=='ambiguous member':leaf['quality']['id']=7
                    if problem=='unknown rule':formats[0]['specifications'][0]['implementation']='UnsupportedFixture'
                    incoming,view,warnings=preview_rows(self.db,source,[raw],formats)
                    self.assertFalse(warnings)
                    self.assertFalse(view[0]['ready'])
                    self.assertTrue(view[0]['issues'])
                    self.assertEqual(incoming[0]['definition']['formats'],[])
                    self.assertEqual([s['score'] for s in view[0]['scores']],[35,-13,0])

    def test_real_shapes_preserve_groups_rank_signed_scores_and_all_defaults(self):
        baseline=Profiles(self.db).defaults()
        raw,formats=self.profile_records()
        for source in ('sonarr','radarr'):
            with self.subTest(source=source):
                data=self.plan(({},[raw],[],formats),dict(self.payload,source=source))
                profile=data['qualityProfiles'][0]
                self.assertTrue(profile['ready'],profile['issues'])
                self.assertEqual([t['name'] for t in profile['tiers']],['Preferred WEB','Bluray-1080p','Unknown'])
                self.assertEqual(profile['tiers'][0]['items'],['WEBDL-1080p','WEBRip-1080p'])
                self.assertEqual([f['score'] for f in profile['scores']],[35,-13,0])
                self.assertEqual(Profiles(self.db).defaults(),baseline)
                transition(self.db,1,data['planId'],{'fields':[],'profiles':[6]},'apply')
                stored=next(p for p in Profiles(self.db).all() if p['definition'].get('application')==source)
                definition=stored['definition']
                first=evaluate(definition,{'title':'Fiction.1080p.WEB-DL.FAVOR.AVOID'}, {})
                alt=evaluate(definition,{'title':'Fiction.1080p.BluRay.FAVOR'}, {})
                self.assertGreater(first['qualityRank'],alt['qualityRank'])
                self.assertEqual((first['customFormatScore'],alt['customFormatScore']),(22,35))
                self.assertEqual(definition['profile']['minUpgradeFormatScore'],8)
                jobs=Jobs(self.db)
                def add(details,protocol):
                    return jobs.record_release(66,{'title':'Fiction','protocol':protocol,'provider':'Fiction','guid':protocol,
                        'assessment':dict(details,eligible=True,identityMatches=True,selectable=True,score=0,arrOrder=True)})
                lesser=add(alt,'usenet')
                winner=add(first,'torrent')
                self.db.commit()
                self.assertEqual([r['id'] for r in jobs.choices(66)],[winner,lesser])
                self.assertEqual(jobs.choices(66)[0]['decision']['basis'],'quality')
                with self.db:self.db.execute('DELETE FROM acquisition_release WHERE job_id=66')
                self.assertEqual(Profiles(self.db).defaults(),baseline)
                self.assertTrue(self.plan(({},[raw],[],formats),dict(self.payload,source=source))['qualityProfiles'][0]['duplicate'])
                transition(self.db,1,data['planId'],{'confirmed':True},'undo')
                self.assertEqual(Profiles(self.db).defaults(),baseline)
                self.assertIsNone(self.db.execute('SELECT 1 FROM quality_profile WHERE id=?',(stored['id'],)).fetchone())

    def test_invalid_condition_reports_position_without_exposing_expression(self):
        profile,formats=self.profile_records()
        formats[0]['specifications'].append(dict(implementation='ReleaseTitleSpecification',negate=False,
            required=False,fields=[dict(name='value',value='(?fictional-private-pattern')]))
        result=self.plan(({},[profile],[],formats))['qualityProfiles'][0]
        self.assertFalse(result['ready'])
        self.assertIn('Condition 2',result['issues'][0])
        self.assertIn('pattern',result['issues'][0])
        self.assertNotIn('fictional-private-pattern',str(result))

    def test_missing_rule_imports_as_draft_and_undo_keeps_in_use_or_edited_profiles(self):
        raw,formats=self.profile_records()
        baseline=Profiles(self.db).defaults()
        draft=dict(raw,id=7,name='Incomplete',formatItems=[{'format':99,'name':'Missing rule','score':-45}])
        unused=dict(raw,id=8,name='Unused')
        edited=dict(raw,id=9,name='Edited')
        data=self.plan(({},[raw,draft,unused,edited],[],formats))
        self.assertFalse(data['qualityProfiles'][1]['ready'])
        self.assertEqual(data['qualityProfiles'][1]['scores'][0]['score'],-45)
        transition(self.db,1,data['planId'],{'fields':[],'profiles':[6,7,8,9]},'apply')
        stored={p['name']:p['id'] for p in Profiles(self.db).all()}
        with self.assertRaisesRegex(ValueError,'draft'):
            Profiles(self.db).validate('tv',stored['Incomplete'])
        actor=Principal(1,True,True)
        Profiles(self.db).set_default(actor,'tv',stored['Fiction HQ'])
        with self.db:self.db.execute('UPDATE quality_profile SET name=? WHERE id=?',('Renamed later',stored['Edited']))
        result=transition(self.db,1,data['planId'],{'confirmed':True},'undo')
        self.assertIn('Removed 2 quality profiles. Kept 2',result['message'])
        self.assertEqual(Profiles(self.db).defaults()['tv'],stored['Fiction HQ'])
        self.assertTrue(any(p['name']=='Renamed later' for p in Profiles(self.db).all()))
        Profiles(self.db).set_default(actor,'tv',baseline['tv'])
        result=transition(self.db,1,data['planId'],{'confirmed':True},'undo')
        self.assertIn('Removed 1 quality profiles. Kept 1',result['message'])


class ArrEndpointTests(unittest.TestCase):
    setUp=fixture.VisibilityTests.setUp
    tearDown=fixture.VisibilityTests.tearDown
    get=fixture.VisibilityTests.get

    def test_admin_access_and_csrf(self):
        path='/api/admin/migration/arr'
        self.assertEqual(self.get(path).status_code,403)
        self.assertEqual(self.get(path,True).json,{'items':[]})
        self.assertEqual(self.admin.post(path+'/preview',base_url=self.config['public_url'],json={}).status_code,403)

    def test_http_preview_apply_and_undo_changes_only_new_import_naming(self):
        path='/api/admin/migration/arr'
        def post(suffix, body):
            return self.admin.post(path+suffix,base_url=self.config['public_url'],
                                   headers={'X-CSRF-Token':'fixture'},json=body)
        with patch.object(ArrSource,'snapshot',return_value=({'renameMovies':False},[],[],None)):
            result=post('/preview',{'source':'radarr','url':'http://fixture.invalid','apiKey':'FictionalTokenForTestsOnly'})
        self.assertEqual(result.status_code,200)
        plan=result.json['planId']
        self.assertEqual(post('/'+plan+'/apply',{'fields':['renameMovies']}).status_code,200)
        self.assertFalse(self.get('/api/admin/naming',True).json['settings']['renameMovies'])
        self.assertEqual(post('/'+plan+'/undo',{'confirmed':True}).status_code,200)
        self.assertTrue(self.get('/api/admin/naming',True).json['settings']['renameMovies'])
