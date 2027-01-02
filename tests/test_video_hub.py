"""Exercise the built video UI only against a disposable real application."""
import os
import secrets
import tempfile
import unittest
from pathlib import Path

from werkzeug.security import generate_password_hash
from storiesonhand_web.app import create_app


class VideoHub(unittest.TestCase):
    def test_original_logo(self):
        from storiesonhand_web.public_site import create_site
        static = Path(__file__).resolve().parents[1]/'storiesonhand_web'/'static'
        client = create_site().test_client()
        self.assertEqual(client.get('/').data.count(b'/site-assets/stories-mark.png'), 1)
        square = (static/'stories-icon.png').read_bytes()
        self.assertIn(b'/soh-39f99e6c.png',client.get('/').data)
        for path in ('/site-assets/spark.svg','/icons/soh-39f99e6c.png','/hub-mark.svg?v=sparkle','/soh-39f99e6c.png','/apple-touch-icon.png','/apple-touch-icon-precomposed.png','/assets/hub/hub-mark.svg'):
            with client.get(path) as icon:
                self.assertEqual(icon.data,square)
        self.assertEqual(client.get('/favicon.ico').data[22:],square)
        with client.get('/site-assets/stories-mark.png') as logo:
            self.assertEqual(logo.data, (static/'stories-mark.png').read_bytes())
        self.assertIn('/soh-39f99e6c.png', (static/'hub/index.html').read_text(encoding='utf8'))

    def test_video_upgrade_and_return_to_original_store(self):
        import json
        import sqlite3
        from contextlib import closing
        from unittest.mock import patch
        from storiesonhand_core.library import Library, Principal
        from storiesonhand_web.python_upgrade import DB, prepare

        with tempfile.TemporaryDirectory() as folder, patch.dict(os.environ, STORIESONHAND_VIDEO_ONLY='1'):
            root=Path(folder)
            original,config,candidate=root/'original',root/'config',root/'candidate'
            config.mkdir()
            password=secrets.token_urlsafe(24)
            origin='http://127.0.0.1'
            settings=dict(public_url=origin,session_secret=secrets.token_urlsafe(40),
                          owner=dict(username='fixture',password_hash=generate_password_hash(password)),
                          disable_background=True,engine=dict(test_library=folder))
            (config/'settings.json').write_text(json.dumps(settings))

            def boot(data):
                client=create_app(dict(settings,data_dir=str(data))).test_client()
                self.assertEqual(client.get('/api/requests',base_url=origin).status_code,401)
                csrf=client.get('/api/session',base_url=origin).json['csrf']
                login=client.post('/api/login',base_url=origin,json=dict(username='fixture',password=password),
                                  headers={'Origin':origin,'X-CSRF-Token':csrf})
                self.assertEqual(login.status_code,200)
                with client.get('/requests',base_url=origin) as page:
                    self.assertIn(b'/assets/hub/static/',page.data)
                response=client.get('/api/requests',base_url=origin)
                self.assertEqual(response.status_code,200)
                return response.data

            self.assertNotIn(b'Fixture Voyage',boot(original))
            with closing(sqlite3.connect(original/DB)) as db,db:
                db.row_factory=sqlite3.Row
                library=Library(db)
                item=dict(kind='movie',title='Fixture Voyage',ref='tmdb:movie:943211',provider='tmdb',providerId='943211')
                cid=library.catalog(kind='movie',provider='tmdb',provider_id='943211',title=item['title'],metadata=item)
                request=library.request(Principal(1,True,True),cid)
                db.execute("DELETE FROM engine_setting WHERE key IN ('video-first-id','video-startup-v1')")
                db.executemany('INSERT OR REPLACE INTO engine_setting VALUES(?,?)',
                               [('enabled','true'),('release-feed-enabled','true'),('video-retry-minutes','47')])
            before=(original/DB).read_bytes()
            self.assertFalse(candidate.exists())
            self.assertEqual(prepare(original,config)['request'],1)
            self.assertFalse(candidate.exists())
            self.assertEqual(prepare(original,config,candidate)['request'],1)
            for _ in range(2):
                self.assertIn(b'Fixture Voyage',boot(candidate/'data'))
                with closing(sqlite3.connect(candidate/'data'/DB)) as db:
                    flags=dict(db.execute('SELECT key,value FROM engine_setting'))
                    self.assertEqual(flags['video-first-id'],str(request+1))
                    self.assertEqual(flags['new-video-only'],'true')
                    self.assertEqual((flags['enabled'],flags['release-feed-enabled']),('false','false'))
                    self.assertEqual(flags['video-retry-minutes'],'47')
                    self.assertEqual(db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)
                    self.assertEqual(db.execute('PRAGMA integrity_check').fetchone()[0],'ok')
            self.assertEqual((original/DB).read_bytes(),before)
            self.assertIn(b'Fixture Voyage',boot(original))
            with closing(sqlite3.connect(original/DB)) as db:
                self.assertEqual(dict(db.execute('SELECT key,value FROM engine_setting'))['enabled'],'true')

    def test_authenticated_routes(self):
        from unittest.mock import patch
        for mode in ('0', '1'):
            with self.subTest(video_only=mode), patch.dict(os.environ, STORIESONHAND_VIDEO_ONLY=mode):
                self.check_routes(mode == '1')

    def check_routes(self, video_only):
        with tempfile.TemporaryDirectory() as root:
            origin = 'http://127.0.0.1'
            password = secrets.token_urlsafe(24)
            config = dict(data_dir=root, public_url=origin, session_secret=secrets.token_urlsafe(40),
                          owner=dict(username='fixture', password_hash=generate_password_hash(password)),
                          disable_background=True, engine=dict(test_library=root))
            if video_only:
                config['indexer_connector']=dict(url='https://connector.invalid',api_key='private-fixture')
                config['engine']['existing_root']=root
                config['existing_inventory']={f'tmdb:movie:{i}':[f'{i}.mkv'] for i in range(4)}
                config['existing_inventory'].update({'tmdb:tv:99:s01e01':['1.mkv'],'tmdb:tv:99:s02e01':['2.mkv']})
            client = create_app(config).test_client()
            def get(path):
                response = client.get(path, base_url=origin)
                self.addCleanup(response.close)
                self.assertEqual(response.status_code, 200, path)
                return response
            def check_login():
                login_page = get('/').data
                mark = b'/assets/stories-mark.png'
                if video_only:
                    self.assertIn(mark, login_page)
                    self.assertIn(b'/soh-39f99e6c.png',login_page)
                    self.assertEqual(get(mark.decode()).mimetype, 'image/png')
                self.assertNotIn(b'/assets/hub/', login_page.replace(mark, b''))
            check_login()
            if video_only:
                self.assertIn(b'/help#sign-in',get('/login').data)
                self.assertIn(b'SOH-FEED-DIRECT',get('/help').data)
                self.assertIn('sections',get('/api/help').json)
                for asset in ('/help-assets/center.css','/help-assets/help-ui.js','/brand-assets/stories-mark.png','/help/guide.md'):
                    self.assertTrue(get(asset).data)

            square = get('/assets/stories-icon.png').data
            for legacy in ('/icons/soh-39f99e6c.png','/hub-mark.svg?v=sparkle','/assets/hub/hub-mark.svg','/soh-39f99e6c.png'):
                self.assertEqual(get(legacy).data, square)
            self.assertEqual(get('/apple-touch-icon.png').data, square)
            self.assertEqual(get('/favicon.ico').data[22:], square)
            wordmark = get('/assets/stories-wordmark.png')
            self.assertEqual(wordmark.mimetype, 'image/png')
            self.assertTrue(wordmark.data.startswith(b'\x89PNG'))
            if video_only:
                for retired in ('/offline-audiobooks/', '/offline-audiobooks/worker.js',
                                '/assets/audiobookshelf-ui.js', '/assets/vendor/pdfjs/pdf.min.mjs',
                                '/api/account/reading-devices','/api/opds'):
                    with client.get(retired,base_url=origin) as response:
                        self.assertEqual(response.status_code,404,retired)
                with client.get('/assets/brand.css', base_url=origin) as unrelated:
                    self.assertEqual(unrelated.status_code, 404)
            csrf = get('/api/session').json['csrf']
            login = client.post('/api/login', base_url=origin, json=dict(username='fixture', password=password),
                                headers={'Origin': origin, 'X-CSRF-Token': csrf})
            self.assertEqual(login.status_code, 200)
            session = get('/api/session').json
            self.assertTrue(session['user']['admin'])
            if video_only:
                from unittest.mock import patch
                from storiesonhand_web.catalog import Catalog
                def chart(path,**params):
                    offset=params.get('page',1)*20
                    return dict(results=[dict(id=500+i,title='Chart '+str(i),genre_ids=[28],popularity=100-i)
                                         for i in range(offset,offset+20)])
                with patch('storiesonhand_web.spotlight.discover',return_value=[]):
                    self.assertEqual(get('/api/discover/spotlight?kind=movie').json['items'],[])
                with patch.object(Catalog,'tmdb',side_effect=chart):
                    from storiesonhand_web import spotlight
                    original=spotlight.ranked
                    def ranked(catalog,mode,kinds):
                        with patch.object(catalog,'tmdb_key','fixture'):return original(catalog,mode,kinds)
                    with patch.object(spotlight,'ranked',side_effect=ranked):
                        cards=get('/api/discover/spotlight?kind=movie&chart=top').json['items']
                        self.assertEqual(len({c['catalogId'] for c in cards}),50)
                        self.assertTrue(all(c['kind']=='movie' and 'Action' in c['genres'] for c in cards))
                def save(path,body):
                    return client.post('/api/admin/'+path,base_url=origin,json=body,headers={'Origin':origin,'X-CSRF-Token':session['csrf']})
                settings=get('/api/admin/settings')
                self.assertTrue(get('/api/admin/naming').json['preview']['sampleOnly'])
                self.assertEqual(get('/api/admin/migration/seerr').status_code,200)
                self.assertEqual(get('/api/updates').status_code,200)
                summary=get('/api/admin/effective-settings')
                self.assertEqual(summary.json,dict(initial_setup_required=settings.json['setupRequired'],
                    engine=dict(import_mode='shared-library' if settings.json['sharedLibrary'] else 'isolated')))
                self.assertIn('attachment',summary.headers['Content-Disposition'])
                self.assertNotIn(b'private-fixture',settings.data)
                self.assertTrue(settings.json['searchConnector']['legacy'])
                self.assertTrue(get('/api/admin/video-indexers').json['legacyConnected'])
                self.assertTrue(settings.json['searchConnector']['feedSupported'])
                config.pop('indexer_connector',None)
                config['_direct']=[dict(enabled=True)]
                status=get('/api/admin/settings').json['searchConnector']
                self.assertTrue(status['configured'])
                self.assertFalse(status['feedSupported'])
                self.assertEqual(save('release-feed',{'enabled':True}).status_code,400)
                config['_direct']=[dict(enabled=True,type='torznab')]
                self.assertTrue(get('/api/admin/settings').json['searchConnector']['feedSupported'])
                config['_direct']=[]
                self.assertEqual(save('movie-window',{'country':'GB','fallbackCountry':'NL','window':'home'}).status_code,200)
                self.assertEqual(get('/api/admin/settings').json['movieWindow']['fallbackCountry'],'NL')
                self.assertEqual(save('movie-window',{'country':'US','window':'cinema'}).status_code,400)
                self.assertEqual(save('movie-window',{'country':'US','window':'home'}).status_code,200)
                import sqlite3
                from contextlib import closing
                from storiesonhand_core.library import Library
                with closing(sqlite3.connect(Path(root,'gather.sqlite3'))) as db, db:
                    db.row_factory=sqlite3.Row
                    lib=Library(db)
                    for i,title in enumerate(['Absent','Blocked','First',"John's title"]):
                        item=dict(kind='movie',provider='tmdb',providerId=str(i),title=title,ref=f'tmdb:movie:{i}')
                        cid=lib.catalog(kind='movie',provider='tmdb',provider_id=str(i),title=title,metadata=item)
                        if i:Path(root,f'{i}.mkv').write_bytes(b'fixture')
                        if i==1:db.execute("INSERT INTO blocked_title VALUES(?,?,'today')",(item['ref'],cid))
                url='/api/library?view=available&per_page=1'
                first=get(url).json
                self.assertEqual([x['title'] for x in first['items']],['First'])
                self.assertTrue(first['hasMore'])
                second=get(url+'&page=2').json
                resume=url+'&page=2&cursor='+first['nextCursor']
                self.assertEqual(get(resume).json,second)
                self.assertEqual(client.get(resume+'bad',base_url=origin).status_code,400)
                self.assertEqual(client.get(resume+'&kind=tv',base_url=origin).status_code,400)
                self.assertFalse(second['hasMore'])
                self.assertEqual(second['items'][0]['title'],"John's title")
                self.assertNotIn('paths',second['items'][0])
                self.assertEqual(get(url+'&q=John%E2%80%99s').json['items'],second['items'])
                self.assertEqual(get(url+'&kind=tv').json['items'],[])
                self.assertFalse(second['items'][0]['requestedByYou'])
                from storiesonhand_core.library import Principal
                with closing(sqlite3.connect(Path(root,'gather.sqlite3'))) as db, db:
                    db.row_factory=sqlite3.Row
                    Library(db).request(Principal(1,True,True),cid)
                requests='/api/requests?page=1&q=Johns'
                match=get(requests).json['items'][0]
                self.assertEqual(match['state'],'available')
                self.assertFalse(match.get('canStart'))
                self.assertEqual(get(requests+'&status=ready').json['total'],1)
                self.assertEqual(get(requests+'&status=saved').json['total'],0)
                Path(root,'3.mkv').unlink()
                self.assertEqual(get(requests+'&status=ready').json['total'],0)
                self.assertEqual(get(requests+'&status=saved').json['total'],1)
                with closing(sqlite3.connect(Path(root,'gather.sqlite3'))) as db, db:
                    db.row_factory=sqlite3.Row
                    lib=Library(db)
                    show=dict(kind='tv',provider='tmdb',providerId='99',title='Fictional Series',ref='tmdb:tv:99',
                              seasonList=[dict(number=n,episodeCount=1) for n in (0,1,2)])
                    series=lib.catalog(kind='tv',provider='tmdb',provider_id='99',title=show['title'],metadata=show)
                    lib.request(Principal(1,True,True),series)
                    show2=dict(kind='tv',provider='cinemeta',providerId='tt1234567',title='Demo series',ref='cinemeta:tv:tt1234567')
                    keyed=lib.catalog(kind='tv',provider='cinemeta',provider_id='tt1234567',title=show2['title'],metadata=show2)
                from unittest.mock import patch
                meta=dict(name='Demo series',id='tt1234567',genres=['Drama'],videos=[
                    dict(season=0,episode=1),dict(season=2,episode=8,name='The crossing')])
                with patch('storiesonhand_web.keyless.fetch',return_value={'meta':meta}):
                    found=get(f'/api/catalog/{keyed}/seasons?inventory=1').json['items']
                    self.assertEqual(found[1]['missingCount'],1)
                    self.assertEqual([(v['number'],v['episodeCount']) for v in found],[(0,None),(2,None)])
                    page=get(f'/api/catalog/{keyed}/episodes?season=2').json
                    self.assertFalse(page['canMonitor'])
                    self.assertEqual(page['items'][0]['name'],'The crossing')
                seasons=get(f'/api/catalog/{series}/seasons?inventory=1').json['items']
                self.assertEqual([s['available'] for s in seasons],[[],[1],[1]])
                url='/api/requests?page=1&q=Fictional'
                complete=get(url+'&status=ready').json['items'][0]
                self.assertEqual((complete['state'],complete['ready'],complete['total']),('available',2,2))
                Path(root,'2.mkv').unlink()
                incomplete=get(url+'&status=saved').json['items'][0]
                self.assertEqual((incomplete['ready'],incomplete['total']),(1,2))
                self.assertEqual(get(url+'&status=ready').json['total'],0)
            self.assertTrue(Path(root, 'gather.sqlite3').is_file())
            expected = ({'movies':True, 'tv':True, 'anime':True} if video_only else
                        {'movies':False, 'books':True, 'illustrated':True})
            self.assertEqual(get('/api/admin/settings').json['catalogs'], expected)
            prefs = get('/api/preferences').json
            from storiesonhand_web.keyless import SHELVES
            for selection in (','.join(sorted(SHELVES)), '', 'j-drama,c-drama'):
                result=client.post('/api/preferences',base_url=origin,headers={
                    'Origin':origin,'X-CSRF-Token':session['csrf']},json=dict(
                    videoShelves=selection,recommendationsEnabled=True,hideRequested=False))
                self.assertEqual(result.status_code,200)
                self.assertEqual(get('/api/preferences').json['videoShelves'],selection)
            def save_mode(mode):
                return client.post('/api/preferences', base_url=origin, headers={
                    'Origin': origin, 'X-CSRF-Token': session['csrf']}, json=dict(
                        interfaceMode=mode, recommendationsEnabled=prefs['recommendationsEnabled'],
                        hideRequested=prefs['hideRequested']))
            self.assertEqual(save_mode('simple').status_code, 200)
            self.assertEqual(get('/api/preferences').json.get('interfaceMode'), 'simple')
            self.assertEqual(save_mode('invalid').status_code, 400)
            self.assertEqual(get('/api/preferences').json['interfaceMode'], 'simple')
            for route in ('/', '/search?q=fixture', '/discover', '/library', '/watchlist', '/requests', '/calendar', '/wanted', '/releases', '/issues', '/settings'):
                page = get(route)
                self.assertIn(b'/assets/hub/static/', page.data, route)
                self.assertTrue(page.cache_control.no_store)
                self.assertTrue(page.cache_control.private)
            # A missing build must not turn browser navigation into a loop.
            from unittest.mock import patch
            with patch.object(client.application, '_static_folder', root):
                for route in ('/', '/watchlist', '/library'):
                    for method in (client.get, client.head):
                        response = method(route, base_url=origin, headers={'Accept': 'text/html'})
                        self.assertEqual(response.status_code, 503)
                        self.assertIsNone(response.location)
                        self.assertTrue(response.cache_control.no_store)
                        if method == client.get:
                            self.assertIn(b'npm run build', response.data)
            self.assertTrue(session['user']['canRequest'])
            self.assertEqual(client.post('/api/logout', base_url=origin, json={}, headers={
                'Origin': origin, 'X-CSRF-Token': session['csrf']}).status_code, 200)
            check_login()

    def test_einstein_and_regional_movie_dates(self):
        from storiesonhand_web.catalog import Catalog
        from storiesonhand_core.movie_availability import card_timing
        from datetime import date
        tv = Catalog.video(None, dict(media_type='tv', id=42, name='Einstein', first_air_date='2027-02-12'))
        settings = dict(window='announced', country='US')
        today = date(2027, 1, 1)
        self.assertEqual(card_timing(tv, settings, today)['message'], 'Premieres 2027-02-12')
        self.assertEqual(card_timing(tv, settings, date(2027, 2, 12))['message'], 'Premiered 2027-02-12')
        movie = dict(kind='movie', regionalReleaseDates={'US': {'cinema':'2026-11-12', 'home':'2027-01-15'},
                                                         'GB': {'home':'2026-12-01'}})
        self.assertIn('US home release 2027-01-15', card_timing(movie, settings, today)['message'])
        self.assertNotIn('Waiting', card_timing(movie, settings, today)['message'])
        settings['window']='home'
        self.assertIn('Waiting', card_timing(movie, settings, today)['message'])
        self.assertNotIn('Waiting', card_timing(movie, settings, date(2027, 1, 15))['message'])
        self.assertIn('confirmed', card_timing(dict(kind='movie'), settings, today)['message'])
