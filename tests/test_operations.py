"""Wanted, Cutoff Unmet, Calendar and backups. Fictional accounts and temporary data only."""
from contextlib import closing
from datetime import date, timedelta
from pathlib import Path
from unittest.mock import patch
import json, secrets, sqlite3, tarfile, tempfile, time, unittest

from werkzeug.security import generate_password_hash

from storiesonhand_core.acquisition import Jobs
from storiesonhand_web.app import create_app
from test_web import FakeCatalog, FakeMedia

BASE = 'https://gather.test'
TODAY = date.today()


class Catalog(FakeCatalog):
    def __init__(self):
        super().__init__()
        self.show = {'kind': 'tv', 'provider': 'tmdb', 'providerId': '77', 'title': 'Fictional Station', 'ref': 'tmdb:tv:77', 'destination': 'TV Shows'}
        self.movie = {'kind': 'movie', 'provider': 'tmdb', 'providerId': '88', 'title': 'Fictional Harbor', 'ref': 'tmdb:movie:88', 'destination': 'Movies', 'year': 2026}

    def search(self, query, kind, allow_mature=False):
        return {'items': [self.show, self.movie, self.item], 'providers': []}

    def tmdb(self, path, **params):
        day = lambda offset: (TODAY + timedelta(days=offset)).isoformat()
        if path == 'tv/77':return {'last_episode_to_air': {'season_number': 1}, 'next_episode_to_air': {'season_number': 1}}
        if path == 'tv/77/season/1':return {'episodes': [{'season_number': 1, 'episode_number': n, 'air_date': day(offset), 'name': f'Part {n}'}
                                                          for n, offset in ((1, -3), (2, -1), (3, 4), (4, 90))]}
        if path == 'movie/88':return {'release_date': day(2)}
        return {}


class OperationsTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(); self.addCleanup(self.temp.cleanup)
        password = secrets.token_urlsafe(16)
        self.config = {'data_dir': self.temp.name, 'disable_background': True, 'public_url': BASE, 'session_secret': secrets.token_urlsafe(40), 'engine': {'configured': True},
                       'owner': {'username': 'owner', 'password_hash': generate_password_hash(password, method='pbkdf2:sha256:1000')}}
        self.app = create_app(self.config, catalog=Catalog(), media_auth=FakeMedia())
        self.owner = self.app.test_client(); csrf = self.owner.get('/api/session', base_url=BASE).json['csrf']
        self.owner_csrf = self.owner.post('/api/login', json={'username': 'owner', 'password': password}, base_url=BASE, headers={'X-CSRF-Token': csrf}).json['csrf']
        self.member = self.app.test_client(); csrf = self.member.get('/api/session', base_url=BASE).json['csrf']
        self.member_csrf = self.member.post('/api/auth/media/emby', json={'username': 'Member', 'password': 'x'}, base_url=BASE, headers={'X-CSRF-Token': csrf}).json['csrf']
        items = self.owner.get('/api/search?q=fictional', base_url=BASE).json['items']
        self.ids = {item['kind']: item['catalogId'] for item in items}
        self.requests = {kind: self.post('/api/requests', {'catalogId': identity}).json['id'] for kind, identity in self.ids.items()}
        self.db = sqlite3.connect(Path(self.temp.name) / 'gather.sqlite3'); self.db.row_factory = sqlite3.Row; self.addCleanup(self.db.close)

    def test_session_preferences_are_opt_in_and_scoped(self):
        path='/api/session?include=preferences'
        self.assertNotIn('preferences',self.app.test_client().get(path,base_url=BASE).json)
        for client in (self.owner,self.member):
            self.assertNotIn('preferences',client.get('/api/session',base_url=BASE).json)
            self.assertEqual(client.get(path,base_url=BASE).json['preferences'],
                             client.get('/api/preferences',base_url=BASE).json)

    def test_request_labels_read_naming_once_per_nonempty_response(self):
        from storiesonhand_web.library_delivery import LibraryDelivery
        with patch('storiesonhand_web.app.LibraryDelivery', wraps=LibraryDelivery) as labels:
            for path in ('/api/requests?page=1', '/api/requests/shared?page=1'):
                labels.reset_mock()
                result=self.owner.get(path,base_url=BASE)
                self.assertEqual(result.status_code,200)
                self.assertGreater(len(result.json['items']),1)
                labels.assert_called_once()

    def post(self, path, body, client=None):
        client = client or self.owner
        return client.post(path, json=body, base_url=BASE, headers={'X-CSRF-Token': self.owner_csrf if client is self.owner else self.member_csrf})

    def test_pending_badge_only_includes_visible_approvals(self):
        with self.db:
            self.db.execute("INSERT OR REPLACE INTO request_approval(request_id,state) VALUES(?,'pending')",(self.requests['movie'],))
        url='/api/requests?page=1&scope=all&status=pending'
        self.assertEqual([r['id'] for r in self.owner.get(url,base_url=BASE).json['items']],[self.requests['movie']])
        self.assertEqual(self.member.get(url,base_url=BASE).json['items'],[])

    def test_transfer_pages_keep_scope_and_skip_detached_jobs(self):
        job=self.job('movie','title','downloading')
        for state in ('downloading','importing'):
            with self.db:self.db.execute('UPDATE acquisition_job SET state=? WHERE id=?',(state,job))
            url='/api/requests?page=1&scope=all&status='+state
            self.assertEqual([r['id'] for r in self.owner.get(url,base_url=BASE).json['items']],[self.requests['movie']])
            self.assertEqual(self.member.get(url,base_url=BASE).json['items'],[])
        with self.db:self.db.execute('UPDATE acquisition_job SET detached=1 WHERE id=?',(job,))
        self.assertEqual(self.owner.get(url,base_url=BASE).json['items'],[])

    def job(self, kind, unit_key, state, **extra):
        if unit_key == 'title':identity = Jobs(self.db).enqueue(self.requests[kind], self.ids[kind])
        else:
            identity = self.db.execute("INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,updated) VALUES(?,?,?,'{}',datetime('now'))", (self.requests[kind], self.ids[kind], unit_key)).lastrowid
        self.db.execute('INSERT OR IGNORE INTO job_subscription VALUES(?,?)', (self.requests[kind], identity))
        self.db.execute('UPDATE acquisition_job SET state=?,message=? WHERE id=?', (state, extra.get('message', ''), identity)); self.db.commit()
        return identity

    def test_fast_transfer_view_filters_permissions_and_hides_client_identifiers(self):
        url='/api/requests/transfers?scope=all'
        self.assertEqual(self.owner.get(url,base_url=BASE).json['items'],[])
        job=self.job('movie','title','downloading')
        Jobs(self.db).update(job,state='downloading',progress=36,client_id='sabnzbd:private',eta_seconds=78)
        result=self.owner.get(url,base_url=BASE)
        transfer=result.json['items'][0]['transfers'][0]
        self.assertEqual(transfer['percent'],36)
        self.assertEqual(transfer['client'],'SABnzbd')
        self.assertIn(transfer['secondsLeft'],range(75,79))
        self.assertNotIn('private',result.text)
        self.assertEqual(self.member.get(url,base_url=BASE).json['items'],[])
        with self.db:self.db.execute('UPDATE acquisition_job SET detached=1 WHERE id=?',(job,))
        self.assertEqual(self.owner.get(url,base_url=BASE).json['items'],[])

    def test_video_queue_rotates_across_requests_before_draining_series(self):
        engine = self.app.extensions['engine']
        engine.config['_video_only'] = True
        Jobs(self.db).set_enabled(True)
        first = self.job('tv', 's01e01', 'queued')
        second = self.job('tv', 's01e02', 'queued')
        for n in range(3, 175):
            self.job('tv', f's01e{n:02}', 'queued')
        with patch.object(engine, 'process') as process:
            engine.tick()
            self.assertEqual(process.call_args.args[1]['id'], first)
            with self.db:
                self.db.execute("UPDATE acquisition_job SET state='manual' WHERE id=?", (first,))
            movie = self.job('movie', 'title', 'queued')
            engine.tick()
            self.assertEqual(process.call_args.args[1]['id'], movie)
            # Even a job that remains queued must give the series its next turn.
            engine.tick()
            self.assertEqual(process.call_args.args[1]['id'], second)

    def test_video_older_episode_beats_newly_eligible_retry(self):
        engine = self.app.extensions['engine']
        engine.config['_video_only'] = True
        Jobs(self.db).set_enabled(True)
        retry = self.job('tv', 's01e01', 'waiting')
        unseen = self.job('tv', 's01e02', 'queued')
        held = self.job('tv', 's01e03', 'waiting')
        with self.db:
            self.db.execute("UPDATE acquisition_job SET updated='2026-01-02T00:00:00+00:00' WHERE id=?", (retry,))
            self.db.execute("UPDATE acquisition_job SET updated='2026-01-01T00:00:00+00:00' WHERE id=?", (unseen,))
            self.db.execute("UPDATE acquisition_job SET updated='2099-01-01T00:00:00+00:00' WHERE id=?", (held,))
        with patch.object(engine, 'enqueue_saved_requests'),patch.object(engine, 'process') as process:
            engine.tick()
            self.assertEqual(process.call_args.args[1]['id'], unseen)
            with self.db:
                self.db.execute("UPDATE acquisition_job SET state='manual' WHERE id=?", (unseen,))
            engine.tick()
            self.assertEqual(process.call_args.args[1]['id'], retry)
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(held,)).fetchone()[0],'waiting')

    def test_system_separates_detached_history_from_queue(self):
        old = self.job('movie', 'title', 'waiting')
        with self.db:
            self.db.execute('UPDATE acquisition_job SET detached=1 WHERE id=?',(old,))
        self.job('tv','s01e01','waiting')
        self.job('tv','s01e02','queued')
        self.job('tv','s01e03','searching')
        info = self.owner.get('/api/admin/video-system',base_url=BASE).json
        self.assertEqual(info['queueCounts'],dict(waiting=1,queued=1,searching=1,detached=1))

    def test_manual_series_preparation_does_not_wait_for_download_slots(self):
        engine=self.app.extensions['engine']
        Jobs(self.db).set_enabled(True)
        self.job('tv','s01e01','downloading')
        self.job('tv','s01e02','downloading')
        self.job('movie','title','queued')
        manual=self.job('tv','title','queued')
        with self.db:
            self.db.execute('UPDATE acquisition_job SET unit=? WHERE id=?',(json.dumps({'manual':True}),manual))
        with patch.object(engine,'poll'),patch.object(engine,'process') as process:
            engine.tick()
            self.assertEqual(process.call_args.args[1]['id'],manual)
            with self.db:
                self.db.execute("UPDATE acquisition_job SET state='expanded' WHERE id=?",(manual,))
            process.reset_mock()
            engine.tick()
            process.assert_not_called()

    def test_transfer_polls_rotate_and_do_not_trigger_search(self):
        engine=self.app.extensions['engine']
        ids=[self.job('tv',f's01e{n:02}','downloading') for n in range(1,7)]
        seen=[]
        def observe(db,row):
            seen.append(row['id'])
            if row['id']==ids[2]:
                with db:db.execute("UPDATE acquisition_job SET state='available' WHERE id=?",(row['id'],))
        with patch.object(engine,'poll',side_effect=observe),patch.object(engine,'process') as search:
            engine.tick(transfers_only=True)
            self.assertTrue(engine._freed_slot)
            engine.tick(transfers_only=True)
            self.assertEqual(seen[:6],ids)
            search.assert_not_called()

    def test_missing_lists_unfinished_jobs_only_and_needs_view_permission(self):
        waiting = self.job('movie', 'title', 'waiting', message='No matching copy found yet.')
        self.job('tv', 's01e01', 'available'); self.job('tv', 's01e02', 'monitoring'); failed = self.job('tv', 's01e03', 'failed')
        result = self.owner.get('/api/wanted/missing', base_url=BASE).json
        self.assertEqual({row['jobId'] for row in result['items']}, {waiting, failed})
        self.assertEqual(next(row for row in result['items'] if row['jobId'] == failed)['unit'], 'S01E03')
        self.assertEqual(self.owner.get('/api/wanted/missing?kind=movie', base_url=BASE).json['total'], 1)
        self.assertEqual(self.member.get('/api/wanted/missing', base_url=BASE).status_code, 403)

    def test_wanted_removal_blocks_packs_and_survives_library_refresh(self):
        from storiesonhand_web import video_guard
        child=self.job('tv','s01e03','waiting')
        with self.db:
            self.db.execute("UPDATE acquisition_job SET unit=? WHERE id=?",(json.dumps(dict(season=1,episode=3)),child))
        pack=dict(self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(child,)).fetchone())
        pack.update(id=999,unit_key='season-pack:1',unit=json.dumps(dict(_pack=[dict(season=1,episode=3)])))
        payload=dict(jobIds=[child],tab='missing',removed=True)
        self.assertEqual(self.post('/api/wanted/removal',payload).status_code,200)
        self.assertTrue(video_guard.removed(self.db,pack))
        with self.db:
            self.db.execute("UPDATE acquisition_job SET state='available' WHERE id=?",(child,))
        self.assertEqual(self.owner.get('/api/wanted/missing?removed=1',base_url=BASE).json['total'],1)
        self.assertEqual(self.post('/api/wanted/removal',dict(payload,removed=False)).status_code,200)
        self.assertFalse(video_guard.removed(self.db,pack))
        self.assertEqual(self.post('/api/wanted/removal',dict(payload,tab='cutoff')).status_code,200)
        self.assertEqual(self.owner.get('/api/wanted/cutoff?removed=1',base_url=BASE).json['total'],1)

    def test_wanted_bulk_remove_and_restore(self):
        first=self.job('movie','title','waiting')
        second=self.job('tv','s01e03','failed')
        body=dict(jobIds=[first,second],tab='missing',removed=True)
        post=lambda **kw:self.post('/api/wanted/removal',dict(body,**kw))
        listing=lambda suffix='':self.owner.get('/api/wanted/missing'+suffix,base_url=BASE).json['total']
        self.assertEqual(self.post('/api/wanted/removal',body,self.member).status_code,403)
        for ids in ([],[True],[first,first],[first,999999],list(range(1,502))):
            self.assertEqual(post(jobIds=ids).status_code,400)
        self.assertEqual(listing(),2)
        self.assertEqual(post().json['count'],2)
        self.assertEqual(listing(),0)
        self.assertEqual(listing('?removed=1'),2)
        from storiesonhand_web import video_guard
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(first,)).fetchone()
        self.assertTrue(video_guard.removed(self.db,job))
        self.assertTrue(video_guard.feed_waiting(self.db,job,{},{}))
        with self.assertRaisesRegex(video_guard.ServiceError,'Restore'):
            video_guard.reserve(self.db,job,{},'search')
        Jobs(self.db).set_enabled(True)
        self.assertEqual(self.post('/api/wanted/search', {'all': True}).json['count'],0)
        self.assertEqual(post(jobIds=[second],removed=False).json['count'],1)
        self.assertEqual(listing(),1)
        self.assertEqual(listing('?removed=1'),1)
        self.assertEqual(post(removed=False).status_code,200)
        self.assertFalse(video_guard.removed(self.db,job))
        self.assertEqual(listing(),2)
        self.assertEqual(dict(self.db.execute('SELECT id,state FROM acquisition_job')),{first:'waiting',second:'failed'})

    def test_search_requeues_searchable_jobs_but_keeps_manual_holds(self):
        waiting = self.job('movie', 'title', 'waiting'); manual = self.job('tv', 's01e01', 'manual')
        self.assertEqual(self.post('/api/wanted/search', {'all': True}).status_code, 400)  # downloads paused
        Jobs(self.db).set_enabled(True)
        self.assertEqual(self.post('/api/wanted/search', {}).status_code, 400)  # must choose items or all
        self.assertEqual(self.post('/api/wanted/search', {'all': True}, self.member).status_code, 403)
        self.assertEqual(self.post('/api/wanted/search', {'all': True}).json['count'], 1)
        states = dict(self.db.execute('SELECT id,state FROM acquisition_job').fetchall())
        self.assertEqual(states[waiting], 'queued'); self.assertEqual(states[manual], 'manual')

    def test_cutoff_reader_while_another_connection_writes(self):
        from storiesonhand_web.operations import Wanted
        from storiesonhand_core.library import Principal
        from storiesonhand_core.profiles import Profiles
        Profiles(self.db)
        identity = self.job('movie', 'title', 'available')
        payload = dict(title='Fictional.Harbor.2026.720p.WEB-DL',protocol='usenet',provider='x',guid='g',size=2*1024**3,fetched=time.time())
        with self.db:
            release = self.db.execute('INSERT INTO acquisition_release(job_id,fingerprint,payload) VALUES(?,?,?)',
                                      (identity,'fictional',json.dumps(payload))).lastrowid
            self.db.execute('UPDATE acquisition_job SET selected_release=?,imported=? WHERE id=?',
                            (release,json.dumps({'files':['Movies/x.mkv']}),identity))
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3',timeout=0)) as reader:
            reader.row_factory = sqlite3.Row
            reader.execute('PRAGMA query_only=ON')
            with self.db, patch('storiesonhand_core.quality_policy.can_improve',return_value=True):
                self.db.execute('BEGIN IMMEDIATE')
                result = Wanted(self.app.extensions['engine']).cutoff(reader, Principal(1,is_admin=True))
                self.assertEqual(result['total'],1)
                self.assertEqual(reader.total_changes,0)

    def test_cutoff_lists_only_copies_the_profile_would_upgrade(self):
        identity = self.job('movie', 'title', 'available')
        release = self.db.execute("INSERT INTO acquisition_release(job_id,fingerprint,payload) VALUES(?,?,?)",
                                  (identity, 'fictional', json.dumps({'title': 'Fictional.Harbor.2026.720p.WEB-DL', 'protocol': 'usenet', 'provider': 'x', 'guid': 'g', 'size': 2 * 1024**3, 'fetched': time.time()}))).lastrowid
        self.db.execute('UPDATE acquisition_job SET selected_release=?,imported=? WHERE id=?', (release, json.dumps({'files': ['Movies/x.mkv']}), identity)); self.db.commit()
        self.assertEqual(self.owner.get('/api/wanted/cutoff', base_url=BASE).json['total'], 0)  # default profiles do not upgrade
        with patch('storiesonhand_core.quality_policy.can_improve', return_value=True):
            rows = self.owner.get('/api/wanted/cutoff', base_url=BASE).json['items']
            path='/api/wanted/cutoff?catalog_id='
            self.assertEqual(self.owner.get(path+str(self.ids['movie']),base_url=BASE).json['items'], rows)
            self.assertEqual(self.owner.get(path+str(self.ids['tv']),base_url=BASE).json['total'],0)
            for invalid in ('', '0','-1','none',str(2**63)):
                self.assertEqual(self.owner.get(path+invalid,base_url=BASE).status_code,400)
        self.assertEqual([row['jobId'] for row in rows], [identity])
        self.assertEqual(self.post('/api/wanted/search', {'jobIds': [identity], 'upgrades': True}).json['count'], 1)
        self.assertEqual(self.db.execute('SELECT next_check FROM acquisition_upgrade WHERE job_id=?', (identity,)).fetchone()[0], 0)

    def test_upgrade_results_include_older_titles_beyond_two_thousand_newer_rows(self):
        old = self.job('movie','title','available')
        payload = json.dumps(dict(title='Fictional.Harbor.2026.720p.WEB-DL',protocol='usenet',
                                  provider='x',guid='g',size=2*1024**3,fetched=time.time()))
        with self.db:
            self.db.executemany('''INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,state,updated)
                 VALUES(?,?,?,'{}','available','2099-01-01')''',
                 ((self.requests['tv'],self.ids['tv'],f's01e{n:02}') for n in range(1,2001)))
            self.db.execute('''INSERT INTO acquisition_release(job_id,fingerprint,payload)
                SELECT id,'fixture-'||id,? FROM acquisition_job WHERE state='available' ''',(payload,))
            self.db.execute('''UPDATE acquisition_job SET selected_release=(
                SELECT id FROM acquisition_release WHERE job_id=acquisition_job.id)
                WHERE state='available' ''')
            self.db.execute("UPDATE acquisition_job SET imported=? WHERE id=?",(json.dumps({'files':['fixture.mkv']}),old))
        with patch('storiesonhand_core.quality_policy.can_improve',return_value=True):
            data=self.owner.get('/api/wanted/cutoff',base_url=BASE).json
        self.assertEqual(data['total'],1)
        self.assertEqual(data['items'][0]['jobId'],old)

    def test_calendar_pages_and_private_scope(self):
        from unittest.mock import patch
        with patch('storiesonhand_web.operations.Calendar.PAGE_SIZE', 1):
            url = f'/api/calendar?start={TODAY.isoformat()}&days=14&scope=all&page='
            first, second = [self.owner.get(url+str(i), base_url=BASE).json for i in (1,2)]
            self.assertTrue(first['hasMore'])
            self.assertFalse(second['hasMore'])
            self.assertEqual({e['kind'] for e in first['items']+second['items']}, {'movie','tv'})
            member = self.member.get(url+'1', base_url=BASE).json
            self.assertEqual(member['items'], [])
            self.assertFalse(member['hasMore'])
            self.assertEqual(self.owner.get(url+'0', base_url=BASE).status_code, 400)

    def test_calendar_shows_window_with_file_status(self):
        self.job('tv', 's01e01', 'available')
        result = self.owner.get(f'/api/calendar?start={(TODAY - timedelta(days=7)).isoformat()}&days=14', base_url=BASE).json
        rows = [(row['label'], row['status']) for row in result['items']]
        self.assertIn(('S01E01', 'downloaded'), rows); self.assertIn(('S01E02', 'missing'), rows); self.assertIn(('S01E03', 'upcoming'), rows)
        self.assertIn(('Release', 'upcoming'), rows)
        self.assertNotIn('S01E04', [label for label, _ in rows])  # outside the window
        self.assertEqual(self.member.get('/api/calendar', base_url=BASE).json['items'], [])  # members see their own requests
        self.assertEqual(self.owner.get('/api/calendar?days=500', base_url=BASE).status_code, 400)

    def test_backups_are_consistent_pruned_and_admin_only(self):
        (Path(self.temp.name) / 'connections.enc').write_bytes(b'fictional-encrypted-settings')
        self.assertEqual(self.post('/api/admin/backups', {}, self.member).status_code, 403)
        first = self.post('/api/admin/backups', {}).json['backup']
        with tarfile.open(Path(self.temp.name) / 'backups' / first['name']) as archive:
            self.assertEqual(sorted(archive.getnames()), ['connections.enc', 'gather.sqlite3'])
            snapshot = Path(self.temp.name) / 'restored.sqlite3'; snapshot.write_bytes(archive.extractfile('gather.sqlite3').read())
        with closing(sqlite3.connect(snapshot)) as restored:
            self.assertEqual(restored.execute('SELECT count(*) FROM request').fetchone()[0], len(self.requests))
        self.assertEqual(self.post('/api/admin/backups/settings', {'keep': 1}).json['settings']['keep'], 1)
        self.assertEqual(self.post('/api/admin/backups/settings', {'keep': 0}).status_code, 400)
        time.sleep(1.1); second = self.post('/api/admin/backups', {}).json['backup']
        self.assertEqual([row['name'] for row in self.owner.get('/api/admin/backups', base_url=BASE).json['items']], [second['name']])
        with self.owner.get('/api/admin/backups/' + second['name'], base_url=BASE) as response:
            self.assertEqual(response.status_code, 200)
        self.assertEqual(self.owner.get('/api/admin/backups/..%2Fgather.sqlite3', base_url=BASE).status_code in (400, 404), True)
        self.assertEqual(self.member.get('/api/admin/backups/' + second['name'], base_url=BASE).status_code, 403)

    def test_backup_schedule_is_opt_in_and_preserves_saved_choice(self):
        from storiesonhand_web.operations import Backups
        backups = Backups(self.config)
        self.assertFalse(backups.settings(self.db)['enabled'])
        self.assertFalse(backups.due(self.db))
        backups.save_settings(self.db, {'enabled': True, 'intervalHours': 12, 'keep': 4})
        self.assertEqual(backups.settings(self.db), {'enabled': True, 'intervalHours': 12, 'keep': 4})
        backups.save_settings(self.db, {'keep': 5})
        self.assertTrue(backups.settings(self.db)['enabled'])

    def test_wanted_filters_before_paging_and_search_never_requeues_client_jobs(self):
        from storiesonhand_core.content_policy import ContentPolicies
        movie = self.job('movie', 'title', 'waiting')
        tv = self.job('tv', 's01e01', 'waiting')
        ContentPolicies(self.db).save(1, {'allowedKinds': ['tv']})
        result = self.owner.get('/api/wanted/missing?perPage=1', base_url=BASE).json
        self.assertEqual(result['total'], 1); self.assertEqual(result['items'][0]['jobId'], tv)
        Jobs(self.db).set_enabled(True)
        self.assertEqual(self.post('/api/wanted/search', {'all': True}).json['count'], 1)
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?', (movie,)).fetchone()[0], 'waiting')
        for client in ('active-client', 'completed-client', 'uncertain-client', ''):
            with self.subTest(client=client):
                with self.db:self.db.execute("UPDATE acquisition_job SET state='waiting',client_id=? WHERE id=?", (client, tv))
                self.assertEqual(self.post('/api/wanted/search', {'jobIds': [tv]}).json['count'], 0)
                self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?', (tv,)).fetchone()[0], 'waiting')

    def test_blocked_titles_hidden_from_wanted_cutoff_search_and_calendar(self):
        movie = self.job('movie', 'title', 'waiting'); self.job('tv', 's01e01', 'waiting')
        with self.db:self.db.execute("INSERT INTO blocked_title VALUES('tmdb:movie:88',?,?)", (self.ids['movie'], 'fictional'))
        result = self.owner.get('/api/wanted/missing', base_url=BASE).json
        self.assertNotIn(movie, [row['jobId'] for row in result['items']])
        Jobs(self.db).set_enabled(True)
        self.assertEqual(self.post('/api/wanted/search', {'jobIds': [movie]}).json['count'], 0)
        with self.db:self.db.execute("UPDATE acquisition_job SET state='available' WHERE id=?", (movie,))
        self.assertEqual(self.post('/api/wanted/search', {'jobIds': [movie], 'upgrades': True}).json['count'], 0)
        result = self.owner.get('/api/calendar?days=14', base_url=BASE).json['items']
        self.assertNotIn(self.ids['movie'], [row['catalogId'] for row in result])

    def test_calendar_member_does_not_inherit_another_variants_readiness(self):
        from storiesonhand_core.content_policy import ContentPolicies
        self.job('tv', 's01e01', 'available')
        # The member's separate 4K request has no available subscribed job.
        response = self.post('/api/requests', {'catalogId': self.ids['tv'], 'variant': '4k'}, self.member)
        self.assertEqual(response.status_code, 201, response.json)
        url = f'/api/calendar?start={(TODAY - timedelta(days=7)).isoformat()}&days=14'
        rows = self.member.get(url, base_url=BASE).json['items']
        self.assertEqual(next(row for row in rows if row['label'] == 'S01E01')['status'], 'missing')
        member_id = self.db.execute('SELECT id FROM gather_user WHERE is_admin=0').fetchone()[0]
        ContentPolicies(self.db).save(member_id, {'allowedKinds': ['movie']})
        self.assertEqual(self.member.get(url, base_url=BASE).json['items'], [])


