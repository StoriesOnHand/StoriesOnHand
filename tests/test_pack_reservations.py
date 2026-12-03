from unittest.mock import patch
import json,unittest
import test_video_workflows as fixtures
from storiesonhand_web.engine import JobChanged
from storiesonhand_web.season_packs import SeasonPacks,covers_active_pack


class PackReservationTests(unittest.TestCase):
    setUp=fixtures.VideoWorkflowTests.setUp

    def fixture(self):
        item=dict(self.item,kind='tv',title='Fictional Show',ref='tmdb:tv:123',destination='TV')
        identity=self.lib.catalog(kind='tv',provider='tmdb',provider_id='123',title=item['title'],metadata=item)
        request=self.lib.request(self.admin,identity);folder=self.profiles.save_folder(self.admin,name='TV',path='/fixture-tv',kind='tv')
        target=self.library/'TV';target.mkdir()
        with self.db:self.db.execute('UPDATE library_folder SET path=? WHERE id=?',(str(target),folder))
        unit={'key':'season-pack:1','season':1,'_pack':[{'season':1,'episode':n} for n in (1,2)]}
        parent=self.jobs.enqueue(request,identity,unit);self.jobs.update(parent,state='importing')
        children=[self.jobs.enqueue(request,identity,dict(e,key=f's01e{e["episode"]:02}')) for e in unit['_pack']]
        source=self.downloads/'pack';source.mkdir()
        for n in (1,2):(source/f'Fictional.Show.S01E{n:02}.mkv').write_bytes(b'fictional media'*100)
        return item,parent,children,source

    def test_combined_file_imports_once_and_credits_both_episode_jobs(self):
        item,parent,children,source=self.fixture()
        # Make one combined file in the disposable client folder with a paired subtitle.
        for path in source.glob('*.mkv'):path.unlink()
        video=source/'Fictional.Show.S01E01-E02.720p.mkv'
        video.write_bytes(b'combined fictional content'*100)
        (source/(video.stem+'.en.srt')).write_text('1\n00:00:01,000 --> 00:00:02,000\nHello.\n')
        before={p.name:p.read_bytes() for p in source.iterdir()}
        release={'provider':'Fictional index','guid':'fictional-pack','title':'Fictional.Show.S01E01-E02.720p.WEB-DL','protocol':'usenet','size':1000}
        self.jobs.releases(parent,[release])
        selected=self.db.execute('SELECT id FROM acquisition_release WHERE job_id=?',(parent,)).fetchone()[0]
        self.jobs.update(parent,selected_release=selected)
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(parent,)).fetchone()
        with patch.object(self.engine,'validate_file',return_value=self.record),patch('storiesonhand_web.storage.shutil.disk_usage') as space:
            space.return_value.free=1024**4
            SeasonPacks(self.engine).import_pack(self.db,job,'/data/downloads/pack/'+video.name,item)
        videos=list(self.library.rglob('*.mkv'))
        self.assertEqual(len(videos),1)
        self.assertIn('S01E01-E02',videos[0].name)
        self.assertEqual(videos[0].read_bytes(),before[video.name])
        self.assertEqual(len(list(self.library.rglob('*.srt'))),1)
        self.assertEqual({p.name:p.read_bytes() for p in source.iterdir()},before)
        rows=self.db.execute('SELECT state,imported,selected_release FROM acquisition_job WHERE id IN (?,?)',children).fetchall()
        self.assertTrue(all(r['state']=='available' and r['selected_release'] for r in rows))
        self.assertEqual(rows[0]['imported'],rows[1]['imported'])
        from storiesonhand_web.video_library_actions import VideoLibraryActions
        actions=VideoLibraryActions(self.engine,self.db)
        self.assertTrue(actions._shared_baseline(children[0],json.loads(rows[0]['imported'])['files']))
        context=actions._contexts(job['catalog_id'],item)[str(videos[0].resolve())][1]
        self.assertEqual(json.loads(context['unit'])['episodeEnd'],2)

    def test_combined_second_child_reservation_change_leaves_both_jobs_uncredited(self):
        item,parent,children,source=self.fixture()
        for path in source.glob('*.mkv'):path.unlink()
        video=source/'Fictional.Show.S01E01E02.720p.mkv'
        video.write_bytes(b'combined fictional content'*100)
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(parent,)).fetchone()
        with patch.object(self.engine,'validate_file',side_effect=lambda *a: (self.jobs.update(children[1],state='manual'),self.record)[1]),patch('storiesonhand_web.storage.shutil.disk_usage') as space:
            space.return_value.free=1024**4
            with self.assertRaises(JobChanged):
                SeasonPacks(self.engine).import_pack(self.db,job,'/data/downloads/pack',item)
        self.assertFalse(list(self.library.rglob('*.mkv')))
        self.assertEqual([row[0] for row in self.db.execute('SELECT imported FROM acquisition_job WHERE id IN (?,?)',children)],[None,None])
        self.assertTrue(video.exists())

    def test_state_only_manual_reservation_during_validation_stops_publication(self):
        item,parent,children,source=self.fixture();count=0
        def validate(*args,**kwargs):
            nonlocal count
            count+=1
            if count==1:self.jobs.update(children[0],state='manual',message='Manual import in progress')
            return self.record
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(parent,)).fetchone()
        with patch.object(self.engine,'validate_file',side_effect=validate),patch('storiesonhand_web.storage.shutil.disk_usage') as space:
            space.return_value.free=1024**4
            with self.assertRaises(JobChanged):SeasonPacks(self.engine).import_pack(self.db,job,'/data/downloads/pack',item)
        self.assertFalse(list(self.library.rglob('*.mkv')))
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(children[0],)).fetchone()[0],'manual')
        self.assertEqual(len(list(source.glob('*.mkv'))),2)

    def test_partial_restart_with_hardlinks(self):
        self.test_partial_restart_reuses_only_the_same_pack_owned_copy(hardlinks=True)

    def test_partial_restart_reuses_only_the_same_pack_owned_copy(self,hardlinks=False):
        item,parent,children,source=self.fixture();original=self.engine.import_files;count=0
        if hardlinks:
            with self.db:self.db.execute("INSERT INTO engine_setting VALUES('video-hardlink-imports','true')")
        def interrupted(*args,**kwargs):
            nonlocal count
            count+=1
            if count==2:raise RuntimeError('Fictional interruption')
            return original(*args,**kwargs)
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(parent,)).fetchone()
        with patch.object(self.engine,'validate_file',return_value=self.record),patch('storiesonhand_web.storage.shutil.disk_usage') as space:
            space.return_value.free=1024**4
            with patch.object(self.engine,'import_files',side_effect=interrupted),self.assertRaises(RuntimeError):
                SeasonPacks(self.engine).import_pack(self.db,job,'/data/downloads/pack',item)
            first=json.loads(self.db.execute('SELECT imported FROM acquisition_job WHERE id=?',(children[0],)).fetchone()[0])
            self.assertEqual(first['packOwner']['parentJob'],parent)
            SeasonPacks(self.engine).import_pack(self.db,job,'/data/downloads/pack',item)
        self.assertEqual(len(list(self.library.rglob('*.mkv'))),2)
        self.assertEqual([r[0] for r in self.db.execute('SELECT state FROM acquisition_job WHERE id IN (?,?)',children)],['available','available'])
        self.assertEqual(len(list(source.glob('*.mkv'))),2)

    def test_manual_import_cannot_reserve_an_episode_covered_by_a_pack(self):
        item,parent,children,source=self.fixture()
        child=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(children[0],)).fetchone()
        self.assertTrue(covers_active_pack(self.db,child))
        self.jobs.update(parent,state='failed');self.assertFalse(covers_active_pack(self.db,child))

    def test_selected_alternate_combined_pack_delivers_one_canonical_video(self):
        self.test_selected_alternate_pack_keeps_source_evidence_and_canonical_delivery(_combined=True)

    def test_alternate_x_range_delivers_one_canonical_video(self):
        self.test_selected_alternate_pack_keeps_source_evidence_and_canonical_delivery(_combined=True,_x_style=True)

    def test_selected_alternate_pack_keeps_source_evidence_and_canonical_delivery(self,_combined=False,_x_style=False):
        item,parent,children,source=self.fixture()
        unit=json.loads(self.db.execute('SELECT unit FROM acquisition_job WHERE id=?',(parent,)).fetchone()[0])
        for episode in unit['_pack']:episode.update(_numberingScheme='alternate',scene={'season':2,'episode':episode['episode']})
        with self.db:
            self.db.execute('UPDATE acquisition_job SET unit=? WHERE id=?',(json.dumps(unit),parent))
            for identity,episode in zip(children,unit['_pack']):self.db.execute('UPDATE acquisition_job SET unit=? WHERE id=?',(json.dumps(dict(episode,key=f's01e{episode["episode"]:02}')),identity))
        spelling='2x01-2x02' if _x_style else 'S02E01-E02'
        release={'provider':'Fictional index','guid':'fictional-scene-pack','title':f'Fictional.Show.{spelling}.1080p.WEB-DL','protocol':'usenet','size':1000,'fetched':1}
        self.jobs.releases(parent,[release]);selected=self.db.execute('SELECT id FROM acquisition_release WHERE job_id=?',(parent,)).fetchone()[0]
        self.jobs.update(parent,selected_release=selected)
        for path in source.glob('*.mkv'):
            if _combined:path.unlink()
            else:path.rename(path.with_name(path.name.replace('S01','S02')))
        if _combined:(source/f'Fictional.Show.{spelling}.1080p.mkv').write_bytes(b'fictional combined video')
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(parent,)).fetchone()
        with patch.object(self.engine,'validate_file',return_value=self.record),patch('storiesonhand_web.storage.shutil.disk_usage') as space:
            space.return_value.free=1024**4;SeasonPacks(self.engine).import_pack(self.db,job,'/data/downloads/pack',item)
        paths=list(self.library.rglob('*.mkv'));self.assertEqual(len(paths),1 if _combined else 2)
        self.assertTrue(all('S01E' in path.name for path in paths))
        self.assertEqual(len(list(source.glob('*.mkv'))),1 if _combined else 2)
        if _combined:self.assertIn('S01E01-E02',paths[0].name)
        imports=[json.loads(row[0]) for row in self.db.execute('SELECT imported FROM acquisition_job WHERE id IN (?,?)',children)]
        self.assertEqual(len(imports),2)
        if _combined:self.assertEqual(imports[0]['files'],imports[1]['files'])

    def test_canonical_adoption_retains_global_alternate_scheme_for_unmapped_episode(self):
        from storiesonhand_core.episode_numbering import save
        from storiesonhand_core.episode_identity import matches
        from storiesonhand_web.video_library_actions import VideoLibraryActions
        item,parent,children,source=self.fixture();self.jobs.update(parent,state='failed')
        identity=self.db.execute('SELECT catalog_id FROM acquisition_job WHERE id=?',(parent,)).fetchone()[0]
        request=self.db.execute('SELECT request_id FROM job_subscription WHERE job_id=?',(parent,)).fetchone()[0]
        with self.db:save(self.db,identity,1,[{'episode':1,'sceneSeason':1,'sceneEpisode':2,'absolute':None}],{1:1001,2:1002},'default')
        path=self.library/'TV'/'Fictional.Show.S01E02.mkv';path.write_bytes(b'fictional existing video')
        self.inventory.entries.return_value=[{'paths':[str(path)],'refs':[item['ref']+':s1e2']}]
        actions=VideoLibraryActions(self.engine,self.db)
        with patch.object(self.engine,'validate_file',return_value=self.record):
            preview=actions.adoption_preview(self.admin,identity,item,request)
            self.assertEqual(len(preview['files']),1)
            actions.adopt(self.admin,identity,item,preview['planId'],item['title'],[{'fileId':0,'quality':'WEBDL-1080p'}])
        unit=json.loads(self.db.execute('SELECT unit FROM acquisition_job WHERE id=?',(children[1],)).fetchone()[0])
        self.assertEqual(unit['_numberingScheme'],'alternate');self.assertFalse(matches('Fictional.Show.S01E02',unit))
        self.assertEqual(path.read_bytes(),b'fictional existing video')
