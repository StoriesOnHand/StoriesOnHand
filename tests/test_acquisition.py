import json
from pathlib import Path
import secrets
import sqlite3
import tempfile
import unittest
from unittest.mock import patch
from zipfile import ZipFile

from storiesonhand_core.acquisition import Jobs,assess
from storiesonhand_core.library import Library,Principal
from storiesonhand_web.engine import Engine
from storiesonhand_web.services import Services,ServiceError

class AcquisitionTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory();self.db=sqlite3.connect(':memory:');Library(self.db);self.jobs=Jobs(self.db)
        self.item={'title':'Example Film','kind':'movie','year':'2024','ref':'tmdb:movie:5','provider':'tmdb','providerId':'5','destination':'Movies',
                   'regionalReleaseDates':{'US':{'home':'2024-01-01'}}}
        self.catalog_id=Library(self.db).catalog(kind='movie',provider='tmdb',provider_id='5',title=self.item['title'],metadata=self.item)
        Library(self.db).request(Principal(1,True),self.catalog_id)
    def tearDown(self):self.db.close();self.tmp.cleanup()
    def release(self,title='Example.Film.2024.2160p.WEB-DL.x265',**options):
        return dict({'title':title,'protocol':'usenet','size':19*1024**3,'seeders':10},**options)
    def test_transfer_estimates_follow_client_and_expire(self):
        from storiesonhand_web.services import download_eta
        self.assertEqual(download_eta('sabnzbd', {'status':'Downloading','timeleft':'0:08:04'}),484)
        for status,remaining in [('Paused','0:08:04'),('Downloading','0:99:00'),('Queued','0:08:04')]:
            self.assertIsNone(download_eta('sabnzbd', {'status':status,'timeleft':remaining}))
        self.assertEqual(download_eta('qbittorrent', {'state':'downloading','eta':95}),95)
        for state,remaining in [('stalledDL',120),('downloading',8640000),('downloading',-1)]:
            self.assertIsNone(download_eta('qbittorrent', {'state':state,'eta':remaining}))
        job=self.jobs.enqueue(1,self.catalog_id,{'key':'title'})
        with patch('storiesonhand_core.acquisition.time.time',return_value=1000):
            self.jobs.update(job,state='downloading',client_id='sabnzbd:example',progress=64,eta_seconds=480)
        with patch('storiesonhand_core.acquisition.time.time',return_value=1010):
            self.assertEqual(self.jobs.transfers(request_id=1),[{'label':'Download','percent':64,'secondsLeft':470}])
            self.assertEqual(self.jobs.transfers(catalog_id=self.catalog_id),self.jobs.transfers(request_id=1))
        with patch('storiesonhand_core.acquisition.time.time',return_value=1150):
            self.assertIsNone(self.jobs.transfers(request_id=1)[0]['secondsLeft'])
        self.jobs.update(job,state='importing',progress=100)
        self.assertEqual(self.jobs.transfers(request_id=1),[])

    def test_independent_request_transfer_bars(self):
        with patch('storiesonhand_core.acquisition.time.time',return_value=1000):
            for unit,percent,seconds in [({'key':'s01e01'},15,600),({'key':'s01e02'},80,50),
                                          ({'key':'chapter:12345','number':4.5},33,None),
                                          ({'key':'season-pack:02'},41,200)]:
                job=self.jobs.enqueue(1,self.catalog_id,unit)
                self.jobs.update(job,state='downloading',client_id='example:'+unit['key'],progress=percent,eta_seconds=seconds)
            expected=[('S01E01',15,600),('S01E02',80,50),('Chapter 4.5',33,None),('Season 02 pack',41,200)]
            for scope in ({'request_id':1},{'catalog_id':self.catalog_id}):
                transfers=self.jobs.transfers(**scope)
                self.assertEqual([(t['label'],t['percent'],t['secondsLeft']) for t in transfers],expected)
            self.jobs.update(job,state='importing')
            self.assertEqual(len(self.jobs.transfers(request_id=1)),3)

    def test_apostrophe_fallback_keeps_year_and_boundaries(self):
        for mark in ("'", "’"):
            item = dict(self.item,title="Pilot"+mark+"s Choice")
            with patch('storiesonhand_web.video_indexers.search',return_value=([],True)) as search:
                Services({'_direct':[{'enabled':True}]}).search(item,{})
                queries = [call.args[1] for call in search.call_args_list]
            self.assertIn("Pilots Choice 2024",queries)
            self.assertLessEqual(len(queries),4)
            for title in ("Pilots.Choice","Pilot.s.Choice"):
                self.assertTrue(assess(self.release(title+".2024.2160p.WEB-DL"),item,{})['eligible'])
            for title in ("Copilots.Choice.2024","PilotsChoice.2024","Pilots.Choice.2020"):
                self.assertFalse(assess(self.release(title+".2160p"),item,{})['identityMatches'])

    def test_movie_prefers_matching_4k_within_limit(self):
        a=assess(self.release(),self.item,{});self.assertTrue(a['eligible']);self.assertEqual(a['resolution'],2160)
    def test_similar_title_does_not_match(self):
        item=dict(self.item,title='It')
        self.assertFalse(assess(self.release('Little.Women.2024.2160p'),item,{})['identityMatches'])
    def test_wrong_movie_year_is_blocked(self):
        self.assertFalse(assess(self.release('Example.Film.1990.2160p'),self.item,{})['identityMatches'])
    def test_oversized_movie_visible_but_not_auto_selected(self):
        a=assess(self.release(size=28*1024**3),self.item,{})
        self.assertFalse(a['eligible']);self.assertTrue(a['identityMatches'])
    def test_wrong_episode_and_multipacks_are_rejected(self):
        item=dict(self.item,kind='tv');unit={'season':1,'episode':2}
        for title in ['Example.Film.S01E03.720p','Example.Film.S01E02E03.720p','Example.Film.S01E02-03.720p','Example.Film.1x02-03.720p']:
            self.assertFalse(assess(self.release(title,size=700*1024**2),item,unit)['identityMatches'])
    def test_tv_prefers_720_and_permits_quality_fallback(self):
        item=dict(self.item,kind='tv');unit={'season':1,'episode':2}
        results=[assess(self.release('Example.Film.S01E02.'+str(res)+'p.WEB-DL',size=700*1024**2),item,unit) for res in (720,1080,480)]
        self.assertTrue(all(r['eligible'] for r in results));self.assertGreater(results[0]['score'],results[1]['score'])
    def test_reading_release_requires_author(self):
        item=dict(self.item,kind='book',authors=['Jane Author'])
        self.assertFalse(assess(self.release('Example.Film.EPUB',size=2_000_000),item,{})['identityMatches'])
        self.assertTrue(assess(self.release('Jane.Author.Example.Film.EPUB',size=2_000_000),item,{})['eligible'])
    def test_empty_normalized_title_never_auto_matches(self):
        self.assertFalse(assess(self.release(),dict(self.item,title='日本語'),{})['identityMatches'])
    def test_shared_requests_use_one_job(self):
        lib=Library(self.db);a=lib.request(Principal(1,True),self.catalog_id);b=lib.request(Principal(2,True),self.catalog_id)
        x=self.jobs.enqueue(a,self.catalog_id);y=self.jobs.enqueue(b,self.catalog_id)
        self.assertEqual(x,y);self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],1)
        self.jobs.detach(a)
        self.assertEqual(self.jobs.summary(b)['state'],'queued')
        self.assertEqual(self.db.execute('SELECT detached FROM acquisition_job').fetchone()[0],0)
    def test_last_request_detaches_without_deleting_download_record(self):
        r=Library(self.db).request(Principal(1,True),self.catalog_id);j=self.jobs.enqueue(r,self.catalog_id)
        self.jobs.update(j,state='downloading',client_id='sabnzbd:opaque-test')
        self.jobs.detach(r)
        row=self.db.execute('SELECT * FROM acquisition_job').fetchone()
        self.assertEqual(row['state'],'downloading');self.assertEqual(row['detached'],1)
    def test_deleted_request_can_be_requested_again(self):
        lib=Library(self.db);r=lib.request(Principal(1,True),self.catalog_id);old=self.jobs.enqueue(r,self.catalog_id)
        self.jobs.detach(r)
        with self.db:self.db.execute('DELETE FROM request WHERE id=?',(r,))
        newr=lib.request(Principal(1,True),self.catalog_id);new=self.jobs.enqueue(newr,self.catalog_id)
        self.assertNotEqual(old,new)
    def test_untrusted_release_hosts_are_blocked(self):
        p={'url':'https://indexer.example','protocol':'usenet'}
        for u in ['http://127.0.0.1/secrets','https://indexer.example.evil.test/file','https://user@indexer.example/file','file:///etc/passwd']:
            self.assertFalse(Services.safe_link(p,u))
        self.assertTrue(Services.safe_link(p,'https://indexer.example/download/5'))
    def test_release_choices_never_expose_download_links(self):
        job=self.jobs.enqueue(1,self.catalog_id);r=self.release();r.update(provider='Provider',guid='release-5',url='https://provider.invalid/private',assessment=assess(r,self.item,{}))
        self.jobs.releases(job,[r]);data=json.dumps(self.jobs.choices(job))
        self.assertFalse('https://' in data);self.assertFalse('guid' in data)
    def test_import_refuses_path_escape(self):
        config={'data_dir':self.tmp.name,'engine':{'downloads_root':self.tmp.name,'test_library':self.tmp.name}}
        engine=Engine(config,None)
        with self.assertRaises(ServiceError):engine.import_files({'catalog_id':1,'selected_release':1},'/etc/passwd',self.item)
    def test_import_never_replaces_existing_file(self):
        root=Path(self.tmp.name);downloads=root/'downloads';downloads.mkdir();source=downloads/'Example.epub'
        with ZipFile(source,'w') as z:
            z.writestr('mimetype','application/epub+zip')
            z.writestr('META-INF/container.xml','<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>')
            z.writestr('book.opf','<package xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>Example Film</dc:title></metadata></package>')
        testing=root/'test';testing.mkdir()
        engine=Engine({'data_dir':self.tmp.name,'engine':{'downloads_root':str(downloads),'test_library':str(testing)}},None)
        job={'catalog_id':1,'selected_release':1};item=dict(self.item,kind='book')
        with patch('storiesonhand_web.engine.shutil.disk_usage') as usage:
            usage.return_value.free=1024**4
            imported=engine.import_files(job,'/data/downloads/Example.epub',item)
        target=testing/imported[0];target.write_bytes(b'protected existing copy')
        with patch('storiesonhand_web.engine.shutil.disk_usage') as usage:
            usage.return_value.free=1024**4
            with self.assertRaises(ServiceError):engine.import_files(job,'/data/downloads/Example.epub',item)
        self.assertEqual(target.read_bytes(),b'protected existing copy')
    def test_invalid_epub_is_not_imported(self):
        p=Path(self.tmp.name)/'bad.epub';p.write_bytes(b'not a zip'*100)
        with self.assertRaises(ServiceError):Engine.validate_file(p,'book')

    def test_existing_file_is_recognized_without_submitting_a_download(self):
        Library(self.db).request(Principal(1,True),self.catalog_id)
        root=Path(self.tmp.name);existing=root/'library';existing.mkdir();(existing/'movie.mkv').write_bytes(b'existing file')
        self.jobs.enqueue(1,self.catalog_id)
        engine=Engine({'data_dir':self.tmp.name,'existing_inventory':{self.item['ref']:['movie.mkv']},'engine':{'existing_root':str(existing)}},None)
        with patch.object(engine.services,'submit') as submit,patch.object(engine,'validate_file'):
            engine.process(self.db,self.db.execute('SELECT * FROM acquisition_job').fetchone())
            self.assertFalse(submit.called)
        self.assertEqual(self.jobs.summary(1)['state'],'available')
        self.assertEqual((existing/'movie.mkv').read_bytes(),b'existing file')

    def test_movie_request_searches_and_dispatches_native_client_once(self):
        Library(self.db).request(Principal(1,True),self.catalog_id)
        self.jobs.set_enabled(True)
        release=self.release();release.update(provider='Provider',providerId=1,guid='copy-1',url='https://provider.invalid/nzb',fetched=__import__('time').time())
        release['assessment']=assess(release,self.item,{})
        self.jobs.enqueue(1,self.catalog_id)
        engine=Engine({'data_dir':self.tmp.name,'engine':{'test_library':self.tmp.name}},None)
        engine.services.config['download_clients']={'sabnzbd':{'url':'http://sab.invalid'}}
        with patch.object(engine.services,'search',return_value=([release],1)),patch.object(engine.services,'submit',return_value='sabnzbd:job-1') as submit,patch('storiesonhand_web.engine.shutil.disk_usage') as usage:
            usage.return_value.free=1024**4
            engine.process(self.db,self.db.execute('SELECT * FROM acquisition_job').fetchone())
            self.assertEqual(submit.call_count,1)
        self.assertEqual(self.jobs.summary(1)['state'],'downloading')

    def test_unknown_series_total_never_becomes_complete(self):
        parent=self.jobs.enqueue(1,self.catalog_id);self.jobs.update(parent,state='monitoring')
        chapter=self.jobs.enqueue(1,self.catalog_id,{'key':'chapter:10'});self.jobs.update(chapter,state='available',progress=100)
        summary=self.jobs.summary(1)
        self.assertEqual(summary['state'],'partial');self.assertEqual(summary['total'],1)
        self.assertTrue('monitored' in summary['message'])

    def test_failed_release_stays_blocked_after_provider_refresh(self):
        j=self.jobs.enqueue(1,self.catalog_id);r=self.release();r.update(provider='Provider',guid='copy-1',assessment=assess(r,self.item,{}))
        self.jobs.releases(j,[r])
        with self.db:self.db.execute('UPDATE acquisition_release SET rejected=1')
        self.jobs.releases(j,[r])
        self.assertFalse(self.jobs.choices(j)[0]['assessment']['eligible'])

    def test_anime_absolute_episode_match_is_supported(self):
        item=dict(self.item,kind='anime');unit={'season':3,'episode':1,'absolute':25,'absoluteVerified':True}
        self.assertTrue(assess(self.release('[Group] Example Film - 025 [720p]',size=400*1024**2),item,unit)['eligible'])
        self.assertFalse(assess(self.release('[Group] Example Film - 026 [720p]',size=400*1024**2),item,unit)['identityMatches'])

    def test_search_uses_only_prowlarr_and_returns_safe_release_choices(self):
        key=secrets.token_urlsafe(20)
        services=Services({'indexer_connector':{'url':'http://connector.test:9696','api_key':key}})
        with patch('storiesonhand_web.services.requests.get') as remote:
            response=remote.return_value;response.status_code=200;response.content=b'[]'
            response.json.return_value=[{'title':'Example.Film.2024.2160p.WEB-DL','guid':'g1','indexer':'Example provider','indexerId':1,
                'size':19*1024**3,'protocol':'usenet','downloadUrl':'http://connector.test:9696/1/download?opaque=fixture'}]
            response.iter_content.return_value=[json.dumps(response.json.return_value).encode()]
            results,responded=services.search(self.item,{})
            self.assertEqual(remote.call_count,1)
            self.assertTrue(remote.call_args.args[0].startswith('http://connector.test:9696/'))
            self.assertTrue(remote.call_args.kwargs['headers']['X-Api-Key']==key)
            self.assertEqual(responded,1);self.assertTrue(results[0]['assessment']['eligible'])
        self.jobs.releases(self.jobs.enqueue(1,self.catalog_id),results)
        self.assertTrue(key not in json.dumps(self.jobs.choices(1)))

    def test_connector_refuses_nonproxy_download_urls(self):
        services=Services({'indexer_connector':{'url':'http://connector.test:9696','api_key':secrets.token_urlsafe(20)}})
        with patch('storiesonhand_web.services.requests.get') as remote:
            response=remote.return_value;response.status_code=200;response.content=b'[]'
            response.json.return_value=[{'title':'Example Film','protocol':'usenet','downloadUrl':'http://127.0.0.1/private'}]
            response.iter_content.return_value=[json.dumps(response.json.return_value).encode()]
            self.assertEqual(services.search(self.item,{})[0],[])

    def test_connection_health_has_one_search_connector(self):
        services=Services({'indexer_connector':{'url':'http://connector.test:9696','api_key':secrets.token_urlsafe(20)}})
        with patch.object(services,'call') as remote:
            health=services.health()
        self.assertEqual([h['id'] for h in health],['prowlarr'])
        self.assertEqual(health[0]['status'],'connected')

    def test_manual_choice_is_queued_then_dispatched_by_worker(self):
        database=Path(self.tmp.name)/'gather.sqlite3'
        db=sqlite3.connect(database);lib=Library(db);j=Jobs(db)
        catalog=lib.catalog(kind='movie',provider='tmdb',provider_id='5',title=self.item['title'],metadata=self.item)
        request=lib.request(Principal(1,True),catalog);job=j.enqueue(request,catalog);j.update(job,state='manual');j.set_enabled(True)
        release=self.release();release.update(provider='Provider',providerId=1,guid='copy-1',url='http://connector.test:9696/1/download',fetched=__import__('time').time(),assessment=assess(release,self.item,{}))
        j.releases(job,[release]);choice=j.choices(job)[0]['id'];db.close()
        engine=Engine({'data_dir':self.tmp.name,'engine':{'test_library':self.tmp.name}},None)
        with patch.object(engine.services,'submit',return_value='sabnzbd:job-1') as submit,patch.object(engine.services,'progress',return_value={'state':'downloading','progress':1,'message':'Downloading'}),patch('storiesonhand_web.engine.shutil.disk_usage') as usage:
            usage.return_value.free=1024**4
            engine.select(job,choice);self.assertFalse(submit.called)
            engine.tick();self.assertEqual(submit.call_count,1)
        db=sqlite3.connect(database);db.row_factory=sqlite3.Row
        self.assertEqual(Jobs(db).summary(request)['state'],'downloading');db.close()

    def test_connector_redirect_never_forwards_its_key_to_provider(self):
        from unittest.mock import MagicMock
        key=secrets.token_urlsafe(20);services=Services({'indexer_connector':{'url':'http://connector.test:9696','api_key':key}})
        redirect=MagicMock();redirect.__enter__.return_value=redirect;redirect.status_code=301;redirect.headers={'Location':'https://provider.test/api/download'}
        payload=MagicMock();payload.__enter__.return_value=payload;payload.status_code=200;payload.iter_content.return_value=[b'<nzb/>']
        with patch('storiesonhand_web.services.requests.get',side_effect=[redirect,payload]) as get,patch.object(services,'call') as registry:
            registry.return_value.json.return_value={'fields':[{'name':'baseUrl','value':'https://api.provider.test'}]}
            result=services.payload({'url':'http://connector.test:9696','protocol':'usenet','id':1},'http://connector.test:9696/1/download')
            self.assertEqual(result,b'<nzb/>');self.assertTrue(get.call_args_list[0].kwargs['headers'].get('X-Api-Key')==key)
            self.assertEqual(get.call_args_list[1].kwargs['headers'],{})

    def test_connector_redirect_cannot_reach_an_unrelated_host(self):
        from unittest.mock import MagicMock
        services=Services({'indexer_connector':{'url':'http://connector.test:9696','api_key':secrets.token_urlsafe(20)}})
        redirect=MagicMock();redirect.__enter__.return_value=redirect;redirect.status_code=301;redirect.headers={'Location':'https://unrelated.test/private'}
        with patch('storiesonhand_web.services.requests.get',return_value=redirect) as get,patch.object(services,'call') as registry:
            registry.return_value.json.return_value={'fields':[{'name':'baseUrl','value':'https://provider.test'}]}
            with self.assertRaises(ServiceError):services.payload({'url':'http://connector.test:9696','protocol':'usenet','id':1},'http://connector.test:9696/1/download')
            self.assertEqual(get.call_count,1)