if __name__ == '__main__':
    unittest.main()


class ManualImportTests(unittest.TestCase):
    def setUp(self):
        import zipfile
        self.temp = tempfile.TemporaryDirectory(); self.addCleanup(self.temp.cleanup); root = Path(self.temp.name)
        (root / 'downloads' / 'Drop').mkdir(parents=True); (root / 'testing').mkdir()
        self.book = {'kind': 'book', 'provider': 'openlibrary', 'providerId': 'OL5W', 'title': 'The Fictional Lighthouse', 'ref': 'openlibrary:book:OL5W',
                     'destination': 'Books', 'authors': ['Ada Example'], 'language': 'en'}
        catalog = FakeCatalog(); catalog.item = self.book
        password = secrets.token_urlsafe(16)
        config = {'data_dir': str(root), 'public_url': BASE, 'session_secret': secrets.token_urlsafe(40), 'disable_background': True,
                  'engine': {'configured': True, 'downloads_root': str(root / 'downloads'), 'client_media_root': '/clientdata', 'test_library': str(root / 'testing'), 'minimum_free_gb': 0},
                  'owner': {'username': 'owner', 'password_hash': generate_password_hash(password, method='pbkdf2:sha256:1000')}}
        self.app = create_app(config, catalog=catalog, media_auth=FakeMedia())
        self.client = self.app.test_client(); csrf = self.client.get('/api/session', base_url=BASE).json['csrf']
        self.csrf = self.client.post('/api/login', json={'username': 'owner', 'password': password}, base_url=BASE, headers={'X-CSRF-Token': csrf}).json['csrf']
        identity = self.client.get('/api/search?q=light', base_url=BASE).json['items'][0]['catalogId']
        request_id = self.client.post('/api/requests', json={'catalogId': identity}, base_url=BASE, headers={'X-CSRF-Token': self.csrf}).json['id']
        self.db = sqlite3.connect(root / 'gather.sqlite3'); self.db.row_factory = sqlite3.Row; self.addCleanup(self.db.close)
        self.job = Jobs(self.db).enqueue(request_id, identity); self.db.execute("UPDATE acquisition_job SET state='waiting' WHERE id=?", (self.job,)); self.db.commit()
        self.good = root / 'downloads' / 'Drop' / 'The Fictional Lighthouse - Ada Example.epub'
        with zipfile.ZipFile(self.good, 'w') as z:
            z.writestr('mimetype', 'application/epub+zip', compress_type=zipfile.ZIP_STORED)
            z.writestr('META-INF/container.xml', '<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="c.opf" media-type="application/oebps-package+xml"/></rootfiles></container>')
            z.writestr('c.opf', '<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>The Fictional Lighthouse</dc:title><dc:creator>Ada Example</dc:creator><dc:language>en</dc:language></metadata></package>')
            z.writestr('text.xhtml', 'Fictional text. ' * 100)
        (root / 'downloads' / 'Drop' / 'broken.epub').write_bytes(b'not an archive' * 20)

    def post(self, body):
        return self.client.post('/api/admin/manual-import', json=body, base_url=BASE, headers={'X-CSRF-Token': self.csrf})

    def test_import_pages_include_all_supported_files_beyond_first_thousand(self):
        folder=self.good.parent/'Many'
        folder.mkdir()
        expected=[f'Fictional {n:04}.mkv' for n in range(1003)]
        for name in [*reversed(expected),'.hidden.mkv','ignore.tmp']:(folder/name).touch()
        base='/api/admin/manual-import?path=Drop/Many&page='
        pages=[self.client.get(base+str(n),base_url=BASE).json for n in (1,2,3)]
        self.assertEqual([len(p['items']) for p in pages],[500,500,3])
        self.assertTrue(all(p['total']==1003 and p['totalPages']==3 for p in pages))
        self.assertEqual([e['name'] for p in pages for e in p['items']],expected)
        self.assertEqual(self.client.get(base+'0',base_url=BASE).status_code,400)

    def test_browse_import_and_guards(self):
        listing = self.client.get('/api/admin/manual-import?path=Drop', base_url=BASE).json
        self.assertEqual(sorted(entry['name'] for entry in listing['items']), ['The Fictional Lighthouse - Ada Example.epub', 'broken.epub'])
        self.assertEqual(self.client.get('/api/admin/manual-import?path=../..', base_url=BASE).status_code, 400)
        failed = self.post({'path': 'Drop/broken.epub', 'jobId': self.job})
        self.assertEqual(failed.status_code, 422)
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?', (self.job,)).fetchone()[0], 'waiting')  # restored
        done = self.post({'path': 'Drop/The Fictional Lighthouse - Ada Example.epub', 'jobId': self.job})
        self.assertEqual(done.status_code, 200, done.json)
        state, imported = self.db.execute('SELECT state,imported FROM acquisition_job WHERE id=?', (self.job,)).fetchone()
        self.assertEqual(state, 'available'); self.assertTrue((Path(self.temp.name) / 'testing' / json.loads(imported)['files'][0]).is_file())
        self.assertTrue(self.good.is_file())  # source kept
        self.assertEqual(self.post({'path': 'Drop/The Fictional Lighthouse - Ada Example.epub', 'jobId': self.job}).status_code, 400)  # no longer missing

    def test_manual_staging_mount_keeps_source_and_refuses_other_roots(self):
        root=Path(self.temp.name)
        staging=root/'incoming'
        staging.mkdir()
        fixture=staging/self.good.name
        fixture.write_bytes(self.good.read_bytes())
        engine=self.app.extensions['engine']
        engine.config['engine']['manual_import_root']=str(staging)
        listing=self.client.get('/api/admin/manual-import?mount=staging',base_url=BASE)
        self.assertEqual(listing.status_code,200)
        self.assertEqual(listing.json['mounts'],['downloads','staging'])
        self.assertEqual([row['name'] for row in listing.json['items']],[fixture.name])
        self.assertEqual(self.post({'path':'../'+fixture.name,'jobId':self.job,'mount':'staging'}).status_code,400)
        self.assertEqual(self.post({'path':fixture.name,'jobId':self.job,'mount':'other'}).status_code,400)
        response=self.post({'path':fixture.name,'jobId':self.job,'mount':'staging'})
        self.assertEqual(response.status_code,200,response.json)
        self.assertEqual(fixture.read_bytes(),self.good.read_bytes())

    def test_manual_import_rejects_client_identity_and_unapproved_request(self):
        engine = self.app.extensions['engine']
        with self.db:self.db.execute("UPDATE acquisition_job SET client_id='fictional-client' WHERE id=?", (self.job,))
        with patch.object(engine, 'import_files') as imported:
            self.assertEqual(self.post({'path': str(self.good.relative_to(Path(self.temp.name) / 'downloads')), 'jobId': self.job}).status_code, 400)
            imported.assert_not_called()
        with self.db:
            self.db.execute('UPDATE acquisition_job SET client_id=NULL WHERE id=?', (self.job,))
            self.db.execute("UPDATE request_approval SET state='pending'")
        with patch.object(engine, 'import_files') as imported:
            self.assertIn(self.post({'path': 'Drop/' + self.good.name, 'jobId': self.job}).status_code, (400, 403))
            imported.assert_not_called()

    def changed_during_validation(self, change):
        engine = self.app.extensions['engine']; original = engine.validate_file
        def validate(*args, **kwargs):
            result = original(*args, **kwargs)
            change()
            return result
        with patch.object(engine, 'validate_file', side_effect=validate):
            response = self.post({'path': 'Drop/' + self.good.name, 'jobId': self.job})
        self.assertIn(response.status_code, (403, 422), response.json)
        self.assertFalse(list((Path(self.temp.name) / 'testing').rglob('*.epub')))
        self.assertTrue(self.good.is_file())
        return self.db.execute('SELECT state FROM acquisition_job WHERE id=?', (self.job,)).fetchone()[0]

    def test_manual_import_stops_when_administrator_is_revoked_during_validation(self):
        def revoke():
            with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
        self.assertEqual(self.changed_during_validation(revoke), 'manual')

    def test_manual_import_stops_when_request_is_declined_during_validation(self):
        def decline():
            with self.db:self.db.execute("UPDATE request_approval SET state='declined'")
        self.assertEqual(self.changed_during_validation(decline), 'manual')

    def test_manual_import_stops_when_routing_changes_during_validation(self):
        def reroute():self.app.extensions['engine'].config['engine']['minimum_free_gb'] = 1
        self.assertEqual(self.changed_during_validation(reroute), 'manual')

    def test_manual_import_does_not_restore_a_newer_manual_hold(self):
        def hold():
            with self.db:self.db.execute("UPDATE acquisition_job SET state='manual',message='New deliberate hold' WHERE id=?", (self.job,))
        self.assertEqual(self.changed_during_validation(hold), 'manual')
        self.assertEqual(self.db.execute('SELECT message FROM acquisition_job WHERE id=?', (self.job,)).fetchone()[0], 'New deliberate hold')

    def test_manual_import_finalization_cannot_overwrite_cancellation(self):
        def imported(*args, **kwargs):
            self.assertTrue(callable(kwargs['cancelled'])); self.assertTrue(callable(kwargs['publication_guard']))
            with self.db:self.db.execute("UPDATE acquisition_job SET detached=1,state='failed',message='Canceled by operator' WHERE id=?", (self.job,))
            return ['Books/fictional.epub']
        with patch.object(self.app.extensions['engine'], 'import_files', side_effect=imported):
            self.assertEqual(self.post({'path': 'Drop/' + self.good.name, 'jobId': self.job}).status_code, 422)
        row = self.db.execute('SELECT state,message,imported FROM acquisition_job WHERE id=?', (self.job,)).fetchone()
        self.assertEqual(tuple(row), ('failed', 'Canceled by operator', None))


