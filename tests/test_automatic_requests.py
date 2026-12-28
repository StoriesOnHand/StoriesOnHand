import json
from pathlib import Path
import secrets
import sqlite3
import tempfile
import time
import unittest
from unittest.mock import patch, MagicMock

from storiesonhand_core.acquisition import Jobs, assess
from storiesonhand_core.library import Library, Principal
from storiesonhand_web.engine import Engine
from storiesonhand_web.services import Services, ServiceError, SubmissionUncertain, InvalidDownload, DownloadClientUnavailable


class AutomaticRequestTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.db = sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')
        self.db.row_factory = sqlite3.Row
        self.item = {'title':'Example Film','kind':'movie','year':'2024','provider':'tmdb',
                     'providerId':'5','ref':'tmdb:movie:5','destination':'Movies',
                     'regionalReleaseDates':{'US':{'home':'2024-01-01'}}}
        library = Library(self.db)
        self.catalog = library.catalog(kind='movie',provider='tmdb',provider_id='5',title=self.item['title'],metadata=self.item)
        self.request = library.request(Principal(1,True,True),self.catalog)
        self.jobs = Jobs(self.db); self.job_id = self.jobs.enqueue(self.request,self.catalog); self.jobs.set_enabled(True)
        self.engine = Engine({'data_dir':self.temp.name,'engine':{'test_library':self.temp.name}},None)
        for number, protocol in [(1,'usenet'),(2,'usenet'),(3,'torrent'),(4,'torrent')]:
            release = {'title':'Example.Film.2024.2160p.WEB-DL.x265','protocol':protocol,'size':19*1024**3,
                       'seeders':10,'provider':'Provider','providerId':1,'guid':'copy-'+str(number),
                       'fetched':time.time(),'url':'http://connector.test:9696/1/download'}
            release['assessment'] = assess(release,self.item,{})
            self.jobs.releases(self.job_id,[release])

    def tearDown(self):
        self.db.close(); self.temp.cleanup()

    def test_pending_choice_is_not_replaced_by_another_manager_or_automatic_dispatch(self):
        self.enterContext(patch('storiesonhand_web.storage.shutil.disk_usage')).return_value.free = 1024**4
        choices=self.jobs.choices(self.job_id)
        chosen=next(r['id'] for r in choices if r['protocol']=='torrent')
        other=next(r['id'] for r in choices if r['protocol']=='usenet')
        self.engine.select(self.job_id,chosen)
        self.engine.select(self.job_id,chosen)
        with self.subTest('manager'),self.assertRaises(ValueError):
            self.engine.select(self.job_id,other)
        with patch.object(self.engine.services,'submit',return_value='sabnzbd:fixture') as submit:
            self.engine.dispatch(self.db,self.job(),other)
            submit.assert_not_called()
        self.assertEqual(self.db.execute('SELECT release_id FROM release_selection').fetchone()[0],chosen)

    def job(self):
        return self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.job_id,)).fetchone()

    def test_failed_file_automatically_uses_next_copy_without_repeating_bad_copy(self):
        self.engine.services.config['download_clients']={'sabnzbd':{'url':'http://sab.invalid'}}
        first=self.jobs.choices(self.job_id)[0]['id']
        self.jobs.update(self.job_id,state='downloading',client_id='sabnzbd:first',selected_release=first)
        with patch.object(self.engine.services,'progress',return_value={'state':'importing','progress':100,'path':'/data/downloads/file'}),patch.object(self.engine,'import_files',side_effect=InvalidDownload('Wrong book')):
            self.engine.poll(self.db,self.job())
        self.assertEqual(self.job()['state'],'retrying')
        self.assertFalse(next(r for r in self.jobs.choices(self.job_id) if r['id']==first)['assessment']['selectable'])
        with patch.object(self.engine.services,'search') as search,patch.object(self.engine.services,'submit',return_value='sabnzbd:second') as submit,patch('storiesonhand_web.engine.shutil.disk_usage') as disk:
            disk.return_value.free=1024**4
            self.engine.process(self.db,self.job())
            search.assert_not_called();submit.assert_called_once()
        self.assertEqual(self.job()['state'],'downloading')
        self.assertNotEqual(self.job()['selected_release'],first)

    def test_no_route_blocks_without_dispatch_until_matching_client_returns(self):
        clients={'sabnzbd':{'url':'http://sab.invalid'},'qbittorrent':{'url':'http://qb.invalid'}}
        for protocol,needed,other in [('usenet','sabnzbd','qbittorrent'),('torrent','qbittorrent','sabnzbd')]:
            for state in ('queued','retrying'):
                for case in ('absent','empty','mismatch'):
                    with self.subTest(protocol=protocol,state=state,case=case), \
                            patch.object(self.engine.services,'search',return_value=([],1)), \
                            patch.object(self.engine,'dispatch') as send:
                        with self.db:
                            self.db.execute("UPDATE acquisition_release SET rejected=json_extract(payload,'$.protocol')!=? WHERE job_id=?",(protocol,self.job_id))
                        config=self.engine.services.config
                        config.pop('download_clients',None)
                        if case!='absent':config['download_clients']={} if case=='empty' else {other:clients[other]}
                        self.jobs.update(self.job_id,state=state)
                        self.engine.process(self.db,self.job())
                        send.assert_not_called()
                        self.assertEqual(self.job()['state'],'blocked')
                        self.assertIn('download client',self.job()['message'])
                        self.assertIsNone(self.job()['selected_release'])
                        config['download_clients']={needed:clients[needed]}
                        self.jobs.update(self.job_id,state=state)
                        self.engine.process(self.db,self.job())
                        send.assert_called_once()
                        choice=next(r for r in self.jobs.choices(self.job_id) if r['id']==send.call_args.args[2])
                        self.assertEqual(choice['protocol'],protocol)

    def test_only_configured_protocol_can_win_automatic_retry_or_search(self):
        self.engine.services.config['download_clients']={'qbittorrent':{'url':'http://fixture.invalid'}}
        for state in ('retrying','queued'):
            with self.subTest(state=state),patch.object(self.engine.services,'search',return_value=([],1)), \
                    patch.object(self.engine,'dispatch') as send:
                self.jobs.update(self.job_id,state=state)
                self.engine.process(self.db,self.job())
                send.assert_called_once()
                choice=next(r for r in self.jobs.choices(self.job_id) if r['id']==send.call_args.args[2])
                self.assertEqual(choice['protocol'],'torrent')

    def test_uncertain_submission_never_fails_over(self):
        with patch.object(self.engine.services,'submit',side_effect=SubmissionUncertain()),patch('storiesonhand_web.engine.shutil.disk_usage') as disk:
            disk.return_value.free=1024**4
            self.engine.dispatch(self.db,self.job(),self.jobs.choices(self.job_id)[0]['id'])
        self.assertEqual(self.job()['state'],'uncertain')
        self.assertEqual(self.db.execute('SELECT sum(rejected) FROM acquisition_release').fetchone()[0],0)

    def test_unavailable_client_keeps_a_good_release_selectable_for_retry(self):
        choice=next(row['id'] for row in self.jobs.choices(self.job_id) if row['protocol']=='torrent')
        with patch.object(self.engine.services,'submit',side_effect=[
                DownloadClientUnavailable(), 'qbittorrent:gather-1']) as submit,patch('storiesonhand_web.engine.shutil.disk_usage') as disk:
            disk.return_value.free=1024**4
            self.engine.dispatch(self.db,self.job(),choice)
            current=self.job()
            self.assertEqual((current['state'],current['selected_release']),('blocked',choice))
            self.assertIn('Nothing was submitted',current['message'])
            self.assertEqual(self.db.execute('SELECT sum(rejected) FROM acquisition_release').fetchone()[0],0)
            self.engine.dispatch(self.db,current,choice,manual=True)
            self.assertEqual((self.job()['state'],self.job()['selected_release']),('downloading',choice))
            self.assertEqual(submit.call_count,2)

    def test_retry_budget_stops_after_three_confirmed_failures(self):
        choices=self.jobs.choices(self.job_id)
        for choice in choices[:3]:
            self.jobs.update(self.job_id,selected_release=choice['id'])
            self.engine.retry_failure(self.db,self.job(),'Failed copy.')
        self.assertEqual(self.job()['state'],'waiting')
        self.assertIn('six hours',self.job()['message'])

    def test_operational_import_problem_does_not_blacklist_good_release(self):
        choice=self.jobs.choices(self.job_id)[0]['id']
        self.jobs.update(self.job_id,state='downloading',client_id='sabnzbd:first',selected_release=choice)
        with patch.object(self.engine.services,'progress',return_value={'state':'importing','progress':100,'path':'/data/downloads/file'}),patch.object(self.engine,'import_files',side_effect=ServiceError('No space')):
            self.engine.poll(self.db,self.job())
        self.assertEqual(self.job()['state'],'blocked')
        self.assertEqual(self.db.execute('SELECT sum(rejected) FROM acquisition_release').fetchone()[0],0)

    def test_explicit_manual_version_does_not_silently_switch_after_failure(self):
        with self.db:self.db.execute('UPDATE acquisition_job SET unit=?',(json.dumps({'_pickedManually':True}),))
        self.jobs.update(self.job_id,selected_release=self.jobs.choices(self.job_id)[0]['id'])
        self.engine.retry_failure(self.db,self.job(),'Failed copy.')
        self.assertEqual(self.job()['state'],'manual')

    def test_protocol_preference_is_saved_and_controls_rank_without_hiding_fallback(self):
        self.assertEqual(self.jobs.choices(self.job_id)[0]['protocol'],'usenet')
        self.jobs.set_preference('torrent-first')
        self.assertEqual(Jobs(self.db).preference(),'torrent-first')
        self.assertEqual(self.jobs.choices(self.job_id)[0]['protocol'],'torrent')
        self.assertEqual(len(self.jobs.choices(self.job_id)),4)
        with self.assertRaises(ValueError):self.jobs.set_preference('anything')

    def test_failed_copy_cannot_be_forced_from_admin_picker(self):
        choice=self.jobs.choices(self.job_id)[0]['id'];self.jobs.reject(self.job_id,choice)
        with self.assertRaises(ValueError):self.engine.select(self.job_id,choice)

    def test_trusted_alias_matches_but_different_year_does_not(self):
        item=dict(self.item,aliases=['Alternate Film'])
        release={'title':'Alternate.Film.2024.2160p','size':19*1024**3,'protocol':'usenet'}
        self.assertTrue(assess(release,item,{})['eligible'])
        self.assertFalse(assess(dict(release,title='Alternate.Film.2023.2160p'),item,{})['identityMatches'])

    def test_unsupported_reading_format_cannot_be_chosen(self):
        result=assess({'title':'Jane.Author.Example.Film.MOBI','size':2_000_000,'protocol':'usenet'},dict(self.item,kind='book',authors=['Jane Author']),{})
        self.assertFalse(result['eligible']);self.assertFalse(result['selectable'])

    def test_later_book_with_same_series_label_does_not_match_first_book(self):
        item=dict(self.item,kind='book',authors=['Jane Author'])
        for number in (2,6):
            release={'title':f'Jane Author - Example Film {number:02} - Another Book EPUB','size':2_000_000,'protocol':'usenet'}
            self.assertFalse(assess(release,item,{})['identityMatches'])
        first={'title':'Jane Author - Example Film 01 - Example Film EPUB','size':2_000_000,'protocol':'usenet'}
        self.assertTrue(assess(first,item,{})['eligible'])

    def test_publication_year_is_not_mistaken_for_series_volume(self):
        item=dict(self.item,kind='book',authors=['Jane Author'])
        release={'title':'Jane Author - Example Film 2024 EPUB','size':2_000_000,'protocol':'usenet'}
        self.assertTrue(assess(release,item,{})['eligible'])

    def test_connector_fallback_uses_author_and_deduplicates_results(self):
        service=Services({'indexer_connector':{'url':'http://connector.test:9696','api_key':secrets.token_urlsafe(24)}})
        item=dict(self.item,kind='book',authors=['Jane Author'])
        row={'title':'Jane.Author.Example.Film.EPUB','size':2_000_000,'protocol':'usenet','indexerId':1,
             'guid':'one-copy','downloadUrl':'http://connector.test:9696/1/download'}
        from unittest.mock import MagicMock
        empty=MagicMock(status_code=200,content=b'[]');empty.json.return_value=[]
        found=MagicMock(status_code=200,content=b'[]');found.json.return_value=[row,row,{'size':'bad'}]
        for response in (empty,found):response.iter_content.return_value=[json.dumps(response.json.return_value).encode()]
        with patch('storiesonhand_web.services.requests.get',side_effect=[empty,found]) as remote:
            results,responded=service.search(item,{})
        self.assertEqual(responded,1);self.assertEqual(len(results),1);self.assertTrue(results[0]['assessment']['eligible'])
        self.assertIn('Jane Author',remote.call_args_list[0].kwargs['params']['query'])
        self.assertEqual(remote.call_args_list[0].kwargs['params']['categories'],7020)

    def test_successful_primary_query_does_not_make_extra_provider_requests(self):
        service=Services({'indexer_connector':{'url':'http://connector.test:9696','api_key':secrets.token_urlsafe(24)}})
        row={'title':'Example.Film.2024.2160p','size':19*1024**3,'protocol':'usenet','indexerId':1,
             'guid':'one-copy','downloadUrl':'http://connector.test:9696/1/download'}
        with patch('storiesonhand_web.services.requests.get') as remote:
            remote.return_value.status_code=200;remote.return_value.content=b'[]';remote.return_value.json.return_value=[row]
            remote.return_value.iter_content.return_value=[json.dumps(remote.return_value.json.return_value).encode()]
            results,_=service.search(self.item,{})
        self.assertEqual(remote.call_count,1);self.assertTrue(results[0]['assessment']['eligible'])
        self.assertIn('2024',remote.call_args.kwargs['params']['query'])

    def test_reading_mirrors_choose_fullest_source_and_deduplicate_chapters(self):
        service=Services({'services':{'suwayomi':{'url':'http://reading.test'}},'illustrated_sources':['one','two']})
        def call(method,url,**options):
            result=MagicMock()
            result.json.return_value={'mangaList':[{'id':1 if '/one/' in url else 2,'title':'Example Film'}]}
            return result
        def chapters(query,variables):
            if 'fetchSourceManga' in query:return {'fetchSourceManga':{'mangas':[{'id':1 if variables['source']=='one' else 2,'title':'Example Film'}]}}
            count=2 if variables['id']==1 else 3
            rows=[{'id':variables['id']*10+n,'name':str(n),'chapterNumber':n,'isDownloaded':False} for n in range(1,count+1)]
            return {'fetchChapters':{'chapters':rows+[rows[-1]]}}
        with patch.object(service,'call',side_effect=call),patch.object(service,'illustrated_graphql',side_effect=chapters):
            result=service.illustrated_chapters(dict(self.item,kind='manga'))
        self.assertEqual(len(result),3);self.assertEqual(result[0]['_mangaId'],2)

    def test_pinned_reading_source_is_reused_without_searching_mirrors(self):
        service=Services({'services':{'suwayomi':{'url':'http://reading.test'}},'illustrated_sources':['one','two']})
        with patch.object(service,'call') as search,patch.object(service,'illustrated_graphql',return_value={'fetchChapters':{'chapters':[{'id':1,'name':'One','chapterNumber':1}]}}) as chapters:
            result=service.illustrated_chapters(dict(self.item,kind='manga',_sourceMangaId=42))
        search.assert_not_called();self.assertEqual(chapters.call_args.args[1]['id'],42);self.assertEqual(len(result),1)

    def test_missing_chapter_source_cannot_fulfill_a_series_with_one_file(self):
        with self.db:self.db.execute('UPDATE catalog SET metadata=? WHERE id=?',(json.dumps(dict(self.item,kind='manga')),self.catalog))
        with patch.object(self.engine.services,'search') as search,patch.object(self.engine.services,'submit') as submit:
            self.engine.process(self.db,self.job());search.assert_not_called();submit.assert_not_called()
        self.assertEqual(self.job()['state'],'waiting');self.assertIn('not marked complete',self.job()['message'])
        with self.assertRaises(ValueError):self.engine.dispatch(self.db,self.job(),self.jobs.choices(self.job_id)[0]['id'],manual=True)
