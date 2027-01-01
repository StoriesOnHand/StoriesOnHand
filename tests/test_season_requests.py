import json
from contextlib import closing
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.seasons import SeasonRequests,includes
from storiesonhand_web.engine import Engine
import test_web as web_fixture


def show():
    return {'title':'An Example Show','kind':'tv','provider':'tmdb','sourceKind':'tv','providerId':'12','ref':'tmdb:tv:12','destination':'TV Shows',
            'status':'Returning Series','seasonList':[{'number':n,'name':'Specials' if n==0 else 'Season '+str(n),'episodeCount':2,'airDate':'2024-01-01'} for n in range(4)]}


class SeasonScopeTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory();self.db=sqlite3.connect(Path(self.tmp.name)/'gather.sqlite3');self.db.row_factory=sqlite3.Row
        lib=Library(self.db);self.item=show();self.catalog=lib.catalog(kind='tv',provider='tmdb',provider_id='12',title=self.item['title'],metadata=self.item)
        self.a=lib.request(Principal(1,True),self.catalog);self.b=lib.request(Principal(2,True),self.catalog)
        self.jobs=Jobs(self.db);self.scope=SeasonRequests(self.db);self.engine=Engine({'data_dir':self.tmp.name},None)

    def tearDown(self):self.db.close();self.tmp.cleanup()
    def select(self,owner,seasons,future=False):
        policy=self.scope.validate({'seasons':seasons,'futureSeasons':future},self.item)
        with self.db:self.scope.merge(owner,policy)

    def job(self,identity):return self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone()

    def test_invalid_or_invented_seasons_cannot_create_scope(self):
        for selection in ({'seasons':[]},{'seasons':[True]},{'seasons':[-1]},{'seasons':[4]},{'seasons':[1],'futureSeasons':1},{'seasons':[1],'mode':'all'}):
            with self.assertRaises(ValueError):self.scope.validate(selection,self.item)
        with self.assertRaises(ValueError):self.scope.validate({'seasons':[1]},dict(self.item,kind='movie'))

    def test_specials_are_only_opted_in_explicitly(self):
        self.select(self.a,[1,2,3],True);policy=self.scope.get(self.a)
        self.assertTrue(includes(policy,4));self.assertFalse(includes(policy,0))
        self.select(self.a,[0]);self.assertTrue(includes(self.scope.get(self.a),0))

    def test_scope_survives_database_reopen_and_adds_without_dropping_previous_seasons(self):
        self.select(self.a,[2]);self.select(self.a,[3]);self.db.close()
        self.db=sqlite3.connect(Path(self.tmp.name)/'gather.sqlite3');self.db.row_factory=sqlite3.Row
        self.assertEqual(SeasonRequests(self.db).get(self.a)['seasons'],[2,3])

    def test_different_selections_have_distinct_title_jobs_but_share_same_episode(self):
        self.select(self.a,[1]);self.select(self.b,[1,2])
        a=self.jobs.enqueue(self.a,self.catalog);b=self.jobs.enqueue(self.b,self.catalog);self.assertNotEqual(a,b)
        x=self.jobs.enqueue(self.a,self.catalog,{'key':'s01e01','season':1,'episode':1})
        y=self.jobs.enqueue(self.b,self.catalog,{'key':'s01e01','season':1,'episode':1});self.assertEqual(x,y)

    def test_rerequest_recovers_only_matching_receipts_after_restart(self):
        self.select(self.a,[1,2]);self.select(self.b,[1])
        def episode(season,number):
            return dict(key=f's{season:02}e{number:02}',season=season,episode=number)
        first,second,excluded=[self.jobs.enqueue(self.a,self.catalog,episode(s,n)) for s,n in [(1,1),(1,2),(2,1)]]
        self.jobs.enqueue(self.b,self.catalog,episode(1,2))
        for job in (first,second,excluded):
            self.jobs.releases(job,[dict(provider='fixture',guid=str(job),title='Example',protocol='usenet')])
            release=self.db.execute('SELECT id FROM acquisition_release WHERE job_id=?',(job,)).fetchone()[0]
            self.jobs.update(job,state='downloading',client_id=f'sabnzbd:{job}',selected_release=release)
        self.jobs.update(second,state='available',imported=json.dumps({'files':['missing.mp4']}))
        self.jobs.detach(self.a)
        with self.db:self.db.execute('DELETE FROM request WHERE id=?',(self.a,))
        policy=self.scope.validate({'seasons':[1]},self.item)
        restored=Library(self.db).request(Principal(1,True),self.catalog,season_policy=policy)
        resumed=Engine({'data_dir':self.tmp.name},None)
        resumed.enqueue(restored,dict(self.item,catalogId=self.catalog))
        self.assertFalse(self.job(first)['detached'])
        self.assertTrue(self.job(excluded)['detached'])
        self.assertEqual(self.jobs.enqueue(restored,self.catalog,episode(1,1)),first)
        self.assertEqual(self.jobs.enqueue(restored,self.catalog,episode(1,2)),second)
        self.assertEqual(self.job(first)['state'],'downloading')
        self.assertEqual(self.db.execute('SELECT count(*) FROM job_subscription WHERE job_id=?',(second,)).fetchone()[0],2)

    def test_disjoint_episodes_share_only_the_overlap_and_never_a_full_pack(self):
        def choose(request_id,episodes):
            selection={'seasons':[],'episodeSelection':{'season':1,'page':1,'numbers':episodes}}
            policy=self.scope.validate(selection,self.item,episode_page=lambda season,page:{
                'season':season,'page':page,'items':[{'number':1},{'number':2}]})
            with self.db:self.scope.merge(request_id,policy)
        choose(self.a,[1]);choose(self.b,[2])
        first={'key':'s01e01','season':1,'episode':1};second=dict(first,key='s01e02',episode=2)
        a=self.jobs.enqueue(self.a,self.catalog,first)
        b=self.jobs.enqueue(self.b,self.catalog,second)
        self.engine.enqueue(self.a,dict(self.item,catalogId=self.catalog))
        with self.assertRaises(ValueError):self.jobs.enqueue(self.a,self.catalog,second)
        with self.assertRaises(ValueError):self.jobs.enqueue(self.a,self.catalog,{'key':'season-pack:1','season':1,'_pack':[first,second]})
        choose(self.b,[1]);self.assertEqual(self.jobs.enqueue(self.b,self.catalog,first),a)
        self.jobs.update(a,state='downloading',client_id='fixture')
        with self.assertRaisesRegex(ValueError,'active download'),self.db:self.scope.unmonitor(self.a,1,1)
        self.assertTrue(includes(self.scope.get(self.a),1,1))
        self.jobs.update(a,state='queued')
        with self.db:self.scope.unmonitor(self.a,1,1)
        self.assertFalse(includes(self.scope.get(self.a),1,1))
        self.assertEqual([r[0] for r in self.db.execute('SELECT request_id FROM job_subscription WHERE job_id=?',(a,))],[self.b])
        self.assertEqual(self.job(b)['detached'],0)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request_tv_refresh WHERE request_id=?',(self.a,)).fetchone()[0],1)
        self.engine.enqueue(self.a,dict(self.item,catalogId=self.catalog))
        self.assertEqual(self.db.execute('SELECT count(*) FROM request_tv_refresh WHERE request_id=?',(self.a,)).fetchone()[0],0)

    def test_partial_viewer_tracks_covered_episode_without_owning_shared_pack(self):
        from storiesonhand_web.season_packs import SeasonPacks
        episodes=[dict(key=f's01e{n:02}',season=1,episode=n) for n in (1,2)]
        for owner in (self.a,self.b):
            self.select(owner,[1])
            children=[self.jobs.enqueue(owner,self.catalog,row) for row in episodes]
            pack=self.jobs.enqueue(owner,self.catalog,dict(key='season-pack:1',season=1,_pack=episodes))
        with self.db:self.scope.unmonitor(self.a,1,1)
        self.engine.enqueue(self.a,dict(self.item,catalogId=self.catalog))
        with patch.object(self.engine,'with_profile',return_value={'_quality':{'videoPolicy':{'seasonPacks':True}}}):
            self.assertTrue(SeasonPacks(self.engine).ready(self.db,self.job(pack),self.item))
        self.jobs.update(pack,state='downloading',progress=37,client_id='fixture')
        def snapshot(owner):
            summary=self.jobs.summary(owner)
            return (summary['state'],summary['total'],summary['progress'],
                    [t['jobId'] for t in self.jobs.transfers(request_id=owner,include_job_id=True)])
        self.assertEqual(snapshot(self.b),('downloading',2,37,[pack]))
        self.assertEqual(snapshot(self.a),('downloading',1,37,[pack]))
        for column,wrong in [('language_key','other'),('scope_key','other'),('detached',1)]:
            original=self.job(pack)[column]
            with self.db:self.db.execute(f'UPDATE acquisition_job SET {column}=? WHERE id=?',(wrong,pack))
            self.assertEqual(snapshot(self.a),('queued',1,0,[]))
            with self.db:self.db.execute(f'UPDATE acquisition_job SET {column}=? WHERE id=?',(original,pack))
        self.assertFalse(self.db.execute('SELECT 1 FROM job_subscription WHERE job_id=? AND request_id=?',(pack,self.a)).fetchone())
        self.jobs.update(pack,state='expanded',progress=100)
        for n,child in enumerate(children,1):
            self.jobs.update(child,state='available',progress=100,imported=json.dumps({'files':[f'{n}.mp4']}))
        def counts(owner):
            summary=self.jobs.summary(owner,import_present=lambda data:json.loads(data)['files']==['2.mp4'])
            return summary['ready'],summary['total']
        self.assertEqual(counts(self.a),(1,1));self.assertEqual(counts(self.b),(1,2))
        self.assertEqual(snapshot(self.a)[3],[])
        self.select(self.a,[1]);self.engine.enqueue(self.a,dict(self.item,catalogId=self.catalog))
        self.assertEqual(counts(self.a),(1,2))

    def test_resumed_excluded_episode_does_not_expose_another_viewers_pack(self):
        self.select(self.a,[1,2]);self.select(self.b,[1])
        episodes=[dict(key=f's01e{n:02}',season=1,episode=n) for n in (1,2)]
        for row in episodes:self.jobs.enqueue(self.b,self.catalog,row)
        child=self.jobs.enqueue(self.a,self.catalog,episodes[0])
        self.jobs.enqueue(self.a,self.catalog,dict(key='s02e01',season=2,episode=1))
        self.jobs.update(child,state='removed')
        with self.db:self.scope.unmonitor(self.a,1,1)
        # An administrator resumes the retained job for the other viewer.
        self.jobs.update(child,state='queued')
        pack=self.jobs.enqueue(self.b,self.catalog,dict(key='season-pack:1',season=1,_pack=episodes))
        self.jobs.update(pack,state='downloading',progress=49)
        self.assertEqual(self.jobs.transfers(request_id=self.a),[])
        self.assertEqual(self.jobs.summary(self.a)['state'],'queued')
        self.jobs.update(pack,state='expanded')
        self.jobs.update(child,state='downloading',progress=51)
        self.assertEqual(self.jobs.transfers(request_id=self.a),[])
        self.assertEqual(len(self.jobs.transfers(request_id=self.b)),1)

    def test_excluded_episodes_stay_excluded_until_explicitly_readded(self):
        self.select(self.a,[1,2])
        ready=self.jobs.enqueue(self.a,self.catalog,{'key':'s01e01','season':1,'episode':1})
        self.jobs.update(ready,state='available')
        with self.db:self.scope.unmonitor(self.a,1,1)
        self.select(self.a,[3])
        self.assertFalse(includes(self.scope.get(self.a),1,1))
        self.assertTrue(includes(self.scope.get(self.a),1,2))
        self.assertEqual((self.job(ready)['state'],self.job(ready)['detached']),('available',0))
        self.select(self.a,[1])
        self.assertTrue(includes(self.scope.get(self.a),1,1))

    def test_retained_episode_is_not_a_missing_request_for_an_excluded_viewer(self):
        self.select(self.a,[1]);self.select(self.b,[1])
        for number in (1,2):
            unit=dict(key=f's01e{number:02}',season=1,episode=number)
            job=self.jobs.enqueue(self.a,self.catalog,unit)
            self.jobs.enqueue(self.b,self.catalog,unit)
            self.jobs.releases(job,[dict(provider='fixture',guid=str(number),title='Example',protocol='usenet')])
            release=self.db.execute('SELECT id FROM acquisition_release WHERE job_id=?',(job,)).fetchone()[0]
            self.jobs.update(job,state='available',selected_release=release,client_id=f'sabnzbd:{job}',
                             imported=json.dumps({'files':[f'{number}.mp4']}))
        with self.db:self.scope.unmonitor(self.a,1,1)
        def pending(owner):
            return [row['unit_key'] for row in self.engine.import_retry_jobs(self.db,owner)]
        def summary(owner):
            return self.jobs.summary(owner,import_present=lambda encoded:False)['total']
        self.assertEqual((pending(self.a),summary(self.a)),(['s01e02'],1))
        self.assertEqual((pending(self.b),summary(self.b)),(['s01e01','s01e02'],2))
        self.select(self.a,[1])
        self.assertEqual(pending(self.a),pending(self.b))

    def test_restart_resumes_scope_change_before_worker_checks_the_series(self):
        self.select(self.a,[1])
        first=self.jobs.enqueue(self.a,self.catalog)
        with self.db:self.scope.unmonitor(self.a,1,1)
        self.jobs.set_enabled(True)
        resumed=Engine({'data_dir':self.tmp.name},None)
        with patch.object(resumed,'process') as process:resumed.tick()
        self.assertEqual(self.db.execute('SELECT count(*) FROM request_tv_refresh').fetchone()[0],0)
        self.assertTrue(self.job(first)['detached'])
        checked=json.loads(process.call_args.args[1]['unit'])['_tvScope']
        self.assertFalse(includes(checked,1,1));self.assertTrue(includes(checked,1,2))

    def test_expansion_for_individual_episode_does_not_reserve_the_season(self):
        with self.db:self.scope.merge(self.a,{'mode':'selected','knownMax':3,'futureSeasons':False,'seasons':[],'episodes':{'1':[2]}})
        parent=self.jobs.enqueue(self.a,self.catalog)
        class Catalog:
            def tmdb(_,path):
                if path=='tv/12':return {'status':'Returning Series','seasons':[{'season_number':1,'episode_count':2,'air_date':'2024-01-01'}]}
                self.assertEqual(path,'tv/12/season/1')
                return {'episodes':[{'episode_number':i,'air_date':'2024-01-01'} for i in (1,2)]}
        self.engine.catalog=Catalog();self.engine.process(self.db,self.job(parent))
        self.assertEqual([r[0] for r in self.db.execute("SELECT unit_key FROM acquisition_job WHERE unit_key<>'title'")],['s01e02'])

    def test_same_selections_share_only_one_title_job(self):
        self.select(self.a,[2]);self.select(self.b,[2])
        self.assertEqual(self.jobs.enqueue(self.a,self.catalog),self.jobs.enqueue(self.b,self.catalog))

    def test_attach_does_not_subscribe_member_to_another_members_unselected_episode(self):
        self.select(self.a,[1]);self.select(self.b,[2])
        one=self.jobs.enqueue(self.a,self.catalog,{'key':'s01e01','season':1,'episode':1})
        two=self.jobs.enqueue(self.b,self.catalog,{'key':'s02e01','season':2,'episode':1})
        self.engine.enqueue(self.a,dict(self.item,catalogId=self.catalog))
        jobs={r[0] for r in self.db.execute('SELECT job_id FROM job_subscription WHERE request_id=?',(self.a,))}
        self.assertIn(one,jobs);self.assertNotIn(two,jobs)

    def test_add_season_detaches_only_old_expansion_and_keeps_shared_active_episode(self):
        self.select(self.a,[1]);self.select(self.b,[1]);old=self.jobs.enqueue(self.a,self.catalog);self.jobs.enqueue(self.b,self.catalog)
        episode=self.jobs.enqueue(self.a,self.catalog,{'key':'s01e01','season':1,'episode':1});self.jobs.enqueue(self.b,self.catalog,{'key':'s01e01','season':1,'episode':1})
        self.jobs.update(episode,state='downloading',client_id='fixture-client')
        self.select(self.a,[2]);new=self.engine.enqueue(self.a,dict(self.item,catalogId=self.catalog))
        self.assertNotEqual(old,new);self.assertEqual(self.job(old)['detached'],0)
        self.assertEqual(self.job(episode)['state'],'downloading');self.assertEqual(self.job(episode)['detached'],0)
        self.assertFalse(self.db.execute('SELECT 1 FROM job_subscription WHERE request_id=? AND job_id=?',(self.a,old)).fetchone())
        self.assertTrue(self.db.execute('SELECT 1 FROM job_subscription WHERE request_id=? AND job_id=?',(self.b,old)).fetchone())

    def test_keyless_tv_uses_only_dated_selected_episodes_without_tmdb(self):
        self.select(self.a,[2])
        parent=self.jobs.enqueue(self.a,self.catalog)
        self.item.update(provider='cinemeta',providerId='tt1234567',ref='cinemeta:tv:tt1234567')
        with self.db:
            self.db.execute("UPDATE catalog SET provider='cinemeta',provider_id='tt1234567',metadata=? WHERE id=?",
                            (json.dumps(self.item),self.catalog))
        class Catalog:
            def cached(_,key,operation,**kwargs):
                return operation()
        self.engine.catalog=Catalog()
        videos=[dict(season=s,episode=n,released=d) for s,n,d in [
            (1,1,'2020-01-01'),(2,1,'2020-01-01T00:00:00Z'),(2,2,'2099-01-01'),
            (2,3,None),(2,4,'bad'),(2,5,'2020-01-01'),(2,5,'2099-01-01')]]
        with patch('storiesonhand_web.keyless.fetch',return_value={'meta':{'id':'tt1234567','videos':videos}}) as fetch:
            self.engine.process(self.db,self.job(parent))
            fetch.assert_called_once_with('meta/series/tt1234567')
        self.assertEqual(self.job(parent)['state'],'monitoring',self.job(parent)['message'])
        keys={r[0] for r in self.db.execute("SELECT unit_key FROM acquisition_job WHERE unit_key<>'title'")}
        self.assertEqual(keys,{'s02e01'})

    def test_missing_scope_expands_gaps_only_on_ended_series(self):
        self.select(self.a,[2])
        scope=self.scope.get(self.a)
        scope['excludedEpisodes']={'2':[1,3]}
        with self.db:self.scope.store(self.a,scope)
        parent=self.jobs.enqueue(self.a,self.catalog)
        class Catalog:
            def tmdb(_,path):
                if path=='tv/12':return {'status':'Ended','seasons':[{'season_number':2,'episode_count':5,'air_date':'2024-01-01'}]}
                return {'episodes':[{'episode_number':n,'air_date':'2099-01-01' if n==5 else '2024-01-01'} for n in range(1,6)]}
        self.engine.catalog=Catalog();self.engine.process(self.db,self.job(parent))
        self.assertEqual({r[0] for r in self.db.execute("SELECT unit_key FROM acquisition_job WHERE unit_key<>'title'")},{'s02e02','s02e04'})

    def test_explicit_specials_keep_regular_pack_fallback(self):
        self.select(self.a,[0,1,2])
        parent=self.jobs.enqueue(self.a,self.catalog)
        class Catalog:
            def tmdb(_,path):
                if path=='tv/12':
                    return dict(status='Ended',seasons=[dict(season_number=s,episode_count=2,air_date='2024-01-01') for s in range(3)])
                return dict(episodes=[dict(episode_number=n,name='Fixture',air_date='2024-01-01') for n in (1,2)])
        self.engine.catalog=Catalog()
        with patch.object(self.engine,'with_profile',return_value=dict(self.item,catalogId=self.catalog,_quality={'videoPolicy':{'seasonPacks':True}})):
            for _ in range(3):
                self.engine.process(self.db,self.job(parent))
        keys={r[0] for r in self.db.execute("SELECT unit_key FROM acquisition_job WHERE unit_key LIKE 'season-pack:%'")}
        self.assertEqual(keys,{'season-pack:0','season-pack:1','season-pack:2','season-pack:0-1-2','season-pack:1-2'})

    def test_selected_season_expands_only_its_aired_episodes_and_keeps_specials_out(self):
        self.select(self.a,[2]);parent=self.jobs.enqueue(self.a,self.catalog)
        class Catalog:
            def tmdb(_,path):
                if path=='tv/12':return {'status':'Returning Series','seasons':[{'season_number':n,'episode_count':2,'air_date':'2024-01-01'} for n in range(4)]}
                self.assertEqual(path,'tv/12/season/2')
                return {'episodes':[{'episode_number':1,'name':'One','air_date':'2024-01-01'},{'episode_number':2,'name':'Future','air_date':'2099-01-01'}]}
        self.engine.catalog=Catalog();self.engine.process(self.db,self.job(parent))
        keys={r[0] for r in self.db.execute("SELECT unit_key FROM acquisition_job WHERE unit_key<>'title'")}
        self.assertEqual(keys,{'s02e01'});self.assertEqual(self.job(parent)['state'],'monitoring')

    def test_anime_absolute_number_is_not_invented_from_season_lengths(self):
        self.select(self.a,[2]);parent=self.jobs.enqueue(self.a,self.catalog)
        self.item['kind']='anime'
        with self.db:self.db.execute('UPDATE catalog SET metadata=?',(json.dumps(self.item),))
        class Catalog:
            def tmdb(_,path):
                if path=='tv/12':return {'status':'Ended','seasons':[{'season_number':n,'episode_count':12,'air_date':'2024-01-01'} for n in (1,2,3)]}
                return {'episodes':[{'episode_number':1,'air_date':'2024-01-01'}]}
        self.engine.catalog=Catalog();self.engine.process(self.db,self.job(parent))
        unit=json.loads(self.db.execute("SELECT unit FROM acquisition_job WHERE unit_key='s02e01'").fetchone()[0]);self.assertNotIn('absolute',unit);self.assertFalse(unit['dateUnique'])

    def test_six_hour_monitor_retains_selected_scope(self):
        self.select(self.a,[2]);parent=self.jobs.enqueue(self.a,self.catalog);self.jobs.set_enabled(True)
        with self.db:self.db.execute("UPDATE acquisition_job SET state='monitoring',updated='2020-01-01' WHERE id=?",(parent,))
        with patch.object(self.engine,'process') as process:self.engine.tick()
        self.assertEqual(json.loads(process.call_args.args[1]['unit'])['_tvScope']['seasons'],[2])

    def test_imported_request_uses_its_original_seasons_without_starting_any_jobs(self):
        from storiesonhand_core.history import SCHEMA
        self.db.executescript(SCHEMA)
        with self.db:self.db.execute("INSERT INTO history_import VALUES('fixture','1',?,2,1,'2024','2024','[2]','{}',0)",(self.a,))
        self.assertEqual(self.scope.get(self.a)['seasons'],[2])
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)


