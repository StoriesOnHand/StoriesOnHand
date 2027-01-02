from contextlib import closing
from pathlib import Path
from types import SimpleNamespace
import json
import os
import sqlite3
import tempfile
import time
import unittest
from unittest.mock import Mock

from storiesonhand_core.library import Library,Principal
from storiesonhand_core.acquisition import Jobs
from storiesonhand_web.engine import Engine
from storiesonhand_web.library_removal import LibraryRemoval,retired
from storiesonhand_web.services import ServiceError


class LibraryRemovalTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory();self.addCleanup(self.tmp.cleanup)
        self.base=Path(self.tmp.name);self.root=self.base/'library';self.category=self.root/'movies'
        self.folder=self.category/'Example (2020)';self.folder.mkdir(parents=True)
        self.source=self.base/'downloads';self.source.mkdir()
        self.video=self.folder/'Example (2020).mkv';self.video.write_bytes(b'fictional video'*100)
        self.sub=self.folder/'Example (2020).en.forced.srt';self.sub.write_text('1\n00:00:01,000 --> 00:00:02,000\nExample')
        self.seed=self.source/'seeding.mkv';self.seed.write_bytes(self.video.read_bytes())
        self.other=self.category/'Other.mkv';self.other.write_bytes(b'keep unrelated media')
        self.config={'data_dir':str(self.base),'engine':{'import_mode':'shared-library','library_root':str(self.root),'existing_root':str(self.base/'existing'),
            'library_write_roots':[str(self.category)],'downloads_root':str(self.source)}}
        self.db=sqlite3.connect(self.base/'gather.sqlite3');self.db.row_factory=sqlite3.Row;self.addCleanup(self.db.close)
        library=Library(self.db);self.item={'kind':'movie','provider':'tmdb','providerId':'10','ref':'tmdb:movie:10','title':'Example','year':2020}
        self.identity=library.catalog(kind='movie',provider='tmdb',provider_id='10',title='Example',metadata=self.item)
        self.owner=Principal(1,is_admin=True);self.request=library.request(self.owner,self.identity)
        jobs=Jobs(self.db);self.job=jobs.enqueue(self.request,self.identity);jobs.update(self.job,state='available',imported=json.dumps({'root':'library','files':['movies/Example (2020)/Example (2020).mkv']}))
        self.db.execute('CREATE TABLE taste_feedback(user_id INTEGER,catalog_id INTEGER,value INTEGER)')
        self.db.execute('INSERT INTO taste_feedback VALUES(1,?,1)',(self.identity,));self.db.commit()
        self.inventory=SimpleNamespace(matches=lambda item:[str(self.video)] if self.video.exists() else [])
        self.service=LibraryRemoval(self.config,self.db,self.inventory)

    def plan(self):return self.service.preview(self.owner,self.identity,self.item)
    def execute(self,plan):return self.service.execute(self.owner,self.identity,self.item,plan['planId'],'Example')

    def series_fixture(self):
        self.item.update(kind='tv',ref='tmdb:tv:10')
        self.db.execute("UPDATE catalog SET kind='tv',metadata=? WHERE id=?",(json.dumps(self.item),self.identity))
        self.db.execute("UPDATE acquisition_job SET imported=NULL WHERE id=?",(self.job,))
        self.db.commit()
        self.episodes=[]
        for number in range(1,4):
            video=self.folder/f'Example S{number:02}E01.mkv'
            video.write_bytes(b'episode')
            job=Jobs(self.db).enqueue(self.request,self.identity,{'key':f's{number:02}e01','season':number,'episode':1})
            Jobs(self.db).update(job,state='available',imported=json.dumps({'root':'library','files':[str(video.relative_to(self.root))]}))
            self.episodes.append(video)
        self.inventory.matches=lambda item:[str(p) for p in self.episodes+[self.video] if p.exists()]

    def test_remove_two_seasons_and_restore(self):
        from storiesonhand_core.seasons import SeasonRequests,includes
        from storiesonhand_web.recycle_bin import RecycleBin
        self.series_fixture()
        bin=RecycleBin(self.service)
        bin.set_policy(self.owner,{'retentionDays':7})
        subtitle=self.episodes[1].with_suffix('.en.srt')
        subtitle.write_text('paired')
        plan=self.plan()
        self.assertTrue(plan['series'])
        result=self.service.execute(self.owner,self.identity,self.item,plan['planId'],'Example',seasons=[1,2])
        self.assertEqual(result['removedFiles'],3)
        self.assertFalse(subtitle.exists())
        self.assertEqual([v.exists() for v in self.episodes],[False,False,True])
        self.assertTrue(self.video.exists() and self.sub.exists() and self.seed.exists())
        self.assertFalse(retired(self.db,self.item['ref']))
        policy=SeasonRequests(self.db).get(self.request)
        self.assertEqual([includes(policy,n,1) for n in (1,2,3,4)],[False,False,True,True])
        self.assertEqual([r[0] for r in self.db.execute("SELECT state FROM acquisition_job WHERE unit_key!='title' ORDER BY unit_key")],['removed','removed','available'])
        bin.restore(self.owner,result['recycleId'],'Example')
        self.assertTrue(all(p.exists() for p in self.episodes+[subtitle]))

    def test_season_removal_preserves_partial_request_and_blocks_reacquisition(self):
        from storiesonhand_core.seasons import SeasonRequests,includes
        self.series_fixture()
        scopes=SeasonRequests(self.db)
        with self.db:
            scopes.store(self.request,{'mode':'selected','knownMax':3,'seasons':[2],
                'futureSeasons':False,'episodes':{'1':[1],'3':[2]}})
        plan=self.plan()
        self.service.execute(self.owner,self.identity,self.item,plan['planId'],'Example',seasons=[1,2])
        policy=scopes.get(self.request)
        self.assertFalse(includes(policy,1,1))
        self.assertFalse(includes(policy,2,1))
        self.assertTrue(includes(policy,3,2))
        self.assertFalse(includes(policy,3,1))
        self.assertFalse(includes(policy,4,1))
        with self.assertRaises(ValueError):
            Jobs(self.db).enqueue(self.request,self.identity,{'key':'s02e01','season':2,'episode':1})

    def test_invalid_or_changed_season_keeps_files(self):
        self.series_fixture()
        plan=self.plan()
        for selection in ([],[True],[1,1],[1,9],'1'):
            with self.assertRaises(ValueError):
                self.service.execute(self.owner,self.identity,self.item,plan['planId'],'Example',seasons=selection)
        self.episodes[1].write_bytes(b'changed')
        with self.assertRaises(ServiceError):
            self.service.execute(self.owner,self.identity,self.item,plan['planId'],'Example',seasons=[1,2])
        self.assertTrue(all(p.exists() for p in self.episodes))
        self.assertFalse(retired(self.db,self.item['ref']))

    def test_season_evidence(self):
        from storiesonhand_web.library_removal import file_season
        for path in ('Season 2/Show S01E02.mkv','Show S01E03-S02E01.mkv','Show 2026.mkv'):
            self.assertIsNone(file_season(path))
        self.assertEqual(file_season('Show 2x03.mkv'),2)
        self.assertEqual(file_season('Show S00E01.en.srt'),0)

    def test_preview_changes_no_files_and_lists_only_matched_media_and_sidecars(self):
        plan=self.plan()
        self.assertEqual(plan['fileCount'],2);self.assertTrue(plan['canDelete'])
        self.assertTrue(self.video.exists());self.assertTrue(self.sub.exists());self.assertTrue(self.other.exists())
        self.assertFalse(retired(self.db,self.item['ref']))
        self.assertTrue(all(not Path(r['name']).is_absolute() for r in plan['files']))

    def test_delete_keeps_source_history_taste_and_category_but_stops_reacquisition(self):
        result=self.execute(self.plan())
        self.assertEqual(result['removedFiles'],2)
        self.assertFalse(self.video.exists());self.assertFalse(self.sub.exists());self.assertFalse(self.folder.exists())
        self.assertTrue(self.category.exists());self.assertTrue(self.seed.exists());self.assertTrue(self.other.exists())
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],1)
        self.assertEqual(self.db.execute('SELECT value FROM taste_feedback').fetchone()[0],1)
        self.assertTrue(retired(self.db,self.item['ref']))
        self.assertEqual(Jobs(self.db).summary(self.request)['state'],'removed')
        engine=Engine(self.config,None);engine.services=Mock()
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.job,)).fetchone()
        self.assertFalse(engine.permitted(self.db,job,self.item,allow_blocked=True))
        engine.process(self.db,job);engine.services.search.assert_not_called()

    def test_member_cannot_preview_or_delete_even_with_valid_plan(self):
        plan=self.plan()
        with self.assertRaises(PermissionError):self.service.preview(Principal(2),self.identity,self.item)
        with self.assertRaises(PermissionError):self.service.execute(Principal(2),self.identity,self.item,plan['planId'],'Example')
        self.assertTrue(self.video.exists())

    def test_confirmation_actor_and_expiration_are_enforced(self):
        plan=self.plan()
        with self.assertRaises(ValueError):self.service.execute(self.owner,self.identity,self.item,plan['planId'],'wrong')
        with self.assertRaises(ValueError):self.service.execute(Principal(2,is_admin=True),self.identity,self.item,plan['planId'],'Example')
        with self.db:self.db.execute('UPDATE media_removal_plan SET expires=0')
        with self.assertRaises(ValueError):self.execute(plan)
        self.assertTrue(self.video.exists())

    def test_changed_file_rejects_whole_plan_before_removing_anything(self):
        plan=self.plan();self.video.write_bytes(b'a different verified-sized file')
        with self.assertRaises(ServiceError):self.execute(plan)
        self.assertTrue(self.video.exists());self.assertTrue(self.sub.exists())
        self.assertFalse(retired(self.db,self.item['ref']))

    def test_active_download_and_worker_lease_prevent_deletion(self):
        Jobs(self.db).update(self.job,state='downloading')
        plan=self.plan();self.assertFalse(plan['canDelete'])
        with self.assertRaises(ServiceError):self.execute(plan)
        Jobs(self.db).update(self.job,state='available')
        with self.db:self.db.execute("INSERT INTO engine_setting VALUES('worker-lease',?)",(str(time.time()+300),))
        with self.assertRaises(ServiceError):self.execute(self.plan())
        self.assertTrue(self.video.exists())

    def test_repeat_confirmation_cannot_delete_newly_replaced_files(self):
        plan=self.plan();self.execute(plan)
        self.folder.mkdir();self.video.write_bytes(b'new copy')
        with self.assertRaises(ValueError):self.execute(plan)
        self.assertEqual(self.video.read_bytes(),b'new copy')

    def test_downloads_and_unapproved_files_are_never_candidates(self):
        for path in (self.seed,self.base/'outside.mkv'):
            path.write_bytes(b'protected')
            service=LibraryRemoval(self.config,self.db,SimpleNamespace(matches=lambda item:[str(path)]))
            with self.assertRaises(ServiceError):service.preview(self.owner,self.identity,self.item)
            self.assertTrue(path.exists())

    def test_symlink_cannot_redirect_deletion(self):
        self.video.unlink()
        try:self.video.symlink_to(self.seed)
        except OSError:self.skipTest('Creating symlinks is unavailable on this host')
        with self.assertRaises(ServiceError):self.plan()
        self.assertTrue(self.seed.exists())

    def test_hardlink_seeding_copy_is_preserved_and_space_estimate_is_conservative(self):
        self.video.unlink();os.link(self.seed,self.video)
        plan=self.plan();self.assertLess(plan['estimatedReclaimedBytes'],plan['bytes'])
        self.execute(plan);self.assertTrue(self.seed.exists())

    def test_same_inode_library_aliases_can_be_removed_in_one_plan(self):
        alias=self.folder/'Other library name.mkv';os.link(self.video,alias)
        self.inventory.matches=lambda item:[str(self.video),str(alias)]
        result=self.execute(self.plan());self.assertEqual(result['removedFiles'],3)
        self.assertTrue(self.seed.exists())


if __name__=='__main__':unittest.main()
