from unittest.mock import patch
import copy,json,unittest
import test_worker_concurrency as fixtures
from storiesonhand_core.episode_numbering import apply,revision,save
from storiesonhand_web.episode_numbering import proposal
from storiesonhand_core.episode_identity import matches
from storiesonhand_core.library import Library,Principal


class GroupProposalTests(unittest.TestCase):
    def test_catalog_ids_control_mapping_even_when_group_episodes_are_out_of_order(self):
        group={'type':2,'groups':[{'order':0,'episodes':[{'id':102,'order':0},{'id':101,'order':1}]}]}
        result=proposal(group,{1:101,2:102});self.assertEqual(result[1]['absolute'],2);self.assertEqual(result[2]['absolute'],1)
        self.assertEqual(proposal(group,{1:999}),{})
        for bad in [dict(group,groups=group['groups']*2),{'type':2,'groups':[{'order':0,'episodes':[{'id':101,'order':0},{'id':101,'order':1}]}]},
                    {'type':2,'groups':[{'order':0,'episodes':[{'id':101,'order':2}]}]}]:
            with self.assertRaises(ValueError):proposal(bad,{1:101})

    def test_dvd_season_groups_preserve_canonical_identity(self):
        group={'type':3,'groups':[{'order':1,'episodes':[{'id':101,'order':0}]},{'order':0,'episodes':[{'id':102,'order':0}]}]}
        result=proposal(group,{1:101,2:102});self.assertEqual(result[1],{'sceneSeason':2,'sceneEpisode':1,'absolute':None})