class ListCatalog(FakeCatalog):
    def tmdb(self, path, **params):
        if path == 'list/42':return {'items': [{'media_type': 'movie', 'id': 1}, {'media_type': 'tv', 'id': 2}, {'media_type': 'person', 'id': 9}]}
        if path == 'find/tt0000001':return {'movie_results': [{'id': 1}]}
        if path == 'movie/1':return {'id': 1, 'title': 'Listed Film', 'release_date': '2021-01-01', 'genres': [{'id': 18, 'name': 'Drama'}]}
        if path == 'tv/2':return {'id': 2, 'name': 'Listed Show', 'first_air_date': '2020-01-01', 'genres': []}
        return {}

    def video(self, row, kind):
        title = row.get('title') or row.get('name')
        return {'kind': kind, 'provider': 'tmdb', 'providerId': str(row['id']), 'title': title, 'ref': f"tmdb:{kind}:{row['id']}", 'destination': 'Movies' if kind == 'movie' else 'TV Shows'}


class ImportListTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(); self.addCleanup(self.temp.cleanup)
        password = secrets.token_urlsafe(16)
        config = {'data_dir': self.temp.name, 'public_url': BASE, 'session_secret': secrets.token_urlsafe(40), 'disable_background': True,
                  'owner': {'username': 'owner', 'password_hash': generate_password_hash(password, method='pbkdf2:sha256:1000')}}
        self.app = create_app(config, catalog=ListCatalog(), media_auth=FakeMedia())
        self.client = self.app.test_client(); csrf = self.client.get('/api/session', base_url=BASE).json['csrf']
        self.csrf = self.client.post('/api/login', json={'username': 'owner', 'password': password}, base_url=BASE, headers={'X-CSRF-Token': csrf}).json['csrf']
        self.db = sqlite3.connect(Path(self.temp.name) / 'gather.sqlite3'); self.addCleanup(self.db.close)

    def post(self, path, body):
        if path.endswith('/sync'):
            from flask import jsonify
            identity = int(path.split('/')[-2])
            self.db.row_factory = sqlite3.Row
            result = self.app.extensions['import_lists'].sync(self.db, identity)
            with self.app.app_context():
                response = jsonify(result); response.status_code = 200 if result['ok'] else 422
                return response
        return self.client.post(path, json=body, base_url=BASE, headers={'X-CSRF-Token': self.csrf})

    def titles(self):
        return sorted(row[0] for row in self.db.execute('SELECT c.title FROM request r JOIN catalog c ON c.id=r.catalog_id'))

    def test_tmdb_list_creates_requests_once(self):
        identity = self.post('/api/admin/lists', {'source': 'tmdb', 'identifier': '42'}).json['id']
        first = self.post(f'/api/admin/lists/{identity}/sync', {}).json
        self.assertEqual((first['added'], first['existing']), (2, 0)); self.assertEqual(self.titles(), ['Listed Film', 'Listed Show'])
        self.assertEqual(self.post(f'/api/admin/lists/{identity}/sync', {}).json['existing'], 2)
        self.assertEqual(self.post('/api/admin/lists', {'source': 'tmdb', 'identifier': '42'}).status_code, 400)  # duplicate list

    def test_import_exclusions_only_affect_automatic_lists_and_match_exact_catalog(self):
        from storiesonhand_core.library import Library, Principal
        identity=self.post('/api/admin/lists',{'source':'tmdb','identifier':'42'}).json['id']
        with self.db:
            self.db.executemany("INSERT INTO import_list_exclusion VALUES(?,?,'fixture')",
                                [('tmdb-movie',1),('tvdb-series',507)])
        lists=self.app.extensions['import_lists'];original=lists.catalogs.tmdb
        def fetch(path,**params):
            value=original(path,**params)
            if path=='tv/2':
                self.assertEqual(params.get('append_to_response'),'external_ids')
                value['external_ids']={'tvdb_id':507}
            return value
        with patch.object(lists.catalogs,'tmdb',side_effect=fetch):
            result=self.post(f'/api/admin/lists/{identity}/sync',{}).json
        self.assertEqual((result['added'],result['skipped']),(0,2))
        self.assertIn('Excluded by an imported rule: 2',result['message'])
        lib=Library(self.db)
        item=lists.catalogs.video(original('movie/1'),'movie')
        catalog=lib.catalog(kind='movie',provider='tmdb',provider_id='1',title=item['title'],metadata=item)
        lib.request(Principal(1,True,True),catalog)
        self.assertEqual(self.titles(),['Listed Film'])

    def test_unverified_tvdb_and_rule_added_mid_sync_do_not_create_requests(self):
        identity=self.post('/api/admin/lists',{'source':'tmdb','identifier':'42'}).json['id']
        with self.db:self.db.execute("INSERT INTO import_list_exclusion VALUES('tvdb-series',507,'fixture')")
        lists=self.app.extensions['import_lists'];original=lists.catalogs.tmdb
        def fetch(path,**params):
            if path=='movie/1':
                with self.db:self.db.execute("INSERT INTO import_list_exclusion VALUES('tmdb-movie',1,'fixture')")
            return original(path,**params)
        with patch.object(lists.catalogs,'tmdb',side_effect=fetch):
            result=self.post(f'/api/admin/lists/{identity}/sync',{}).json
        self.assertEqual((result['added'],result['skipped']),(0,2))
        self.assertIn('Skipped without a verified TVDB ID: 1',result['message'])
        self.assertEqual(self.titles(),[])

    def test_hardcover_list_requires_connection_and_adds_ebook_requests_once(self):
        from storiesonhand_web.collections import Collections
        body={'source':'hardcover','identifier':'123','kind':'book'}
        self.assertEqual(self.post('/api/admin/lists',body).status_code,400)
        self.app.extensions['import_lists'].config['hardcover_key']=secrets.token_urlsafe(40)
        identity=self.post('/api/admin/lists',body).json['id']
        def read(query,variables):
            if 'list_books' in query:
                self.assertEqual(variables,{'id':123,'offset':0})
                return {'lists':[{'id':123,'list_books':[{'book_id':12},{'book_id':12},{'book_id':14}]}]}
            self.assertEqual(variables['where']['id'],{'_in':[12,14]})
            return {'books':[{'id':12,'title':'Fictional Book One'},{'id':14,'title':'Fictional Book Two'}]}
        with patch.object(Collections,'hardcover',side_effect=read):
            first=self.post(f'/api/admin/lists/{identity}/sync',{}).json
            repeat=self.post(f'/api/admin/lists/{identity}/sync',{}).json
        self.assertEqual((first['added'],repeat['existing']),(2,2))
        self.assertEqual(self.titles(),['Fictional Book One','Fictional Book Two'])
        self.assertEqual(self.post('/api/admin/lists',dict(body,identifier='124',kind='movie')).status_code,400)

    def test_kind_filter_and_validation(self):
        self.assertEqual(self.post('/api/admin/lists', {'source': 'imdb', 'identifier': 'tt123'}).status_code, 400)
        self.assertEqual(self.post('/api/admin/lists', {'source': 'trakt', 'identifier': 'bad user/x'}).status_code, 400)
        identity = self.post('/api/admin/lists', {'source': 'tmdb', 'identifier': '42', 'kind': 'movie'}).json['id']
        self.post(f'/api/admin/lists/{identity}/sync', {}); self.assertEqual(self.titles(), ['Listed Film'])

    def test_trakt_needs_client_id_then_uses_tmdb_ids(self):
        from storiesonhand_web.operations import ImportLists
        identity = self.post('/api/admin/lists', {'source': 'trakt', 'identifier': 'fictional/watchlist'}).json['id']
        missing = self.post(f'/api/admin/lists/{identity}/sync', {})
        self.assertEqual(missing.status_code, 422); self.assertIn('Trakt client ID', missing.json['message'])
        self.assertEqual(self.post('/api/admin/lists/settings', {'traktClientId': 'a' * 64}).status_code, 200)
        body = json.dumps([{'type': 'show', 'show': {'ids': {'tmdb': 2}}}, {'type': 'episode', 'episode': {}}]).encode()
        with patch.object(ImportLists, 'get', return_value=body) as fetched:
            self.assertEqual(self.post(f'/api/admin/lists/{identity}/sync', {}).json['added'], 1)
        self.assertEqual(fetched.call_args.args[0], 'https://api.trakt.tv/users/fictional/watchlist')
        self.assertEqual(fetched.call_args.args[1]['trakt-api-key'], 'a' * 64)

    def test_imdb_list_resolves_through_tmdb_find(self):
        from storiesonhand_web.operations import ImportLists
        identity = self.post('/api/admin/lists', {'source': 'imdb', 'identifier': 'ls0123456'}).json['id']
        csv_body = b'Position,Const,Title\n1,tt0000001,Listed Film\n2,nm0000001,A Person\n'
        with patch.object(ImportLists, 'get', return_value=csv_body) as fetched:
            self.assertEqual(self.post(f'/api/admin/lists/{identity}/sync', {}).json['added'], 1)
        self.assertEqual(fetched.call_args.args[0], 'https://www.imdb.com/list/ls0123456/export')
        self.assertEqual(self.titles(), ['Listed Film'])
        self.assertEqual(self.client.delete(f'/api/admin/lists/{identity}', json={}, base_url=BASE, headers={'X-CSRF-Token': self.csrf}).status_code, 200)
        self.assertEqual(self.titles(), ['Listed Film'])  # requests are kept


    def test_list_sync_deduplicates_per_kind_and_skips_unverified_titles(self):
        from storiesonhand_web.catalog import CatalogUnavailable
        lists = self.app.extensions['import_lists']
        identity = self.post('/api/admin/lists', {'source': 'tmdb', 'identifier': '42'}).json['id']
        with self.db:
            self.db.execute("INSERT INTO import_list_exclusion VALUES('tmdb-movie',99,'fixture')")
        def fetch(path, **params):
            if path == 'list/42':
                return {'items': [{'media_type':'movie','id':i} for i in (3,3,4,5,6,99,1,1,True,-1)]
                        + [{'media_type':'tv','id':1}]}
            if path == 'movie/3':raise CatalogUnavailable('private detail')
            if path == 'movie/4':return {'id':99,'title':'Excluded'}
            if path == 'movie/5':return {'id':5,'title':'   '}
            if path == 'movie/6':return {'id':6,'title':'Wrong type','media_type':'tv'}
            if path == 'movie/1':return {'id':1,'title':'First Film'}
            if path == 'tv/1':return {'id':1,'name':'First Show'}
            self.fail(path)
        with patch.object(lists.catalogs, 'tmdb', side_effect=fetch) as fetched:
            first = self.post(f'/api/admin/lists/{identity}/sync', {}).json
            self.assertEqual(fetched.call_count, 7)
            repeat = self.post(f'/api/admin/lists/{identity}/sync', {}).json
        self.assertEqual((first['added'],first['skipped'],repeat['existing']), (2,5,2))
        self.assertIn('Unavailable or unverified titles: 4',first['message'])
        self.assertNotIn('private detail',first['message'])
        self.assertEqual(self.titles(), ['First Film','First Show'])

    def test_list_outage_saves_safe_status(self):
        from storiesonhand_web.catalog import CatalogUnavailable
        lists = self.app.extensions['import_lists']
        identity = self.post('/api/admin/lists', {'source': 'tmdb', 'identifier': '42'}).json['id']
        with patch.object(lists.catalogs,'tmdb',side_effect=CatalogUnavailable('private detail')):
            result = self.post(f'/api/admin/lists/{identity}/sync', {}).json
        self.assertFalse(result['ok'])
        saved = self.db.execute('SELECT last_result FROM import_list WHERE id=?',(identity,)).fetchone()[0]
        self.assertIn('List service unavailable', saved)
        self.assertNotIn('private detail', saved)
        self.assertEqual(self.titles(), [])

    def test_tmdb_pagination_and_resolution_budgets(self):
        from storiesonhand_web.operations import ImportLists
        lists = self.app.extensions['import_lists']
        row = {'source': 'tmdb', 'identifier': '42'}
        def pages(path, **params):
            return {'items': [{'media_type': 'movie', 'id': params['page']}], 'total_pages': 2}
        with patch.object(lists.catalogs, 'tmdb', side_effect=pages) as fetched:
            self.assertEqual(lists.entries(self.db, row), [('movie', 1), ('movie', 2)])
            self.assertEqual(fetched.call_count, 2)
        with patch.object(lists.catalogs, 'tmdb', return_value={'items': [{'media_type': 'movie', 'id': i} for i in range(20)], 'total_pages': 100000}) as fetched:
            self.assertEqual(len(lists.entries(self.db, row)), 500); self.assertEqual(fetched.call_count, 25)
        body = ('Const\n' + ''.join(f'tt{i:07}\n' for i in range(600))).encode()
        with patch.object(ImportLists, 'get', return_value=body), patch.object(lists.catalogs, 'tmdb', return_value={}) as fetched:
            lists.entries(self.db, {'source': 'imdb', 'identifier': 'ls0123456'})
            self.assertEqual(fetched.call_count, 500)

    def test_deleted_list_cannot_create_requests_after_metadata_fetch(self):
        identity = self.post('/api/admin/lists', {'source': 'tmdb', 'identifier': '42'}).json['id']
        lists = self.app.extensions['import_lists']; original = lists.catalogs.tmdb
        def fetch(path, **params):
            result = original(path, **params)
            if path == 'movie/1':
                with self.db:self.db.execute('DELETE FROM import_list WHERE id=?', (identity,))
            return result
        with patch.object(lists.catalogs, 'tmdb', side_effect=fetch):
            self.post(f'/api/admin/lists/{identity}/sync', {})
        self.assertEqual(self.titles(), [])
        self.assertEqual(self.db.execute('SELECT count(*) FROM request_budget').fetchone()[0], 0)

    def test_sync_route_queues_without_fetching_metadata(self):
        identity = self.post('/api/admin/lists', {'source': 'tmdb', 'identifier': '42'}).json['id']
        lists = self.app.extensions['import_lists']
        with patch.object(lists, 'start') as started, patch.object(lists.catalogs, 'tmdb') as fetched:
            result = self.client.post(f'/api/admin/lists/{identity}/sync', json={}, base_url=BASE, headers={'X-CSRF-Token': self.csrf})
        self.assertEqual(result.status_code, 202); self.assertTrue(result.json['queued'])
        self.assertEqual(lists.pending, {identity}); fetched.assert_not_called(); started.assert_called_once_with(manual=True)


    def test_list_deletion_between_last_check_and_request_is_atomic(self):
        from storiesonhand_core.library import Library
        identity = self.post('/api/admin/lists', {'source': 'tmdb', 'identifier': '42'}).json['id']
        original = Library.request
        def deleted_before_request(library, *args, **kwargs):
            with self.db:self.db.execute('DELETE FROM import_list WHERE id=?', (identity,))
            return original(library, *args, **kwargs)
        with patch.object(Library, 'request', new=deleted_before_request):
            self.post(f'/api/admin/lists/{identity}/sync', {})
        self.assertEqual(self.titles(), [])
        self.assertEqual(self.db.execute('SELECT count(*) FROM request_budget').fetchone()[0], 0)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request_approval').fetchone()[0], 0)

    def test_disabled_list_cannot_commit_after_metadata_fetch(self):
        identity = self.post('/api/admin/lists', {'source': 'tmdb', 'identifier': '42'}).json['id']
        lists = self.app.extensions['import_lists']; original = lists.catalogs.tmdb
        def disabled(path, **params):
            data = original(path, **params)
            if path == 'movie/1':
                with self.db:self.db.execute('UPDATE import_list SET enabled=0 WHERE id=?', (identity,))
            return data
        with patch.object(lists.catalogs, 'tmdb', side_effect=disabled):self.post(f'/api/admin/lists/{identity}/sync', {})
        self.assertEqual(self.titles(), [])

    def test_manual_sync_worker_finishes_with_only_fictional_catalog_calls(self):
        import threading
        identity = self.post('/api/admin/lists', {'source': 'tmdb', 'identifier': '42'}).json['id']
        lists = self.app.extensions['import_lists']; finished = threading.Event(); original = lists.sync
        def completed(*args, **kwargs):
            try:return original(*args, **kwargs)
            finally:finished.set()
        with patch.object(lists, 'sync', side_effect=completed):
            try:
                result = self.client.post(f'/api/admin/lists/{identity}/sync', json={}, base_url=BASE, headers={'X-CSRF-Token': self.csrf})
                self.assertEqual(result.status_code, 202)
                self.assertTrue(finished.wait(3))
                self.assertEqual(self.titles(), ['Listed Film', 'Listed Show'])
                value = json.loads(self.db.execute('SELECT last_result FROM import_list WHERE id=?', (identity,)).fetchone()[0])
                self.assertEqual(value['added'], 2)
            finally:
                lists.engine.stop.set(); lists.wake.set()
                if lists.thread:lists.thread.join(3)
        self.assertFalse(lists.thread.is_alive())
