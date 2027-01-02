import os
from pathlib import Path
import unittest
from unittest.mock import patch
from storiesonhand_web.demo import create_demo,ITEMS
from storiesonhand_web.public_site import create_site


class DemoTests(unittest.TestCase):
    def setUp(self):self.client=create_demo().test_client()

    def test_demo_transfer_samples_are_fictional_and_read_only(self):
        url='/api/requests/transfers'
        samples=self.client.get(url).json['items'][0]['transfers']
        self.assertEqual([(t['client'],t['secondsLeft']) for t in samples],[('qBittorrent',480),('SABnzbd',1140)])
        self.assertNotEqual(self.client.post(url).status_code,200)

    def test_sample_import_only_lists_fictional_folders(self):
        url='/api/admin/manual-import'
        root=self.client.get(url).json
        self.assertTrue(root['readOnly'])
        self.assertEqual(root['items'][0]['type'],'folder')
        sample=self.client.get(url,query_string={'path':root['items'][0]['path']}).json
        self.assertEqual(sample['items'][0]['type'],'file')
        self.assertEqual(sample['items'][0]['name'],'Fictional Harbor.mkv')
        self.assertEqual(sample['totalPages'],2)
        self.assertEqual(self.client.get(url+'?path=Samples&page=2').json['items'][0]['name'],'Fictional Valley.mkv')
        self.assertEqual(self.client.get(url+'?path=other').status_code,404)
        self.assertEqual(self.client.post(url,json={}).status_code,403)

    def test_watchlist_search(self):
        for kind,count in [('movie',1),('tv',0)]:
            data=self.client.get('/api/watchlist?q=pines&kind='+kind).json
            self.assertEqual(len(data['items']),count)

    def test_seed_example_shows_original_duration_without_client_details(self):
        result=self.client.get('/api/admin/activity/history?q=%2329')
        self.assertEqual(result.json['items'][0]['seedMinimumMinutes'],43200)
        self.assertTrue(result.json['items'][0]['seedReview'])
        self.assertNotIn(b'gather-29',result.data)
        self.assertFalse(result.json['items'][0]['canCheckSeed'])
        active=self.client.get('/api/admin/activity/history?q=%2328')
        self.assertTrue(active.json['items'][0]['canCheckSeed'])
        self.assertIn('Stalled',self.client.get('/api/admin/activity/history/28/seed-status').json['message'])

    def test_precompressed_hub_files(self):
        import gzip
        from tempfile import TemporaryDirectory
        with TemporaryDirectory() as folder:
            self.client.application.static_folder=folder
            path=Path(folder)/'hub/static/index-abcdefgh.js'
            path.parent.mkdir(parents=True)
            path.write_bytes(b'hello '*400)
            url='/assets/hub/static/'+path.name
            headers={'Accept-Encoding':'gzip, br'}
            with self.client.get(url, headers=headers) as fallback:
                self.assertEqual(fallback.data,path.read_bytes())
            path.with_suffix('.js.gz').write_bytes(gzip.compress(path.read_bytes()))
            with self.client.get(url,headers=headers) as compressed:
                self.assertEqual(compressed.headers['Content-Encoding'],'gzip')
                self.assertIn('Accept-Encoding',compressed.vary)
                self.assertEqual(gzip.decompress(compressed.data),path.read_bytes())
                self.assertIn('immutable',compressed.headers['Cache-Control'])
                etag=compressed.headers['ETag']
            with self.client.get(url,headers={**headers,'If-None-Match':etag}) as cached:
                self.assertEqual(cached.status_code,304)
            with self.client.get(url,headers={'Accept-Encoding':'gzip;q=0','If-None-Match':etag}) as plain:
                self.assertEqual(plain.data,path.read_bytes())
                self.assertNotIn('Content-Encoding',plain.headers)
                self.assertIn('Accept-Encoding',plain.vary)
            with self.client.get(url,headers={**headers,'Range':'bytes=0-4'}) as partial:
                self.assertEqual(partial.data,b'hello')

    def test_only_versioned_bundles_get_long_lived_cache(self):
        from flask import Response
        app = self.client.application
        for path, status, expected in [
            ('/assets/hub/static/SettingsView-abCd_234.js', 200, True),
            ('/assets/hub/static/index-abcdefgh.css', 304, True),
            ('/assets/hub/static/index-abcdefgh.js', 404, False),
            ('/assets/hub/static/index.js', 200, False),
            ('/assets/hub/index.html', 200, False),
            ('/api/example-abcdefgh.js', 200, False),
        ]:
            with self.subTest(path=path), app.test_request_context(path):
                result = app.process_response(Response(status=status))
                self.assertEqual('immutable' in result.headers['Cache-Control'], expected)

    def test_demo_subtitle_review_is_fictional_and_read_only(self):
        jobs=self.client.get('/api/admin/subtitles?status=review').json['items']
        self.assertEqual([e['state'] for e in jobs[0]['history']],['review','searching','queued'])
        self.assertEqual([c['matchScore'] for c in jobs[0]['candidates']],[40,20])
        self.assertEqual(self.client.post('/api/admin/subtitles/example-review/preview',json={}).status_code,403)

    def test_helper_and_issue_preview_never_accept_writes(self):
        helper=self.client.get('/api/admin/users/2/privileges').json
        self.assertTrue(helper['readOnly'] and helper['capabilities']['requests.view'])
        self.assertFalse(helper['capabilities']['issues.resolve'])
        self.assertEqual(self.client.get('/api/issues').json['items'][0]['id'],1)
        for endpoint in ('/api/issues/1/comments','/api/issues/1/state','/api/admin/privileges/bulk'):
            self.assertEqual(self.client.post(endpoint,json={}).status_code,403)
        self.assertEqual(self.client.get('/api/issues/1').json['comments'],[])

    def test_import_tools_are_read_only(self):
        for route in ('naming','migration/seerr'):
            endpoint='/api/admin/'+route
            self.assertTrue(self.client.get(endpoint).json['readOnly'])
            self.assertEqual(self.client.post(endpoint+'/preview',json={}).status_code,403)

    def test_discover_rails_use_fictional_groups(self):
        groups = []
        for name in ('trending', 'recent', 'top'):
            response = self.client.get('/api/discover/spotlight?chart='+name+'&kind=all')
            self.assertEqual(response.status_code,200)
            self.assertEqual(response.json['source'],'Fictional demonstration catalog')
            ids = {row['catalogId'] for row in response.json['items']}
            self.assertEqual(len(ids),5)
            self.assertFalse(any(ids & seen for seen in groups))
            groups.append(ids)

    def test_numbering_is_fictional_and_read_only(self):
        endpoint='/api/admin/catalog/101/numbering'
        result=self.client.get(endpoint+'?season=2').json
        self.assertTrue(result['readOnly'])
        self.assertEqual([r['number'] for r in result['items']],list(range(1,11)))
        self.assertEqual(self.client.post(endpoint,json={}).status_code,403)
        self.assertEqual(self.client.get(endpoint+'?season=5').status_code,404)

    def test_demo_hub_and_role_data(self):
        with self.client.get('/discover') as page:
            self.assertIn(b'/assets/hub/',page.data)
        session=self.client.get('/api/session').json
        self.assertEqual(session['visibleMediaKinds'],['movie','tv','anime'])
        self.assertTrue(session['user']['admin'] and session['user']['canRequest'])
        self.assertEqual(self.client.get('/api/catalog/101/seasons').json['items'][0]['available'],[1,2,3])
        partial=next(r for r in self.client.get('/api/requests').json['items'] if r['state']=='partial')
        self.assertEqual((partial['ready'],partial['total']),(3,30))
        response=self.client.get('/api/requests/13/releases')
        self.assertEqual(response.status_code,200)
        assessment=response.json['items'][0]['assessment']
        self.assertEqual(sum(f['score'] for f in assessment['customFormats']),assessment['customFormatScore'])
        self.assertEqual(assessment['minFormatScore'],0)
        self.assertEqual(len(self.client.get('/api/requests?status=downloading').json['items']),1)
        for route in ('video-system','video-indexers','provider-catalog','library/recycle-bin','removal-default'):
            self.assertTrue(self.client.get('/api/admin/'+route).json['readOnly'])

    def test_demo_cannot_create_requests_or_change_any_accounts(self):
        for path in ('/api/requests','/api/admin/engine','/api/login','/api/admin/users/1/access','/api/admin/connections/configuration'):
            for method in ('POST','PUT','DELETE','PATCH'):
                self.assertEqual(self.client.open(path,method=method,json={'enabled':True}).status_code,403)
        self.assertTrue(self.client.get('/api/session').json['demo'])
        self.assertFalse(self.client.get('/api/session').json['downloadsEnabled'])

    def test_all_nine_categories_have_local_original_covers_and_search_works(self):
        for kind in {i['kind'] for i in ITEMS}:
            rows=self.client.get('/api/discover?kind='+kind).json['items'];self.assertEqual(len(rows),12)
            self.assertTrue(all(i['kind']==kind for i in rows))
            cover=self.client.get(rows[0]['cover']);self.assertEqual(cover.mimetype,'image/svg+xml')
            self.assertIn(b'FICTIONAL DEMO',cover.data)
        rows=self.client.get('/api/search?q=quiet&kind=book').json['items']
        self.assertEqual(rows,[])
        for path in ('/api/admin/native-reading','/api/catalog/1/chapters','/api/catalog/301','/api/free-sources'):
            self.assertEqual(self.client.get(path).status_code,404,path)
        self.assertEqual(set(self.client.get('/api/session').json['contentPolicy']['allowedKinds']),{'movie','tv','anime'})
        self.assertEqual(self.client.get('/api/admin/connections/configuration').json['items'],[])

    def test_private_and_unimplemented_paths_cannot_fall_back_to_production(self):
        for path in ('/api/source','/api/requests/1/files','/assets/settings.json','/api/admin/private'):
            self.assertEqual(self.client.get(path).status_code,404)
        with self.client.get('/') as response:self.assertIn("connect-src 'self'",response.headers['Content-Security-Policy'])

    def test_new_discovery_tools_have_fictional_backends_without_remote_calls(self):
        with patch('requests.get',side_effect=AssertionError('No demo egress')),patch('requests.post',side_effect=AssertionError('No demo egress')):
            for path in ('/api/explore/options?kind=tv','/api/explore?kind=movie','/api/catalog/101/episodes?season=1','/api/catalog/1/providers?region=US','/api/people/1','/api/admin/request-policy'):
                response=self.client.get(path);self.assertEqual(response.status_code,200,path)
        movie=self.client.get('/api/catalog/1').json['item'];self.assertEqual(movie['cast'][0]['name'],'Avery Stone')
        self.assertIn('Fictional',self.client.get('/api/explore?kind=movie').json['source'])

    def test_demo_filters_and_episode_status_are_usable_but_do_not_supply_media(self):
        rows=self.client.get('/api/explore?kind=movie&yearFrom=2024&yearTo=2024&sort=newest').json['items']
        self.assertTrue(rows);self.assertTrue(all(i['year']==2024 for i in rows))
        self.assertEqual(self.client.get('/api/explore?kind=book').status_code,400)
        self.assertEqual(self.client.get('/api/explore?kind=movie&language=ko').json['items'],[])
        episodes=self.client.get('/api/catalog/101/episodes?season=1').json['items'];self.assertEqual(sum(e['inLibrary'] for e in episodes),3)
        self.assertTrue(all('path' not in e and 'download' not in e for e in episodes))

    def test_indexer_examples_are_fictional_and_server_rejects_tests(self):
        with patch('requests.sessions.Session.request',side_effect=AssertionError('unexpected network')):
            direct=self.client.get('/api/admin/video-indexers').json
            self.assertTrue(direct['readOnly'])
            self.assertEqual(direct['items'][0]['url'],'https://beacon.example.invalid/api')
            self.assertEqual(self.client.get('/api/admin/settings').json['releaseFeedStatus']['affectedIndexers'],['Beacon Index'])
            for route in ('video-indexers/test','provider-catalog/alpine/test'):
                self.assertEqual(self.client.post('/api/admin/'+route,json={}).status_code,403)

    def test_new_demo_settings_and_sources_remain_read_only(self):
        for path in ('/api/notification-settings/channels','/api/admin/native-reading','/api/reading-source/resolve','/api/plex-watchlist','/api/admin/request-policy'):
            self.assertEqual(self.client.post(path,json={}).status_code,403)

    def test_instance_permissions_and_request_options_have_only_fictional_read_only_data(self):
        with patch('requests.sessions.Session.request',side_effect=AssertionError('No demo egress')),patch('sqlite3.connect',side_effect=AssertionError('No demo database')):
            for path in ('/api/admin/instance','/api/version','/api/admin/diagnostics','/api/admin/privileges','/api/request-options?catalogId=1','/api/requests/1/options','/api/admin/library/mappings','/api/admin/library/video-policy','/api/admin/catalog/1/managed-copy-requests'):
                response=self.client.get(path);self.assertEqual(response.status_code,200,path)
                self.assertEqual(self.client.post(path,json={}).status_code,403)
        self.assertTrue(self.client.get('/api/admin/diagnostics').json['fictional'])

    def test_demo_guides_and_profile_summaries_are_complete_without_provider_or_database_access(self):
        with patch('requests.sessions.Session.request',side_effect=AssertionError('No demo egress')),patch('sqlite3.connect',side_effect=AssertionError('No demo database')):
            profiles=self.client.get('/api/admin/profiles');guides=self.client.get('/api/admin/guides')
        self.assertEqual(profiles.status_code,200);self.assertEqual(guides.status_code,200)
        for response in (profiles,guides):
            self.assertTrue(response.json['readOnly']);self.assertTrue(response.json['fictional'])
        data=profiles.json
        self.assertTrue(any(p['definition'].get('videoPolicy',{}).get('seasonPacks') for p in data['profiles']))
        self.assertFalse(data['downloadsEnabled'])
        for kind,identity in data['defaults'].items():
            profile=next(row for row in data['profiles'] if row['id']==identity)
            self.assertIn(kind,profile['mediaTypes'])
            self.assertIs(type(profile['definition']['preferredResolution']),int)
            self.assertGreater(profile['definition']['preferredResolution'],0)
        self.assertEqual(data['profiles'][0]['definition']['targetSizeGB'],[18,20])
        self.assertEqual({row['application'] for row in guides.json['profiles']},{'radarr','sonarr'})
        self.assertTrue(guides.json['profiles'])
        for row in guides.json['profiles']:
            self.assertTrue(row['path'].startswith('demo/'));self.assertIn('Fictional',row['name'])
            self.assertTrue(row['qualities']);self.assertFalse(row['available']);self.assertFalse(row['ready'])
            for estimate in row['sizeEstimate']['items']:
                self.assertGreater(estimate['minimumGB'],0);self.assertGreaterEqual(estimate['maximumGB'],estimate['minimumGB'])
        for path in ('/api/admin/guides','/api/admin/guides/preview','/api/admin/profiles/import','/api/admin/profiles/defaults'):
            self.assertEqual(self.client.post(path,json={}).status_code,403,path)


