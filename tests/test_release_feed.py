from contextlib import closing
from email.utils import formatdate
from pathlib import Path
import hashlib,json,secrets,sqlite3,tempfile,time,unittest
from unittest.mock import patch

from storiesonhand_core.acquisition import Jobs,assess,normalize
from storiesonhand_core.library import Library,Principal
from storiesonhand_web.engine import Engine
from storiesonhand_web.release_feed import bounded_get,parse,sources
from storiesonhand_web.services import ServiceError


class ReleaseFeedTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory()
        self.connector={'url':'http://connector.invalid:9696','api_key':secrets.token_urlsafe(30)}
        self.engine=Engine({'data_dir':self.temp.name,'indexer_connector':self.connector,
            'engine':{'test_library':self.temp.name}},None)
        self.engine.services.config['download_clients']={'sabnzbd':{'url':'http://sab.invalid'}}
        self.db=sqlite3.connect(Path(self.temp.name)/'gather.sqlite3');self.db.row_factory=sqlite3.Row
        self.item={'title':'Example Film','year':'2024','kind':'movie','ref':'tmdb:movie:5','provider':'tmdb','providerId':'5','destination':'Movies',
                   'regionalReleaseDates':{'US':{'home':'2024-01-01'}}}
        lib=Library(self.db);self.catalog=lib.catalog(kind='movie',provider='tmdb',provider_id='5',title=self.item['title'],metadata=self.item)
        self.request=lib.request(Principal(1,True),self.catalog);self.jobs=Jobs(self.db)
        self.job=self.jobs.enqueue(self.request,self.catalog);self.jobs.update(self.job,state='waiting')
        self.jobs.set_enabled(True);self.jobs.set_feed_enabled(True)
        self.source={'id':1,'name':'Fictional Provider','protocol':'usenet','minimumSeeders':1}
        self.release={'title':'Example Film 2024 2160p WEB-DL English','guid':'copy-1','url':self.connector['url']+'/1/download?opaque=fictional',
            'size':19*1024**3,'seeders':10,'provider':'Fictional Provider','providerId':1,'protocol':'usenet','fetched':time.time(),'published':time.time()}

    def tearDown(self):self.db.close();self.temp.cleanup()

    def test_duplicate_feed_rows_cannot_consume_the_candidate_budget(self):
        feed=self.engine.release_feed
        feed.cache={1:[self.release.copy() for _ in range(24)]+[dict(self.release,guid='second')]}
        feed.cache[2]=[dict(self.release,provider='Another Provider')]
        hits=feed.candidates(['example film'],time.time())
        self.assertEqual([(r['provider'],r['guid']) for r in hits],
                         [('Fictional Provider','copy-1'),('Fictional Provider','second'),('Another Provider','copy-1')])

    def test_video_feed_observes_attempt_backoff_without_extending_it(self):
        from storiesonhand_web import video_guard
        self.engine.config['_video_only']=True
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.job,)).fetchone()
        stamp=time.time()
        with self.db:
            self.db.execute("INSERT OR REPLACE INTO engine_setting VALUES('video-retry-minutes','30')")
        for action in ('failure','submit','search'):
            key=video_guard.key(job,action)
            with self.db:self.db.execute('INSERT OR REPLACE INTO engine_setting VALUES(?,?)',(key,str(stamp)))
            self.fixture_tick()
            self.assertEqual(self.jobs.summary(self.request)['state'],'waiting')
            self.assertEqual(float(self.db.execute('SELECT value FROM engine_setting WHERE key=?',(key,)).fetchone()[0]),stamp)
            with self.db:self.db.execute('UPDATE engine_setting SET value=? WHERE key=?',(str(stamp-1801),key))
        self.fixture_tick()
        self.assertEqual(self.jobs.summary(self.request)['state'],'retrying')
        self.assertEqual(len(self.jobs.choices(self.job)),1)

    def test_attempt_during_feed_assessment_blocks_commit(self):
        from storiesonhand_web import video_guard
        self.engine.config['_video_only']=True
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.job,)).fetchone()
        def concurrent_failure(*args):
            with self.db:video_guard.mark(self.db,job,'failure')
            return assess(*args)
        with patch('storiesonhand_web.release_feed.assess',side_effect=concurrent_failure) as evaluate:
            self.fixture_tick()
            evaluate.assert_called_once()
        self.assertEqual(self.jobs.summary(self.request)['state'],'waiting')
        self.assertEqual(len(self.jobs.choices(self.job)),0)

    def test_transient_source_outage_retries_once_after_poll_interval(self):
        feed=self.engine.release_feed
        with patch('storiesonhand_web.release_feed.sources',return_value=[self.source]),patch(
                'storiesonhand_web.release_feed.bounded_get',side_effect=[ServiceError('temporary'),self.feed_xml()]) as fetch:
            feed.tick()
            self.assertEqual(feed.failed_sources,{1})
            feed.tick()
            self.assertEqual(fetch.call_count,1)
            feed.checked[1]-=901
            feed.tick()
            feed.tick()
            self.assertEqual(fetch.call_count,2)
            self.assertEqual(feed.failed_sources,set())
            self.assertEqual(len(self.jobs.choices(self.job)),1)

    def test_cached_title_index_avoids_rebuilding_or_full_catalog_scans(self):
        feed=self.engine.release_feed;stamp=time.time()
        feed.cache={1:[dict(self.release,title=f'Unrelated Story {index} 2024 1080p',guid=str(index)) for index in range(3000)]}
        feed.cache[1].append(self.release)
        with patch('storiesonhand_web.release_feed.normalize',wraps=normalize) as normalizer:
            first=feed.candidates(['example film'],stamp);built=normalizer.call_count
            self.assertEqual(len(first),1)
            for _ in range(20):self.assertEqual(feed.candidates(['example film'],stamp),first)
            self.assertEqual(normalizer.call_count,built)
        self.assertEqual(feed.candidates(['example film'],stamp+901),[])
        feed.cache.clear();self.assertEqual(feed.candidates(['example film'],stamp),[])
        self.assertEqual(feed.indexed,[])

    def fixture_tick(self,releases=None):
        data=self.feed_xml() if releases is None else releases
        with patch('storiesonhand_web.release_feed.sources',return_value=[self.source]),patch('storiesonhand_web.release_feed.bounded_get',return_value=data):
            self.engine.release_feed.tick()

    def feed_xml(self,title='Example Film 2024 2160p WEB-DL English',url=None,date=None):
        return f'''<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item>
            <title>{title}</title><guid>copy-1</guid><pubDate>{date or formatdate(usegmt=True)}</pubDate>
            <enclosure url="{url or self.release['url']}" length="{19*1024**3}"/>
            <torznab:attr name="seeders" value="10"/>
            </item></channel></rss>'''.encode()

    def test_direct_api_identifies_application_without_replacing_auth(self):
        from storiesonhand_web.video_indexers import get_bytes
        with patch('storiesonhand_web.video_indexers.requests.get') as fetch:
            reply=fetch.return_value.__enter__.return_value
            reply.status_code=200
            reply.headers={}
            reply.iter_content.return_value=[b'<rss/>']
            self.assertEqual(get_bytes('https://example.invalid/api',headers={'Authorization':'fixture'}),b'<rss/>')
            headers=fetch.call_args.kwargs['headers']
            self.assertTrue(headers['User-Agent'].startswith('StoriesOnHand '))
            self.assertEqual(headers['Authorization'],'fixture')
            self.assertFalse(fetch.call_args.kwargs['allow_redirects'])

    def test_failed_direct_feed_identifies_only_its_local_id_and_clears(self):
        config=self.engine.config
        config.pop('indexer_connector')
        row=dict(id='local1',name='Sample Name',key=secrets.token_urlsafe(),type='newznab',url='https://example.invalid/api',enabled=True)
        config.update(_direct=[row],session_secret=secrets.token_urlsafe())
        feed=self.engine.release_feed
        def status():
            return json.loads(self.db.execute("SELECT value FROM engine_setting WHERE key='release-feed-status'").fetchone()[0])
        with patch('storiesonhand_web.video_indexers.get_bytes',side_effect=ValueError(row['key'])):
            feed.tick()
        self.assertEqual(status()['failedDirectIds'],['local1'])
        self.assertEqual(status()['sourceChecks'][0]['state'],'failed')
        self.assertGreater(status()['sourceChecks'][0]['checked'],0)
        event=self.db.execute("SELECT * FROM diagnostic_problem WHERE code='feed.direct'").fetchone()
        self.assertEqual(event['component'],'direct')
        for k in ('url','key','name'):
            self.assertNotIn(row[k],repr([status(),dict(event)]))
        feed.checked.clear()
        feed.last_status=0
        with patch('storiesonhand_web.release_feed.direct_page',return_value=[]):
            feed.tick()
        self.assertEqual(status()['failedDirectIds'],[])
        self.assertEqual(status()['sourceChecks'][0]['state'],'responding')

    def test_direct_feed_seals_links_and_respects_poll_interval(self):
        from storiesonhand_web.video_indexers import resolve
        config=self.engine.config
        config.pop('indexer_connector')
        row=dict(id='direct1',name='Example',key=secrets.token_urlsafe(),type='newznab',url='https://example.invalid/api',enabled=True)
        config.update(_direct=[row],session_secret=secrets.token_urlsafe())
        link=row['url']+'?key='+row['key']
        feed=self.engine.release_feed
        with patch('storiesonhand_web.video_indexers.get_bytes',return_value=self.feed_xml(url=link)) as fetch:
            feed.tick();feed.tick()
            fetch.assert_called_once()
            self.assertNotIn(row['key'],repr([feed.sources,feed.cache]))
            self.assertEqual(resolve(config,feed.cache[-1][0]['url']),(row['url'],link))
            self.assertEqual(self.jobs.summary(self.request)['state'],'retrying')
            row['enabled']=False
            feed.tick()
            self.assertFalse(feed.cache)

    def test_discovery_retains_no_indexer_fields_and_respects_rss_profile(self):
        profile=[{'id':1,'enableRss':True,'minimumSeeders':5},{'id':2,'enableRss':False}]
        common={'enable':True,'supportsRss':True,'protocol':'torrent','appProfileId':1,'name':'Fictional'}
        rows=[dict(common,id=1,fields=[{'value':secrets.token_urlsafe(30)}]),dict(common,id=2,enable=False),
              dict(common,id=3,appProfileId=2),dict(common,id=4,supportsRss=False),dict(common,id=0)]
        with patch('storiesonhand_web.release_feed.bounded_get',side_effect=[profile,rows]):result=sources(self.connector)
        self.assertEqual(result,[{'id':1,'name':'Fictional','protocol':'torrent','minimumSeeders':5}])

    def test_xml_links_dates_entities_and_torrent_minimum_are_checked(self):
        self.assertEqual(len(parse(self.feed_xml(),self.source,self.connector)),1)
        for url in ['https://external.invalid/private','file:///etc/passwd','http://user@connector.invalid:9696/file']:
            self.assertEqual(parse(self.feed_xml(url=url),self.source,self.connector),[])
        for date in ['invalid',formatdate(time.time()+172800,usegmt=True)]:
            self.assertEqual(parse(self.feed_xml(date=date),self.source,self.connector),[])
        self.assertEqual(parse(self.feed_xml(),dict(self.source,protocol='torrent',minimumSeeders=11),self.connector),[])
        with self.assertRaises(ServiceError):parse(b'<!DOCTYPE rss [<!ENTITY a "bad">]><rss>&a;</rss>',self.source,self.connector)
        with self.assertRaises(ServiceError):parse(b'<error code="429" description="private upstream data"/>',self.source,self.connector)

    def test_transport_streams_bounds_redirects_and_keeps_key_in_header(self):
        with patch('storiesonhand_web.release_feed.requests.get') as request:
            response=request.return_value.__enter__.return_value;response.status_code=200;response.iter_content.return_value=[b'[]']
            self.assertEqual(bounded_get(self.connector,'/api/v1/indexer',json_body=True),[])
            options=request.call_args.kwargs
            self.assertFalse(options['allow_redirects']);self.assertTrue(options['stream'])
            self.assertNotIn(self.connector['api_key'],request.call_args.args[0]);self.assertNotIn('api_key',options.get('params') or {})
            response.iter_content.return_value=[b'x'*4_000_001]
            with self.assertRaises(ServiceError):bounded_get(self.connector,'/api/v1/indexer')
            response.status_code=302
            with self.assertRaises(ServiceError):bounded_get(self.connector,'/api/v1/indexer')

    def test_monitoring_only_queues_candidate_then_normal_engine_rechecks(self):
        self.fixture_tick()
        self.assertEqual(self.jobs.summary(self.request)['state'],'retrying')
        choices=self.jobs.choices(self.job);self.assertEqual(len(choices),1)
        self.assertNotIn('http:',json.dumps(choices));self.assertNotIn(self.connector['api_key'],json.dumps(choices))
        # No automatic submission by the feed. The acquisition worker finds an
        # existing copy and cancels the need for this candidate instead.
        root=Path(self.temp.name)/'existing';root.mkdir();(root/'kept.mkv').write_bytes(b'fictional-existing')
        self.engine.config['engine']['existing_root']=str(root)
        self.engine.config['existing_inventory']={self.item['ref']:['kept.mkv']}
        with patch.object(self.engine.services,'submit') as submit,patch.object(self.engine.services,'search') as search,patch.object(self.engine,'validate_file',return_value={}) as validate:
            self.engine.process(self.db,self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.job,)).fetchone())
        self.assertFalse(submit.called);self.assertFalse(search.called)
        self.assertEqual(validate.call_count,1)
        self.assertEqual(self.jobs.summary(self.request)['state'],'available')
        self.assertEqual((root/'kept.mkv').read_bytes(),b'fictional-existing')

    def test_pause_manual_active_detached_and_wrong_identity_are_not_awakened(self):
        for state,unit,detached in [('manual',{},0),('available',{},0),('downloading',{},0),('waiting',{'manual':True},0),('waiting',{'_pickedManually':True},0),('waiting',{},1)]:
            with self.subTest(state=state,unit=unit,detached=detached):
                with self.db:self.db.execute('UPDATE acquisition_job SET state=?,unit=?,detached=? WHERE id=?',(state,json.dumps(unit),detached,self.job))
                self.fixture_tick()
                self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(self.job,)).fetchone()[0],state)
        with self.db:self.db.execute("UPDATE acquisition_job SET state='waiting',unit='{}',detached=0")
        self.engine.release_feed.checked.clear();self.engine.release_feed.cache.clear()
        self.fixture_tick(self.feed_xml(title='Example Film 1990 2160p WEB-DL'))
        self.assertEqual(self.jobs.summary(self.request)['state'],'waiting')
        for acquisition,feed in [(False,True),(True,False)]:
            self.jobs.set_enabled(acquisition);self.jobs.set_feed_enabled(feed)
            with patch('storiesonhand_web.release_feed.sources') as discover:self.engine.release_feed.tick()
            self.assertFalse(discover.called)

    def test_catalog_outage_preserves_independent_direct_checks_and_poll_interval(self):
        feed=self.engine.release_feed
        self.engine.config['_direct']=[dict(id='local1',name='Sample',type='newznab',enabled=True),
                                      dict(id='local2',name='Other',type='newznab',enabled=True)]
        with patch('storiesonhand_web.release_feed.sources',side_effect=[[],ServiceError('offline'),[]]), \
                patch('storiesonhand_web.release_feed.direct_page',side_effect=[[],ServiceError('offline'),[]]) as fetch:
            feed.tick()
            feed.tick()
            feed.last_discovery=0
            feed.tick()
            self.assertTrue(feed.discovery_failed)
            self.assertEqual(feed.cache,{-1:[]})
            self.assertEqual(feed.failed_sources,{-2})
            self.assertEqual(fetch.call_count,2)
            feed.checked[-2]-=901
            feed.last_discovery=0
            feed.tick()
            self.assertFalse(feed.discovery_failed)
            self.assertEqual(feed.failed_sources,set())
            self.assertEqual(set(feed.cache),{-1,-2})
            self.assertEqual(fetch.call_count,3)

    def test_changed_seeder_cutoff_discards_stale_candidates_without_early_poll(self):
        feed=self.engine.release_feed
        source=dict(self.source,protocol='torrent')
        with patch('storiesonhand_web.release_feed.sources',side_effect=[[source],[dict(source,minimumSeeders=20)]]), \
                patch('storiesonhand_web.release_feed.bounded_get',return_value=self.feed_xml(title='Other 2024')) as fetch:
            feed.tick()
            self.assertTrue(feed.cache[1])
            feed.last_discovery=0
            feed.tick()
            self.assertNotIn(1,feed.cache)
            fetch.assert_called_once()
            feed.checked[1]-=901
            feed.tick()
            self.assertEqual(feed.cache[1],[])

    def test_feed_discovery_outage_stays_visible_until_a_successful_refresh(self):
        feed=self.engine.release_feed
        def status():
            return json.loads(self.db.execute("SELECT value FROM engine_setting WHERE key='release-feed-status'").fetchone()[0])
        with patch('storiesonhand_web.release_feed.sources',side_effect=ServiceError('unavailable')) as discovery:
            feed.tick()
            self.assertIn('unavailable',status()['message'])
            feed.last_status=0
            feed.tick()
            discovery.assert_called_once()
            self.assertIn('unavailable',status()['message'])
            self.assertNotIn('No RSS-enabled',status()['message'])
        feed.last_discovery=feed.last_status=0
        self.fixture_tick()
        self.assertEqual(status()['failedSources'],0)
        self.assertEqual(status()['respondingSources'],1)
        self.assertIn('Monitoring',status()['message'])

    def test_failed_copy_is_not_requeued_and_cached_feeds_do_not_refetch_each_tick(self):
        self.fixture_tick();release_id=self.jobs.choices(self.job)[0]['id'];self.jobs.reject(self.job,release_id)
        self.jobs.update(self.job,state='waiting')
        with patch('storiesonhand_web.release_feed.bounded_get') as fetch:self.engine.release_feed.tick()
        self.assertFalse(fetch.called);self.assertEqual(self.jobs.summary(self.request)['state'],'waiting')

    def test_profile_and_identity_rejections_cannot_be_overridden_by_feed(self):
        for title in ['Different Film 2024 2160p WEB-DL','Example Film 1990 2160p WEB-DL','Example Film 2024 720p WEB-DL','Example Film 2024 2160p CAM']:
            self.engine.release_feed.checked.clear();self.engine.release_feed.cache.clear()
            self.fixture_tick(self.feed_xml(title=title))
            self.assertEqual(self.jobs.summary(self.request)['state'],'waiting')
        with patch('storiesonhand_core.custom_formats.evaluate',side_effect=AssertionError('Identity mismatch must stop before regex rules')):
            a=assess(self.release,dict(self.item,title='Other Film',_quality={'source':'fictional'}),{})
            self.assertFalse(a['selectable'])

    def test_connector_change_discards_authenticated_cache(self):
        self.fixture_tick();self.jobs.update(self.job,state='waiting')
        self.engine.config['indexer_connector']=dict(self.connector,url='http://new-connector.invalid:9696')
        with patch('storiesonhand_web.release_feed.sources',side_effect=ServiceError('unavailable')):self.engine.release_feed.tick()
        self.assertEqual(self.engine.release_feed.cache,{})
        self.assertEqual(self.jobs.summary(self.request)['state'],'waiting')

    def test_failed_feed_diagnostic_does_not_block_another_feeds_cached_book(self):
        item={'title':'Fictional Guide','kind':'book','authors':['Ada Example'],'language':'en',
              'ref':'openlibrary:book:OL77W','provider':'openlibrary','providerId':'OL77W','destination':'Books'}
        library=Library(self.db)
        catalog=library.catalog(kind='book',provider='openlibrary',provider_id='OL77W',title=item['title'],metadata=item)
        request=library.request(Principal(1,True),catalog)
        identity=self.jobs.enqueue(request,catalog);self.jobs.update(identity,state='waiting')
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone()
        stamp=time.time()
        release=dict(self.release,title='Fictional.Guide.Ada.Example.EPUB.English',guid='fictional-book',
                     size=1024**2,language='en',published=stamp,fetched=stamp)
        checked=self.engine.with_profile(self.db,self.engine.item(self.db,job))
        assessment=assess(release,checked,json.loads(job['unit']))
        self.assertTrue(assessment['eligible'],assessment['reasons'])
        self.assertFalse(self.db.in_transaction)

        feed=self.engine.release_feed
        feed.connector_key=hashlib.sha256((self.connector['url']+'\0'+self.connector['api_key']).encode()).digest()
        feed.last_discovery=stamp
        feed.sources=[self.source,dict(self.source,id=2,name='Fictional unavailable provider')]
        feed.checked={1:stamp,2:0};feed.cache={1:[release]}
        with patch('storiesonhand_web.release_feed.bounded_get',side_effect=ServiceError('Fictional provider unavailable')) as fetch,\
             patch.object(self.engine.services,'search') as search,patch.object(self.engine.services,'submit') as submit,\
             self.assertLogs('storiesonhand.problems',level='WARNING'):
            feed.tick()
        fetch.assert_called_once();search.assert_not_called();submit.assert_not_called()
        self.assertEqual(self.jobs.summary(request)['state'],'retrying')
        self.assertEqual(len(self.jobs.choices(identity)),1)
        self.assertEqual(self.db.execute("SELECT count(*) FROM diagnostic_problem WHERE code='feed.failed'").fetchone()[0],1)
        status=json.loads(self.db.execute("SELECT value FROM engine_setting WHERE key='release-feed-status'").fetchone()[0])
        self.assertEqual(status['failedSources'],1)
        self.assertEqual(status['respondingSources'],1)
        self.assertIn('1 of 2',status['message'])

    def test_feature_defaults_off_and_invalid_toggle_fails(self):
        with closing(sqlite3.connect(':memory:')) as db:
            Library(db);self.assertFalse(Jobs(db).feed_enabled())
        for value in [None,'true',1,{},[]]:
            with self.assertRaises(ValueError):self.jobs.set_feed_enabled(value)
        self.engine.config.update(disable_background=True,engine={'configured':True})
        with patch('storiesonhand_web.engine.threading.Thread') as thread:self.engine.start()
        self.assertFalse(thread.called)

    def test_normal_worker_submits_cached_candidate_once_without_search(self):
        self.fixture_tick()
        with patch.object(self.engine.services,'submit',return_value='sabnzbd:fictional-1') as submit,patch.object(self.engine.services,'search') as search,patch('storiesonhand_web.engine.shutil.disk_usage') as space:
            space.return_value.free=1024**4
            self.engine.process(self.db,self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.job,)).fetchone())
            self.engine.release_feed.tick()
        self.assertEqual(submit.call_count,1);self.assertFalse(search.called)
        self.assertEqual(self.jobs.summary(self.request)['state'],'downloading')

    def test_current_content_permissions_still_block_dispatch(self):
        self.fixture_tick()
        with patch.object(self.engine,'permitted',return_value=False),patch.object(self.engine.services,'submit') as submit:
            self.engine.process(self.db,self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.job,)).fetchone())
        self.assertFalse(submit.called);self.assertEqual(self.jobs.summary(self.request)['state'],'blocked')

    def test_delayed_feed_match_keeps_earliest_retry_across_ticks_and_dispatches_once(self):
        from storiesonhand_core.release_timing import save
        save(self.db,{'usenet':5,'torrent':0})
        self.fixture_tick()
        self.assertEqual(self.jobs.summary(self.request)['state'],'waiting')
        timer=self.db.execute('SELECT due,job_updated FROM acquisition_timing_wait').fetchone()
        self.assertTrue(timer[0]>time.time())
        self.fixture_tick()
        self.assertEqual(tuple(timer),tuple(self.db.execute('SELECT due,job_updated FROM acquisition_timing_wait').fetchone()))
        with patch('time.time',return_value=timer[0]+1),patch.object(self.engine.services,'submit',return_value='sabnzbd:fictional') as submit,patch.object(self.engine.services,'search') as search,patch('storiesonhand_web.storage.require_free'):
            self.engine.tick()
        self.assertEqual(self.jobs.summary(self.request)['state'],'downloading')
        submit.assert_called_once();search.assert_not_called()

    def test_pause_between_feed_fetch_and_commit_cannot_queue_work(self):
        original=assess
        def pause(*args):
            self.jobs.set_feed_enabled(False)
            return original(*args)
        with patch('storiesonhand_web.release_feed.assess',side_effect=pause):self.fixture_tick()
        self.assertEqual(self.jobs.summary(self.request)['state'],'waiting')
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_release').fetchone()[0],0)