class SeasonApiTests(unittest.TestCase):
    # Reuse the established authenticated, CSRF-protected web fixture.
    get=web_fixture.WebTests.get
    post=web_fixture.WebTests.post
    login=web_fixture.WebTests.login
    tearDown=web_fixture.WebTests.tearDown
    def setUp(self):
        web_fixture.WebTests.setUp(self);self.login()
        self.item=show()
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            self.identity=Library(db).catalog(kind='tv',provider='tmdb',provider_id='12',title=self.item['title'],metadata=self.item)

    def test_saved_whole_series_can_start_narrowly_once(self):
        path=f'/api/catalog/{self.identity}/seasons?inventory=1'
        with patch.object(web_fixture.FakeCatalog,'details',side_effect=lambda item:item):
            self.assertEqual(self.post('/api/requests',{'catalogId':self.identity}).status_code,201)
            preview=self.get(path).json
            self.assertTrue(preview['savedSeries'])
            self.assertFalse(any(s['coveredByYou'] for s in preview['items']))
            body={'catalogId':self.identity,'missingOnly':True,'savedSeries':preview['savedSeries'],'seasonSelection':{'seasons':[2]}}
            self.assertEqual(self.post('/api/requests',body).status_code,201)
            self.assertEqual(self.get(path).json['selection']['seasons'],[2])
            body['seasonSelection']['seasons']=[3]
            self.assertEqual(self.post('/api/requests',body).status_code,400)
            self.assertEqual(self.get(path).json['selection']['seasons'],[2])

    def test_missing_only_adds_to_my_scope_and_skips_existing_episodes(self):
        path=f'/api/catalog/{self.identity}/seasons?inventory=1'
        with patch.object(web_fixture.FakeCatalog,'details',side_effect=lambda item:dict(item,status='Ended')), patch(
                'storiesonhand_web.availability.Availability.video_units',return_value={'s01e01','s01e02','s02e02'}):
            def add(seasons):
                return self.post('/api/requests',{'catalogId':self.identity,'missingOnly':True,'seasonSelection':{'seasons':seasons}})
            self.assertTrue(self.get(path).json['canAddMissing'])
            self.assertEqual(add([0]).status_code,400)
            result=add([2])
            self.assertEqual(result.status_code,201)
            self.assertEqual(add([3]).json['id'],result.json['id'])
            view=self.get(path).json
            self.assertEqual([s['number'] for s in view['items'] if s['coveredByYou']],[2,3])
            self.assertFalse(includes(view['selection'],2,2))
            self.assertTrue(includes(view['selection'],2,1))
            self.assertFalse(includes(view['selection'],4,1))
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            self.assertEqual(db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)

    def test_selected_scope_saved_while_paused_with_no_jobs(self):
        with patch.object(web_fixture.FakeCatalog,'details',side_effect=lambda item:item):
            result=self.post('/api/requests',{'catalogId':self.identity,'seasonSelection':{'seasons':[2],'futureSeasons':False}})
        self.assertEqual(result.status_code,201)
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            self.assertEqual(SeasonRequests(db).get(result.json['id'])['seasons'],[2]);self.assertEqual(db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)

    def test_individual_request_uses_verified_page_and_survives_post_get_unmonitor(self):
        path='/api/catalog/'+str(self.identity)+'/episodes'
        selection={'seasons':[],'episodeSelection':{'season':1,'page':1,'numbers':[2]}}
        episodes={'season_number':1,'episodes':[{'season_number':1,'episode_number':n,'air_date':'2025-01-01'} for n in (1,2)]}
        with patch.object(web_fixture.FakeCatalog,'tmdb',create=True,return_value=episodes):
            selection['episodeSelection']['page']=2
            self.assertEqual(self.post('/api/requests',{'catalogId':self.identity,'seasonSelection':selection}).status_code,400)
            with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
                self.assertEqual(db.execute('SELECT count(*) FROM request').fetchone()[0],0)
            selection['episodeSelection']['page']=1
            result=self.post('/api/requests',{'catalogId':self.identity,'seasonSelection':selection})
            self.assertEqual(result.status_code,201,result.get_data(as_text=True))
            preview=self.get(path+'?season=1&page=1')
            self.assertTrue(preview.json['canMonitor'])
            self.assertEqual([row['requestedByYou'] for row in preview.json['items']],[False,True])
            self.assertEqual(self.post(path+'/unmonitor',{'season':1,'episode':99,'page':1}).status_code,400)
            response=self.post(path+'/unmonitor',{'season':1,'episode':2,'page':1})
            self.assertEqual(response.status_code,200,response.get_data(as_text=True))
            self.assertEqual([row['requestedByYou'] for row in self.get(path+'?season=1&page=1').json['items']],[False,False])

    def test_tampered_selection_creates_neither_request_nor_job(self):
        with patch.object(web_fixture.FakeCatalog,'details',side_effect=lambda item:item):
            response=self.post('/api/requests',{'catalogId':self.identity,'seasonSelection':{'seasons':[999]}})
        self.assertEqual(response.status_code,400)
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:self.assertEqual(db.execute('SELECT count(*) FROM request').fetchone()[0],0)

    def test_preview_has_own_selection_and_shared_status_without_other_requester_identity(self):
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            with db:db.execute("INSERT INTO gather_user(id,username,display_name,can_request) VALUES(22,'fictional-member','Fictional member',1)")
            identity=Library(db).request(Principal(22,True),self.identity)
            with db:SeasonRequests(db).merge(identity,{'mode':'selected','seasons':[2],'futureSeasons':False,'knownMax':3})
        with patch.object(web_fixture.FakeCatalog,'details',side_effect=lambda item:item):response=self.get('/api/catalog/'+str(self.identity)+'/seasons')
        self.assertEqual(response.status_code,200);self.assertTrue(response.json['items'][2]['requested'])
        self.assertFalse(response.json['items'][1]['requested']);self.assertNotIn('owner',response.get_data(as_text=True));self.assertIsNone(response.json['requestId'])