class NumberingRouteTests(unittest.TestCase):
    setUp=fixtures.WorkerConcurrencyTests.setUp
    finish=fixtures.WorkerConcurrencyTests.finish
    post=fixtures.WorkerConcurrencyTests.post

    def setup_series(self,count=26):
        item={'kind':'anime','title':'Fictional Anime','provider':'tmdb','providerId':'900','ref':'tmdb:anime:900','seasonList':[{'number':2,'name':'Season 2'}]}
        identity=Library(self.db).catalog(kind='anime',provider='tmdb',provider_id='900',title=item['title'],metadata=item)
        rows=[{'id':1000+n,'episode_number':n,'season_number':2,'name':'Fictional '+str(n),'air_date':'2020-01-01'} for n in range(1,count+1)]
        def tmdb(path):
            if path=='tv/900/season/2':return {'season_number':2,'episodes':rows}
            if path=='tv/900/episode_groups':return {'results':[{'id':'fictional-group','name':'Absolute order','type':2}]}
            if path=='tv/episode_group/fictional-group':return {'id':'fictional-group','type':2,'groups':[{'order':0,'episodes':[{'id':row['id'],'order':n} for n,row in enumerate(rows)]}]}
            raise AssertionError('Unexpected fictional catalog path')
        return item,identity,tmdb

    def test_preview_is_read_only_and_saved_maps_apply_to_verified_episode_ids(self):
        item,identity,tmdb=self.setup_series()
        with patch.object(self.engine.catalog,'tmdb',side_effect=tmdb,create=True):
            first=self.client.get(f'/api/admin/catalog/{identity}/numbering',base_url=self.url)
            self.assertEqual(first.status_code,200);self.assertEqual(first.json['season'],2);self.assertEqual(len(first.json['items']),20);self.assertEqual(first.json['totalPages'],2)
            preview=self.post(f'/api/admin/catalog/{identity}/numbering/preview?season=2',{'groupId':'fictional-group'})
            self.assertEqual(preview.status_code,200);self.assertEqual(self.db.execute('SELECT count(*) FROM episode_numbering').fetchone()[0],0)
            result=self.post(f'/api/admin/catalog/{identity}/numbering?season=2',{'revision':first.json['revision'],'mappings':preview.json['items']})
            self.assertEqual(result.status_code,200)
            unit=apply(self.db,identity,{'season':2,'episode':1,'episodeId':1001});self.assertTrue(matches('Fictional Anime - 001',unit,anime=True))
            changed=apply(self.db,identity,{'season':2,'episode':1,'episodeId':9001});self.assertNotIn('absolute',changed)
            stale=self.post(f'/api/admin/catalog/{identity}/numbering?season=2',{'revision':'default','mappings':preview.json['items']})
            self.assertEqual(stale.status_code,400)

    def test_auth_csrf_duplicate_maps_and_active_download_guards(self):
        item,identity,tmdb=self.setup_series(2)
        with patch.object(self.engine.catalog,'tmdb',side_effect=tmdb,create=True):
            route=f'/api/admin/catalog/{identity}/numbering?season=2'
            body={'revision':'default','mappings':[{'episode':1,'sceneSeason':1,'sceneEpisode':1,'absolute':1},{'episode':2,'sceneSeason':1,'sceneEpisode':1,'absolute':2}]}
            self.assertEqual(self.client.post(route,json=body,base_url=self.url).status_code,403)
            self.assertEqual(self.post(route,body).status_code,400)
            body['mappings'][1]['sceneEpisode']=2
            request=Library(self.db).request(Principal(1,True,True),identity);job=self.jobs.enqueue(request,identity,{'key':'s02e01','season':2,'episode':1})
            self.jobs.update(job,state='downloading',client_id='fictional:active')
            self.assertEqual(self.post(route,body).status_code,400);self.assertEqual(revision(self.db,identity),'default')
            self.jobs.update(job,state='waiting',client_id=None)
            snapshot=dict(self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(job,)).fetchone())
            self.assertEqual(self.post(route,body).status_code,200)
            self.assertIsNone(self.engine.current_job(self.db,snapshot,item,require_enabled=False))
            with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
            self.assertEqual(self.client.get(route,base_url=self.url).status_code,403)

    def test_remote_metadata_cannot_borrow_a_group_from_another_series(self):
        item,identity,tmdb=self.setup_series(2)
        with patch.object(self.engine.catalog,'tmdb',side_effect=tmdb,create=True):
            response=self.post(f'/api/admin/catalog/{identity}/numbering/preview?season=2',{'groupId':'unrelated-group'})
            self.assertEqual(response.status_code,400)

    def test_alternate_numbering_never_accepts_one_label_for_two_canonical_episodes(self):
        item,identity,tmdb=self.setup_series(2)
        with self.db:
            save(self.db,identity,2,[{'episode':1,'sceneSeason':2,'sceneEpisode':2,'absolute':None}],{1:1001,2:1002},'default')
        units=[apply(self.db,identity,{'season':2,'episode':n,'episodeId':1000+n}) for n in (1,2)]
        self.assertEqual([matches('Fictional.S02E02',unit) for unit in units],[True,False])
        self.assertFalse(matches('Fictional.S02E01',units[0]))
        self.assertTrue(matches('Fictional.S02E01',units[0],canonical=True))
        with self.db:
            save(self.db,identity,2,[{'episode':2,'sceneSeason':2,'sceneEpisode':1,'absolute':None}],{1:1001,2:1002},revision(self.db,identity))
        units=[apply(self.db,identity,{'season':2,'episode':n,'episodeId':1000+n}) for n in (1,2)]
        self.assertEqual([matches('Fictional.S02E02',unit) for unit in units],[True,False])
        self.assertEqual([matches('Fictional.S02E01',unit) for unit in units],[False,True])

    def test_daily_dates_require_review_and_cannot_be_reused_across_seasons(self):
        item,identity,tmdb=self.setup_series(2)
        first={'episode':1,'sceneSeason':None,'sceneEpisode':None,'absolute':None,'date':True}
        unit=apply(self.db,identity,{'season':2,'episode':1,'episodeId':1001,'airDate':'2020-01-01','dateUnique':True})
        self.assertFalse(matches('Fictional.2020.01.01',unit))
        with self.db:save(self.db,identity,2,[first],{1:1001},'default',dates={1:'2020-01-01'})
        unit=apply(self.db,identity,unit);self.assertTrue(matches('Fictional.2020.01.01',unit))
        with self.db,self.assertRaises(ValueError):
            save(self.db,identity,3,[first],{1:2001},revision(self.db,identity),dates={1:'2020-01-01'})
        changed=apply(self.db,identity,dict(unit,airDate='2020-01-02'));self.assertFalse(changed['dateUnique'])
