"""Synthetic video cases through authenticated API and acquisition boundaries."""
import json
import time
import unittest
from unittest.mock import patch

import test_worker_concurrency as fixture
from storiesonhand_core.acquisition import assess


class VideoEvidence(unittest.TestCase):
    setUp = fixture.WorkerConcurrencyTests.setUp
    finish = fixture.WorkerConcurrencyTests.finish

    def test_queue_identifies_each_transfer_without_exposing_client_receipts(self):
        self.jobs.update(self.identity, state='downloading', client_id='sabnzbd:private', progress=41)
        for url in ('/api/requests', '/api/requests/shared'):
            row = self.client.get(url, base_url=self.url).json['items'][0]
            self.assertEqual(row['transfers'], [dict(jobId=self.identity, label='Download', percent=41,
                                                     secondsLeft=None)])

    post = fixture.WorkerConcurrencyTests.post

    def test_restore_missing_video_rechecks_file_after_client_lookup(self):
        self.config['engine']['configured'] = True
        path = self.root / 'testing' / 'fiction.mkv'
        self.jobs.releases(self.identity, [dict(self.release_data, assessment=assess(self.release_data, self.item, {}))])
        release = self.db.execute('SELECT id FROM acquisition_release WHERE job_id=?', (self.identity,)).fetchone()[0]
        self.jobs.update(self.identity, state='available', imported=json.dumps({'files':[path.name]}),
                         selected_release=release, client_id='sabnzbd:fixture')
        url = f'/api/requests/{self.request}/retry-import'
        def completed(*args):
            path.write_bytes(b'restored while checking')
            return dict(state='importing', path='fixture')
        with patch.object(self.engine, 'download_progress', side_effect=completed) as lookup:
            self.assertEqual(self.post(url, {}).status_code, 400)
            lookup.assert_called_once()
            self.assertEqual(self.client.get('/api/requests', base_url=self.url).json['items'][0]['state'], 'available')
            self.assertEqual(self.post(url, {}).status_code, 400)
            lookup.assert_called_once()
        path.unlink()
        with patch.object(self.engine, 'download_progress', return_value=dict(state='importing', path='fixture')):
            self.assertEqual(self.post(url, {}).status_code, 200)
            self.assertEqual(self.post(url, {}).status_code, 400)
        self.assertEqual(self.client.get('/api/requests', base_url=self.url).json['items'][0]['state'], 'importing')

    def test_stale_retry_cannot_import_for_replacement_request(self):
        self.config['engine']['configured'] = True
        row = self.client.get('/api/requests', base_url=self.url).json['items'][0]
        url = f'/api/requests/{self.request}'
        token = {'mineCreatedAt':row['created_at']}
        self.assertEqual(self.client.delete(url, base_url=self.url, json=token,
                                            headers={'X-CSRF-Token':'fictional-csrf'}).status_code, 200)
        replacement = self.library.request(fixture.Principal(1, True, True), self.catalog)
        self.assertEqual(replacement, self.request)
        job = self.jobs.enqueue(replacement, self.catalog)
        self.jobs.update(job, state='blocked', client_id='sabnzbd:fixture')
        with patch.object(self.engine, 'download_progress', return_value=dict(state='importing', path='fixture')) as lookup:
            self.assertEqual(self.post(url+'/retry-import', token).status_code, 409)
            lookup.assert_not_called()

    def test_stale_personal_removal_cannot_delete_reused_request_id(self):
        url = f'/api/requests/{self.request}'
        row = self.client.get('/api/requests', base_url=self.url).json['items'][0]
        def remove():
            return self.client.delete(url, base_url=self.url, json={'mineCreatedAt':row['created_at']},
                                      headers={'X-CSRF-Token':'fictional-csrf'})
        self.assertEqual(remove().status_code, 200)
        replacement = self.library.request(fixture.Principal(1, True, True), self.other)
        self.assertEqual(replacement, self.request)
        job = self.jobs.enqueue(replacement, self.other)
        self.assertEqual(remove().status_code, 409)
        self.assertEqual(self.db.execute('SELECT job_id FROM job_subscription WHERE request_id=?',
                                         (replacement,)).fetchone()[0], job)

    def test_cancelling_last_request_keeps_video_visible_only_while_present(self):
        path = self.root / 'testing' / 'retained.mkv'
        path.write_bytes(b'fixture')
        self.jobs.update(self.identity, state='available', imported=json.dumps({'files':[path.name]}))
        response = self.client.delete(f'/api/requests/{self.request}', base_url=self.url, json={},
                                      headers={'X-CSRF-Token':'fictional-csrf'})
        self.assertEqual(response.status_code, 200)
        for present in (True, False):
            if not present:
                path.unlink()
            detail = self.client.get(f'/api/catalog/{self.catalog}', base_url=self.url).json
            self.assertFalse(detail['requested'])
            self.assertIs(detail['item']['inLibrary'], present)

    def test_library_rechecks_files(self):
        path = self.root / 'testing' / 'fiction.mkv'
        path.write_bytes(b'fixture')
        self.jobs.update(self.identity, state='available', imported=json.dumps({'files':[path.name]}))
        for expected in (True, False):
            if not expected:
                path.unlink()
            for url in ('/api/library?page=1', f'/api/catalog/{self.catalog}'):
                response = self.client.get(url, base_url=self.url).json
                card = response['item'] if 'item' in response else response['items'][0]
                self.assertIs(card['inLibrary'], expected, url)
            for url in ('/api/requests', '/api/requests/shared', '/api/library', f'/api/catalog/{self.catalog}'):
                response = self.client.get(url, base_url=self.url).json
                summary = response['requestSummary'] if 'item' in response else response['items'][0]
                self.assertEqual(summary['ready'], int(expected), url)
                self.assertEqual(summary['state'], 'available' if expected else 'missing', url)
            self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',
                                             (self.identity,)).fetchone()[0], 'available')

    def test_einstein_remake_and_longer_title_are_not_the_requested_show(self):
        show = dict(kind='tv', title='Einstein', year='2027', aliases=['Professor X'])
        unit = dict(season=1, episode=1)
        for title, expected in [('Einstein.2017',False), ('Little.Einstein',False),
                                ('Einstein.Files',False), ('Einstein.2027',True),
                                ('Professor.X.2027',True), ('Einstein',True)]:
            with self.subTest(title=title):
                release = dict(self.release_data, title=title+'.S01E01.1080p.WEB-DL')
                self.assertIs(assess(release, show, unit)['identityMatches'], expected)

    def test_dune_cinema_is_not_a_regional_home_release(self):
        movie = dict(self.item, title='Dune: Part Three', sourceKind='movie',
                     regionalReleaseDates={'US':{'cinema':'2020-01-01'},'GB':{'home':'2020-01-01'}},
                     releaseDatesCheckedAt=time.time())
        self.library.catalog(kind='movie',provider='tmdb',provider_id='1',title=movie['title'],metadata=movie)
        # A sparse discovery refresh must not erase the verified dates.
        self.library.catalog(kind='movie',provider='tmdb',provider_id='1',title=movie['title'],
                             metadata={k:v for k,v in movie.items() if k not in ('regionalReleaseDates','releaseDatesCheckedAt')})
        with patch.object(self.engine.services,'search',return_value=([],1)) as lookup:
            self.engine.tick()
            lookup.assert_not_called()
        card = self.client.get(f'/api/catalog/{self.catalog}', base_url=self.url).json['item']
        self.assertEqual(card['regionalReleaseDates'],movie['regionalReleaseDates'])
        self.assertIn('confirmed digital or physical release date in US',card['release']['message'])

    def test_scheduled_movie_uses_newest_regional_evidence(self):
        self.enterContext(patch('storiesonhand_web.storage.shutil.disk_usage')).return_value.free = 1024**4
        now = time.time()
        movie = dict(self.item, title='Dune: Part Three', sourceKind='movie', releaseYears=['2024'],
                     regionalReleaseDates={'US': {'cinema': '2024-01-01'}, 'GB': {'home': '2024-02-01'}},
                     releaseDatesCheckedAt=now)
        home = {'US': {'home': '2024-03-01'}}
        def save(item):
            self.library.catalog(kind='movie', provider='tmdb', provider_id='1', title=item['title'], metadata=item)
        save(movie)
        # A delayed detail response must not undo a more recent correction.
        save(dict(movie, regionalReleaseDates=home, releaseDatesCheckedAt=now - 60))
        def search(item, unit):
            release = dict(self.release_data, fetched=time.time(), title='Dune.Part.Three.2024.1080p.WEB-DL')
            return [dict(release, assessment=assess(release, item, unit))], 1
        with patch.object(self.engine.services, 'search', side_effect=search) as lookup, \
                patch.object(self.engine.services, 'submit', return_value='sabnzbd:fixture') as submit:
            self.engine.tick()
            lookup.assert_not_called()
            submit.assert_not_called()
            row = self.db.execute('SELECT state,message FROM acquisition_job WHERE id=?', (self.identity,)).fetchone()
            self.assertEqual(row['state'], 'waiting')
            self.assertIn('in US', row['message'])
            self.engine.tick()
            lookup.assert_not_called()
            # Advance the scheduler and provider cache past their six-hour interval.
            with self.db:
                self.db.execute("UPDATE acquisition_job SET updated='2000-01-01' WHERE id=?", (self.identity,))
            with patch('time.time', return_value=now + 22000), patch.object(
                    self.engine.catalog, 'details', return_value=dict(
                        movie, regionalReleaseDates=home, releaseDatesCheckedAt=now + 22000)):
                self.engine.tick()
            lookup.assert_called_once()
            submit.assert_called_once()
            self.assertEqual(lookup.call_args.args[0]['regionalReleaseDates'], home)

    def test_correction_during_worker_refresh_keeps_movie_on_hold(self):
        now = time.time()
        def delayed(item):
            corrected = dict(self.item, regionalReleaseDates={'US': {'cinema': '2024-01-01'}},
                             releaseDatesCheckedAt=now)
            self.library.catalog(kind='movie', provider='tmdb', provider_id='1',
                                 title=item['title'], metadata=corrected)
            return dict(item, releaseDatesCheckedAt=now - 1)
        with patch.object(self.engine.catalog, 'details', side_effect=delayed), \
                patch.object(self.engine.services, 'search', return_value=([], 1)) as lookup:
            self.engine.tick()
            lookup.assert_not_called()

    def test_cached_details_do_not_extend_release_freshness(self):
        from storiesonhand_web.catalog import Catalog
        catalog = Catalog({})
        item = dict(self.item, sourceKind='movie')
        with patch.object(catalog, 'tmdb', return_value={'release_date': '2024-01-01'}) as remote:
            with patch('time.time', return_value=100):
                first = catalog.details(item)
            with patch('time.time', return_value=500):
                again = catalog.details(item)
        remote.assert_called_once()
        self.assertEqual(first['releaseDatesCheckedAt'], 100)
        self.assertEqual(again['releaseDatesCheckedAt'], 100)

    def test_sidecar_empty_recycled_or_removed_video_is_not_ownership(self):
        for name, content in [('fixture.srt',b'caption'),('empty.mp4',b''),
                              ('.storiesonhand-recycle/old.mkv',b'ignored')]:
            with self.subTest(name=name):
                path = self.root / 'testing' / name
                path.parent.mkdir(exist_ok=True)
                path.write_bytes(content)
                self.jobs.update(self.identity, state='available', imported=json.dumps({'files':[name]}))
                self.assertFalse(self.client.get('/api/library',base_url=self.url).json['items'][0]['inLibrary'])

    def test_staged_einstein_episode_matches_all_views_by_id(self):
        show = dict(kind='tv', provider='tmdb', providerId='42', ref='tmdb:tv:42', title='Einstein',
                    destination='TV Shows', seasonList=[dict(number=1, episodeCount=2)])
        identity = self.library.catalog(kind='tv',provider='tmdb',provider_id='42',title='Einstein',metadata=show)
        base = f'/api/catalog/{identity}'
        root = self.root/'testing'
        self.config['engine']['existing_root']=str(root)
        self.config['existing_inventory']={'tmdb:tv:42:s01e01':['episode.mkv'],'tmdb:tv:84:s01e02':['episode.mkv']}
        episode = root/'episode.mkv'
        episode.write_bytes(b'fixture')
        page = dict(season_number=1,episodes=[dict(season_number=1,episode_number=n) for n in (1,2)])
        with patch.object(self.engine.catalog,'tmdb',create=True,return_value=page):
            for present in (True,False):
                if not present:
                    episode.unlink()
                self.assertIs(self.client.get(base,base_url=self.url).json['item']['inLibrary'],present)
                rows=self.client.get(base+'/episodes?season=1',base_url=self.url).json['items']
                self.assertEqual([e['inLibrary'] for e in rows],[present,False])
                seasons=self.client.get(base+'/seasons',base_url=self.url).json['items']
                self.assertEqual(seasons[0]['availableEpisodes'],int(present))