class ProjectSiteTests(unittest.TestCase):
    def test_installer_copy_assets_are_versioned_and_html_revalidates(self):
        import hashlib
        client=create_site().test_client();home=client.get('/')
        self.assertEqual(home.headers['Cache-Control'],'no-cache')
        root=Path(__file__).resolve().parents[1]/'storiesonhand_web/site'
        for name in ('site.js','site.css'):
            revision=hashlib.sha256((root/name).read_bytes()).hexdigest()[:12]
            self.assertIn(('/site-assets/'+name+'?v='+revision).encode(),home.data)
        self.assertIn(b'id="copy-status"',home.data)
        self.assertIn(b'/compose.hardened.yaml',home.data)
        self.assertNotIn(b'service_completed_successfully',home.data)
        with client.get('/site-assets/site.js') as response:self.assertEqual(response.status_code,200)

    def test_source_redirect_and_compose_download_use_only_public_fixed_targets(self):
        repository='https://forge.example.invalid/Stories/Stories'
        with patch.dict(os.environ,{'PROJECT_REPOSITORY_URL':repository}):
            client=create_site().test_client()
            source=client.get('/source?next=https://elsewhere.invalid');self.assertEqual(source.status_code,302);self.assertEqual(source.headers['Location'],repository)
            with client.get('/compose.yaml?file=runtime/settings.json') as response:
                self.assertEqual(response.status_code,200);self.assertEqual(response.mimetype,'application/yaml')
                self.assertIn('attachment;',response.headers['Content-Disposition']);self.assertIn('compose.yaml',response.headers['Content-Disposition'])
                self.assertEqual(response.data,(Path(__file__).resolve().parents[1]/'compose.yaml').read_bytes())
            with client.get('/compose.hardened.yaml') as response:
                self.assertEqual(response.data,(Path(__file__).resolve().parents[1]/'compose.hardened.yaml').read_bytes())
            with client.get('/compose.starter.yaml?file=runtime/settings.json') as response:
                self.assertEqual(response.status_code,200)
                self.assertEqual(response.mimetype,'application/yaml')
                self.assertEqual(response.data,(Path(__file__).resolve().parents[1]/'compose.yaml').read_bytes())
            self.assertEqual(client.get('/settings.json').status_code,404)
            self.assertEqual(client.get('/compose.build.yaml').status_code,404)
        with patch.dict(os.environ,{'PROJECT_REPOSITORY_URL':''}):self.assertEqual(create_site().test_client().get('/source').status_code,404)

    def test_project_site_and_legal_notice_have_no_account_backend(self):
        with patch.dict(os.environ,{'PROJECT_REPOSITORY_URL':'https://forge.example.invalid/Stories/Stories'}):
            client=create_site().test_client()
            home=client.get('/');self.assertEqual(home.status_code,200)
            self.assertIn(b'https://forge.example.invalid/Stories/Stories',home.data)
            self.assertIn(b'https://demo.storiesonhand.com',home.data)
            self.assertEqual(client.get('/api/session').status_code,404)
            notice=client.get('/disclaimer');self.assertEqual(notice.status_code,200)
            self.assertIn(b'otherwise unlawful activity',notice.data)
            self.assertIn(b'/ai-disclosure',home.data)
            disclosure=client.get('/ai-disclosure');self.assertEqual(disclosure.status_code,200)
            self.assertIn(b'code, tests, documentation, interface design',disclosure.data)
            self.assertIn(b'independent human code review',disclosure.data)
            self.assertEqual(client.post('/api/requests',json={}).status_code,404)

    def test_secret_bearing_repository_urls_are_rejected(self):
        for url in ('http://forge.example.invalid','https://user:private@forge.example.invalid','https://forge.example.invalid/?token=private','https://forge.example.invalid/with space','https://forge.example.invalid:bad'):
            with patch.dict(os.environ,{'PROJECT_REPOSITORY_URL':url}),self.assertRaises(ValueError):create_site()
