import copy,json,sqlite3,tempfile,time,unittest
from pathlib import Path
from unittest.mock import patch
from storiesonhand_core.acquisition import Jobs,assess
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.season_packs import pack_identity,reconcile
from storiesonhand_web.engine import Engine
from storiesonhand_web.season_packs import SeasonPacks
from storiesonhand_web.services import InvalidDownload


class SeasonPackTests(unittest.TestCase):
    def setUp(self):
        self.unit={'key':'season-pack:1','season':1,'_pack':[{'season':1,'episode':1,'runtime':24},{'season':1,'episode':2,'runtime':24}],'runtime':48}
    def test_requested_specials_require_exact_episode_scope(self):
        from storiesonhand_core.seasons import includes_unit
        from storiesonhand_core.season_packs import search_range
        unit=dict(self.unit, season=0, _pack=[dict(season=0,episode=1)]+self.unit['_pack'])
        self.assertFalse(includes_unit(None,unit))
        self.assertTrue(includes_unit(dict(mode='all',includeSpecials=True),unit))
        self.assertFalse(includes_unit(dict(mode='all',includeSpecials=True,excludedEpisodes={'0':[1]}),unit))
        query=search_range(unit)
        self.assertEqual(query,' S00E01 + S01E01-E02')
        self.assertTrue(pack_identity('Fixture'+query,unit))
        for label in ('S00-S01','S01 + Specials','S01E01-E02','S00E01-E02 + S01E01-E02'):
            self.assertFalse(pack_identity('Fixture '+label,unit))
        files=[Path('S00E01.mkv'),Path('S01E01-E02.mkv')]
        self.assertEqual(set(reconcile(files,unit)),{(0,1),(1,1),(1,2)})
        for bad in ('Episode 01','S00E02','S00E01 S01E01','S00E01 Episode 02'):
            with self.assertRaises(ValueError):reconcile([Path(bad+'.mkv'),files[1]],unit)
        mapped=dict(unit,_pack=[dict(season=0,episode=1,scene=dict(season=1,episode=1))]+self.unit['_pack'])
        with self.assertRaises(ValueError):reconcile(files,mapped)

    def test_regular_packs_exclude_extra_specials_and_contradictory_tv_labels(self):
        unit = dict(self.unit, _pack=self.unit['_pack']+[dict(season=2,episode=n) for n in (1,2)])
        for label in ('S01-S02 + Specials','S01-S02.including.specials','S01-S02_plus_specials_720p','S01E01-E02 + S02E01-E02 & Specials',
                      'S00-S02', 'S01-S02 plus Season 00'):
            with self.subTest(label=label):
                self.assertFalse(pack_identity('Fictional '+label,unit))
        self.assertTrue(pack_identity('Specials Club S01-S02',unit))
        regular = [Path(f'S{s:02}E{n:02}.mkv') for s,n in [(1,1),(1,2),(2,1)]]
        for label in ('S02E02 Episode 01','Season 1 S02E02','S00E01','S02E02 [S00E01]','S02E02 + Specials'):
            with self.subTest(label=label), self.assertRaises(ValueError):
                reconcile(regular+[Path(label+'.mkv')],unit)
        self.assertEqual(len(reconcile(regular+[Path('Season 02 S02E02 Episode 02.mkv')],unit)),4)

    def test_verified_absolute_pack_fallback_and_scope(self):
        from storiesonhand_core.season_packs import absolute_search_range
        from storiesonhand_web.services import Services
        unit = dict(self.unit, _anime=True)
        for i,row in enumerate(unit['_pack'], 13):
            row.update(absolute=i, absoluteVerified=True)
        item = dict(kind='anime', title='Cloud Story')
        with patch('storiesonhand_web.video_indexers.search', return_value=([], True)) as search:
            Services({'_direct':[{'enabled':True}]}).search(item,unit)
            queries = [call.args[1] for call in search.call_args_list]
        self.assertEqual(set(queries), {'Cloud Story S01','Cloud Story 13-14','Cloud Story'})
        self.assertTrue(pack_identity('Cloud Story S01 [13-14]',unit))
        self.assertTrue(pack_identity('Cloud Story S01 Episodes 13–14',unit))
        for suffix in ['S01 E13', 'S01 Episodes 13-14 E17', 'S01 [13-15]', 'S01 [01-02]', 'S01-S02 [13-14]', '[13-14] [15-16]']:
            self.assertFalse(pack_identity('Cloud Story '+suffix,unit))
        for changes in [dict(absolute=15),dict(absolute=13),dict(absoluteVerified=False)]:
            row = dict(unit['_pack'][1],**changes)
            self.assertFalse(absolute_search_range(dict(unit,_pack=[unit['_pack'][0],row])))

    def test_mixed_anime_numbers_must_agree_before_import(self):
        unit=copy.deepcopy(dict(self.unit,_anime=True))
        for i,row in enumerate(unit['_pack'],13):
            row.update(absolute=i,absoluteVerified=True)
        good=[Path('S01E01 [Episode 013].mkv'),Path('014.mkv')]
        self.assertEqual(reconcile(good,unit),{1:good[0],2:good[1]})
        for label in ('S01E01 - 014','S01E01 Episode 15','S01E01 E16','Season 02 S01E01','Season 02 EP013'):
            with self.assertRaises(ValueError):
                reconcile([Path(label+'.mkv'),good[1]],unit)
        unit['_pack'][0]['absoluteVerified']=False
        with self.assertRaises(ValueError):
            reconcile(good,unit)

    def test_plural_seasons_preserve_series_identity(self):
        item = dict(kind='tv',title="River’s Edge",year='2024')
        unit = dict(self.unit,_pack=[dict(season=s,episode=1) for s in (1,2)])
        for prefix,expected in [('Rivers.Edge',True),('River.s.Edge',True),('Other.Rivers.Edge',False),('Rivers.Edge.2021',False)]:
            release = dict(title=prefix+'.Seasons.1-2.1080p',protocol='usenet',size=2**30)
            self.assertEqual(assess(release,item,unit)['identityMatches'],expected)
        Engine.check_series_file(Path('Rivers.Edge.S01E01.mkv'),item)

    def test_only_exact_single_season_identity(self):
        self.assertTrue(pack_identity('Fictional.Show.S01.COMPLETE.720p',self.unit))
        self.assertTrue(pack_identity('Fictional Show Season 1 720p',self.unit))
        for direct in ('S01E01-E02','S01E01-02','S01E01E02','S01E01-S01E02','1x01-1x02'):
            self.assertTrue(pack_identity('Fictional.Show.'+direct+'.720p',self.unit))
        for title in ('S01E01-S02E02','1x01-2x02','1x01-1x03','1x01-1x02.2x01','S01E01-E03','S01E01E03','S01E01-E02.S02','Fictional.Show.S02.720p','Fictional.Show.S01E01.720p','Fictional.Show.S01-S02.720p','Fictional.Show.Complete.Series.S01','Fictional.Show.720p'):
            self.assertFalse(pack_identity(title,self.unit))
    def test_ranges_include_intermediate_seasons_and_never_truncate(self):
        from storiesonhand_core.custom_formats import release_type
        def manifest(*seasons):
            return dict(self.unit,_pack=[dict(season=s,episode=1) for s in seasons])
        for label in ('S01–S03','Seasons 1 through 3','S01.to.S03','Season 1 — Season 3','S01~03'):
            title='Example '+label+' 1080p'
            with self.subTest(label=label):
                self.assertEqual(release_type(title),4)
                self.assertTrue(pack_identity(title,manifest(1,2,3)))
                self.assertFalse(pack_identity(title,manifest(1,3)))
                self.assertFalse(pack_identity(title,self.unit))
        for label in ('S01abc','S01 E03','S01 01-04','Season 1 Episode 2','S01 through 0','S01-150'):
            self.assertFalse(pack_identity('Example '+label,self.unit),label)

    def test_explicit_cross_season_ranges_require_exact_manifest(self):
        from storiesonhand_core.custom_formats import release_type
        from storiesonhand_core.season_packs import search_range
        from storiesonhand_web.services import Services
        rows=[dict(season=s,episode=n,_numberingScheme='alternate',scene=dict(season=s+3,episode=n+2))
              for s in (1,2) for n in (1,2)]
        unit=dict(self.unit,_pack=rows)
        item=dict(kind='tv',title='River Story')
        query=' S04E03-E04 + S05E03-E04'
        self.assertEqual(search_range(unit),query)
        with patch('storiesonhand_web.video_indexers.search',return_value=([],True)) as search:
            Services({'_direct':[{'enabled':True}]}).search(item,unit)
            self.assertIn(item['title']+query,[call.args[1] for call in search.call_args_list])
        for label in (query,' S04E03-E04 & S05E03-E04',' 4x03-4x04,5x03-5x04'):
            name='River Story'+label+' 1080p'
            self.assertTrue(pack_identity(name,unit))
            self.assertEqual(release_type(name),4)
            self.assertTrue(assess(dict(title=name,protocol='usenet',size=2**30),item,unit)['identityMatches'])
        for label in ('S04E03-E05 + S05E03-E04','S04E03-E04 + S04E03-E04',
                      'S04E03-S05E04','S04E03-E04 - S05E03-E04',query+' S06',
                      query+' 13-14',query+' E17',query+' S05E09',query+' Complete Series'):
            self.assertFalse(pack_identity('River Story '+label,unit),label)
        files=[Path('River.Story.S04E03-E04.mkv'),Path('River.Story.S05E03-E04.mkv')]
        self.assertEqual(reconcile(files,unit),{(s,n):files[s-1] for s in (1,2) for n in (1,2)})
        with self.assertRaises(ValueError):reconcile([Path('River Story'+query+'.mkv')],unit)
        for invalid in (None,dict(season=4,episode=3)):
            copy_rows=copy.deepcopy(rows)
            copy_rows[-1]['scene']=invalid
            self.assertFalse(pack_identity(query,dict(unit,_pack=copy_rows)))

    def test_parallel_anime_ranges_require_exact_order_and_verified_numbers(self):
        from storiesonhand_core.custom_formats import release_type
        from storiesonhand_core.season_packs import strip_release_scope
        rows=[dict(season=i//2+1,episode=i%2+1,absolute=13+i,absoluteVerified=True,
                   _numberingScheme='alternate',scene=dict(season=i//2+4,episode=i%2+3))
              for i in range(4)]
        unit=dict(self.unit,_pack=rows,_anime=True)
        name='Cloud Story S04E03-E04 + S05E03-E04 [Episodes 013-016] 1080p'
        self.assertTrue(pack_identity(name,unit))
        self.assertTrue(assess(dict(title=name,protocol='usenet',size=2**30),
                               dict(kind='anime',title='Cloud Story'),unit)['identityMatches'])
        self.assertEqual(release_type(name),4)
        self.assertEqual(strip_release_scope(name).split(),['Cloud','Story','1080p'])
        self.assertTrue(pack_identity(name,dict(unit,_pack=rows[::-1])))
        self.assertFalse(pack_identity(name,dict(unit,_anime=False)))
        for bad in ('012-015','013-017','016-013','013-016] [Episodes 013-016'):
            self.assertFalse(pack_identity(name.replace('013-016',bad),unit))
        for bad in (' S03', ' E17', ' [19-20]', ' + Specials'):
            self.assertFalse(pack_identity(name+bad,unit))
        for changed in (dict(absoluteVerified=False),dict(scene=None),dict(absolute=11)):
            self.assertFalse(pack_identity(name,dict(unit,_pack=[dict(rows[0],**changed),*rows[1:]])))
        rows[0]['absolute'],rows[1]['absolute']=14,13
        self.assertFalse(pack_identity(name,unit))
        rows[0]['absolute'],rows[1]['absolute']=13,14
        first=dict(unit,_pack=rows[:2])
        with self.assertRaises(ValueError):
            reconcile([Path('S04E03-E04 [Episodes 15-16].mkv')],first)
        self.assertTrue(pack_identity('Cloud Story S04E03-E04 [EP 13~14]',first))
        self.assertFalse(pack_identity('Cloud Story S04E03-E04 [Episodes 14-15]',first))

    def test_boundary_singletons_use_verified_release_scope(self):
        from storiesonhand_core.custom_formats import release_type
        from storiesonhand_core.season_packs import search_range
        item=dict(kind='tv',title='River Story')
        rows=[dict(season=1,episode=i,_numberingScheme='alternate',scene=dict(season=s,episode=n))
              for i,(s,n) in enumerate(((4,12),(5,1),(5,2)),1)]
        unit=dict(self.unit,_pack=rows)
        query=' S04E12 + S05E01-E02'
        from storiesonhand_core.season_packs import strip_release_scope
        stripped=strip_release_scope('River Story'+query+' 1080p')
        self.assertNotIn('S04',stripped)
        self.assertNotIn('S05',stripped)
        self.assertIn('1080p',stripped)
        self.assertEqual(search_range(unit),query)
        for label in (query,' 4x12 & 5x01-5x02'):
            title=item['title']+label+' 1080p'
            self.assertTrue(pack_identity(title,unit))
            self.assertEqual(release_type(title),4)
            self.assertTrue(assess(dict(title=title,protocol='usenet',size=2**30),item,unit)['identityMatches'])
        for label in ('S04E12-S05E02','S04E12 S05E01-E02','S04E12 + S05E01',
                      'S04E11 + S05E01-E02','S05E01-E02 + S04E12',query+' E03',
                      query+' + 03',query+' S06',query+' + Specials',query+'-E04'):
            self.assertFalse(pack_identity('River Story '+label,unit),label)
        pair=dict(unit,_pack=rows[:2])
        self.assertEqual(search_range(pair),' S04E12 + S05E01')
        self.assertTrue(pack_identity('River Story S04E12 + S05E01',pair))
        files=[Path('River.S04E12.mkv'),Path('River.S05E01-E02.mkv')]
        self.assertEqual(reconcile(files,unit),{1:files[0],2:files[1],3:files[1]})
        with self.assertRaises(ValueError):reconcile([Path('River'+query+'.mkv')],unit)

    def test_files_must_exactly_cover_requested_episodes(self):
        files=[Path('Fictional.S01E01.mkv'),Path('Fictional.S01E02.mkv')]
        self.assertEqual(set(reconcile(files,self.unit)),{1,2})
        double=Path('Fictional.S01E01-E02.mkv')
        self.assertEqual(reconcile([double],self.unit),{1:double,2:double})
        for bad in (files[:1],files+[Path('Fictional.S01E03.mkv')],files+[files[0]],files[:1]+[Path('Fictional.S02E02.mkv')],[double,files[1]],[Path('Fictional.S01E01-E03.mkv')],[Path('Fictional.S01E01-E02-E03.mkv')],[Path('Fictional.S01E01-E02.S02E02.mkv')],files[:1]+[Path('Fictional.S01E02-03.mkv')]):
            with self.assertRaises(ValueError):reconcile(bad,self.unit)
    def test_alternate_pack_requires_explicit_scope(self):
        unit=copy.deepcopy(self.unit)
        for index,row in enumerate(unit['_pack'],9):
            row.update(_numberingScheme='alternate',scene={'season':5,'episode':index})
        release='Fictional.Show.S05E09-E10.720p.WEB-DL'
        self.assertTrue(pack_identity(release,unit))
        for other in ('S05.COMPLETE','S05E09-E11','S01E01-E02','S05E09-E10.S06'):
            self.assertFalse(pack_identity(f'Fictional.Show.{other}.720p',unit))
        for spelling in ('S05E09-E10','S05E09-S05E10','5x09-5x10'):
            file=Path('Fictional.Show.'+spelling+'.mkv')
            self.assertEqual(reconcile([file],unit),{1:file,2:file})
            self.assertTrue(pack_identity('Fictional.Show.'+spelling+'.720p',unit))
        for changes in ({'episode':4},{'season':2}):
            ambiguous=copy.deepcopy(unit);ambiguous['_pack'][1].update(changes)
            self.assertTrue(pack_identity(release,ambiguous))
            with self.assertRaisesRegex(ValueError,'consecutive'):reconcile([file],ambiguous)
        reversed_order=copy.deepcopy(unit);reversed_order['_pack'][0]['episode']=2;reversed_order['_pack'][1]['episode']=1
        with self.assertRaisesRegex(ValueError,'in order'):reconcile([file],reversed_order)
        for scene in (None,{'season':5,'episode':9}):
            ambiguous=copy.deepcopy(unit);ambiguous['_pack'][1]['scene']=scene
            self.assertFalse(pack_identity(release,ambiguous))
            with self.assertRaises(ValueError):reconcile([file],ambiguous)

    def test_single_episode_cannot_be_fulfilled_by_pack(self):
        item={'kind':'tv','title':'Fictional Show'};release={'title':'Fictional.Show.S01.720p.WEB-DL','protocol':'usenet','size':2*1024**3}
        self.assertTrue(assess(release,item,self.unit)['eligible'])
        self.assertFalse(assess(release,item,{'season':1,'episode':1})['identityMatches'])
    def test_selected_cross_season_import_checks_each_child_in_its_own_season(self):
        from contextlib import closing
        with tempfile.TemporaryDirectory() as directory, closing(sqlite3.connect(Path(directory)/'gather.sqlite3')) as db:
            root=Path(directory)
            folder=root/'downloads'/'pack'
            folder.mkdir(parents=True)
            lib=Library(db)
            jobs=Jobs(db)
            item=dict(kind='tv',title='Fictional Show',provider='tmdb',providerId='1',ref='tmdb:tv:1',destination='TV')
            cid=lib.catalog(kind='tv',provider='tmdb',provider_id='1',title=item['title'],metadata=item)
            request=lib.request(Principal(1,True),cid)
            manifest=[dict(season=s,episode=n,runtime=24) for s in (1,2) for n in (1,2)]
            parent=jobs.enqueue(request,cid,dict(self.unit,key='season-pack:1-2',_pack=manifest,_packSeasons=[1,2]))
            jobs.update(parent,state='importing')
            release='Fictional.Show.S01E01-E02 + S02E01-E02.720p.WEB-DL'
            jobs.releases(parent,[dict(provider='fixture',guid='fixture-pack',title=release,protocol='usenet',size=2**30)])
            rid=db.execute('SELECT id FROM acquisition_release WHERE job_id=?',(parent,)).fetchone()[0]
            jobs.update(parent,selected_release=rid)
            for row in manifest:
                key="s%02de%02d"%(row['season'],row['episode'])
                jobs.enqueue(request,cid,dict(row,key=key))
                (folder/f'Fictional.Show.{key}.mkv').write_bytes(b'fictional video'*20)
            engine=Engine({'data_dir':directory,'engine':{'downloads_root':str(root/'downloads'),'test_library':str(root/'library')}},None)
            parent_job=db.execute('SELECT * FROM acquisition_job WHERE id=?',(parent,)).fetchone()
            published=[]
            def publish(job,source,item,**kwargs):
                row=json.loads(job['unit'])
                key="s%02de%02d"%(row['season'],row['episode'])
                self.assertIn(key,kwargs['local_source'].name)
                published.append(key)
                return [f'Fictional/{key}.mkv']
            with patch.object(engine,'validate_file'),patch.object(engine,'import_files',side_effect=publish):
                def relabel(label):
                    with db:
                        db.execute("UPDATE acquisition_release SET payload=json_set(payload,'$.title',?) WHERE id=?",(label,rid))
                relabel(release.replace('S02E01-E02','S02E01-E03'))
                with self.assertRaisesRegex(InvalidDownload,'ranges'):
                    SeasonPacks(engine).import_pack(db,parent_job,'/data/downloads/pack',item)
                self.assertEqual(published,[])
                relabel(release)
                SeasonPacks(engine).import_pack(db,parent_job,'/data/downloads/pack',item)
            self.assertEqual(published,['s01e01','s01e02','s02e01','s02e02'])
            self.assertEqual(jobs.summary(request)['ready'],4)
            self.assertEqual(len(list(folder.iterdir())),4)

    def test_pack_import_with_selected_baseline(self):
        self.test_pack_import_maps_episode_paths_and_preserves_downloads(_selected=True)

    def test_pack_import_maps_episode_paths_and_preserves_downloads(self,_selected=False):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);folder=root/'downloads'/'pack';folder.mkdir(parents=True)
            for n in (1,2):(folder/f'Fictional.S01E{n:02}.mkv').write_bytes(b'fictional video'*20)
            db=sqlite3.connect(root/'gather.sqlite3');lib=Library(db);jobs=Jobs(db)
            item={'kind':'tv','title':'Fictional Show','aliases':['Fictional'],'provider':'tmdb','providerId':'1','ref':'tmdb:tv:1','destination':'TV'}
            identity=lib.catalog(kind='tv',provider='tmdb',provider_id='1',title=item['title'],metadata=item);request=lib.request(Principal(1,True),identity)
            pack=jobs.enqueue(request,identity,self.unit);jobs.update(pack,state='importing')
            if _selected:
                jobs.releases(pack,[{'provider':'fixture','guid':'fixture-pack','title':'Fictional.Show.S01.720p.WEB-DL','protocol':'usenet','size':2*1024**3}])
                jobs.update(pack,selected_release=db.execute('SELECT id FROM acquisition_release WHERE job_id=?',(pack,)).fetchone()[0])
            for n in (1,2):jobs.enqueue(request,identity,{'key':f's01e{n:02}','season':1,'episode':n,'runtime':24})
            engine=Engine({'data_dir':directory,'engine':{'downloads_root':str(root/'downloads'),'test_library':str(root/'library')}},None)
            job=db.execute('SELECT * FROM acquisition_job WHERE id=?',(pack,)).fetchone();calls=[]
            def copy(job,source,item,**kwargs):
                unit=json.loads(job['unit']);calls.append((unit['episode'],str(kwargs['local_source'])));return [f'Fictional/Season 01/S01E{unit["episode"]:02}.mkv']
            original = folder / 'Fictional.S01E02.mkv'
            foreign = original.rename(folder / 'Different.Show.S01E02.mkv')
            with patch.object(engine, 'validate_file'), patch.object(engine, 'import_files') as publish:
                with self.assertRaises(InvalidDownload):
                    SeasonPacks(engine).import_pack(db, job, '/data/downloads/pack', item)
                publish.assert_not_called()
            foreign.rename(original)
            with patch.object(engine,'validate_file'),patch.object(engine,'import_files',side_effect=copy):SeasonPacks(engine).import_pack(db,job,'/data/downloads/pack',item)
            self.assertEqual([n for n,_ in calls],[1,2]);self.assertTrue(all(f'S01E{n:02}' in path for n,path in calls));self.assertEqual(len(list(folder.iterdir())),2)
            self.assertEqual(jobs.summary(request)['ready'],2);self.assertEqual(jobs.summary(request)['state'],'available')
            # No partial publication when the pack manifest is incomplete.
            (folder/'Fictional.S01E02.mkv').unlink()
            jobs.update(pack,state='importing')
            with patch.object(engine,'import_files') as publish,self.assertRaises(InvalidDownload):SeasonPacks(engine).import_pack(db,job,'/data/downloads/pack',item)
            publish.assert_not_called();db.close()
    def test_path_escape_cannot_be_imported(self):
        with tempfile.TemporaryDirectory() as directory:
            db=sqlite3.connect(':memory:');Library(db);Jobs(db)
            engine=Engine({'data_dir':directory,'engine':{'downloads_root':directory}},None)
            with self.assertRaises(Exception):SeasonPacks(engine).import_pack(db,{'unit':json.dumps(self.unit)},'/etc',{})
            db.close()
