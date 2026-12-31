"""Release ordering, cumulative urgency, bounded checks and private-account guards."""
from pathlib import Path
import json,os,secrets,tempfile,threading,unittest
from unittest.mock import Mock,patch
from storiesonhand_web.updates import ReleaseUpdates,validate_manifest,version_key,MAXIMUM,FEED
from storiesonhand_web.app import create_app
from storiesonhand_web.public_site import create_site
from storiesonhand_web.demo import create_demo
from owner_fixture import owner_proof

def manifest(*rows):
    return validate_manifest({'channel':'latest','releases':[{'version':version,'severity':severity,'date':'2026-11-29','changes':['Fictional release change']} for version,severity in rows]})

class UpdateTests(unittest.TestCase):
    def manager(self,version='1.0.0-beta.1',**kwargs):
        with patch.dict(os.environ,STORIESONHAND_VERSION=version):return ReleaseUpdates({'disable_background':True},**kwargs)

    def test_version_order_is_numeric_and_stable_follows_prereleases(self):
        versions=['1.0.0-alpha.9','1.0.0-beta.2','1.0.0-beta.10','1.0.0-rc.1','1.0.0','1.0.1-alpha.1','2.0.0']
        self.assertEqual(sorted(versions,key=version_key),versions)
        for value in ('development','1.0','v1.0.0','1.0.0-beta.1-extra','1.0.0\n',None):self.assertIsNone(version_key(value))

    def test_cumulative_urgency_includes_skipped_security_release(self):
        manager=self.manager();manager.manifest=manifest(('1.0.0-beta.3','normal'),('1.0.0-beta.2','security'))
        value=manager.snapshot();self.assertEqual((value['status'],value['severity']),('update','security'));self.assertEqual(len(value['changes']),2)

    def test_current_ahead_and_unknown_do_not_claim_an_update(self):
        for installed,expected in [('1.0.0','current'),('2.0.0','ahead'),('development','unknown')]:
            manager=self.manager(installed);manager.manifest=manifest(('1.0.0','normal'));self.assertEqual(manager.snapshot()['status'],expected)
        self.assertEqual(self.manager().snapshot()['status'],'unknown')

    def test_failed_check_keeps_known_security_update_but_never_false_green(self):
        manager=self.manager('1.0.0');manager.manifest=manifest(('1.0.1','security'));manager.error=True
        self.assertEqual(manager.snapshot()['severity'],'security');self.assertEqual(manager.snapshot()['status'],'update')
        manager.manifest=manifest(('1.0.0','normal'));self.assertEqual(manager.snapshot()['status'],'unknown')

    def test_full_local_archive_and_compatible_public_feed(self):
        releases=[dict(version='0.9.'+str(i),date='2026-12-01',severity='normal',changes=['Fictional change']) for i in range(80)]
        data=dict(channel='latest',releases=releases)
        with self.assertRaises(ValueError):validate_manifest(data)
        local=validate_manifest(data,max_entries=1000)
        self.assertEqual(len(local['releases']),80)
        with patch('storiesonhand_web.updates.bundled_manifest',return_value=local):
            feed=create_site().test_client().get('/updates.json')
        self.assertLessEqual(len(feed.data),MAXIMUM)
        rows=validate_manifest(feed.json)['releases']
        self.assertEqual(len(rows),60)
        self.assertEqual(rows[0]['version'],'0.9.79')

    def test_history_only_includes_installed_or_older_bundled_releases(self):
        manager=self.manager('1.0.0');manager.local=manifest(('1.0.1','normal'),('1.0.0','normal'),('0.9.0','normal'))
        self.assertEqual([r['version'] for r in manager.snapshot()['history']],['1.0.0','0.9.0'])

    def test_bundled_release_matches_publication(self):
        from storiesonhand_web.updates import bundled_manifest
        notes = Path(__file__).resolve().parents[1]/'assets'/'release_notes.json'
        self.assertEqual(bundled_manifest()['releases'][0], json.loads(notes.read_bytes())['releases'][0])

    def test_manifest_limits_and_plain_structured_notes(self):
        good=manifest(('1.0.0','normal'));self.assertEqual(validate_manifest(good),good)
        for mutate in (lambda d:d.update(channel='beta'),lambda d:d.update(releases=[]),lambda d:d['releases'].append(d['releases'][0]),lambda d:d['releases'][0].update(severity='critical'),lambda d:d['releases'][0].update(date='invalid'),lambda d:d['releases'][0].update(changes=['x'*501])):
            bad=json.loads(json.dumps(good));mutate(bad)
            with self.assertRaises((ValueError,TypeError,KeyError)):validate_manifest(bad)

    def test_one_background_check_and_refresh_rate_limit(self):
        clock=[0];manager=self.manager(clock=lambda:clock[0]);started=threading.Event();release=threading.Event();done=threading.Event()
        def fetch():started.set();release.wait(3);done.set();return manifest(('1.0.0','normal'))
        with patch.object(manager,'fetch',side_effect=fetch) as call:
            manager.status(refresh=True);self.assertTrue(started.wait(1))
            for _ in range(10):self.assertTrue(manager.status(refresh=True)['checking'])
            self.assertEqual(call.call_count,1);release.set();self.assertTrue(done.wait(1))
            # Acquire the worker lock before inspecting a completed result.
            for _ in range(100):
                if not manager.snapshot()['checking']:break
                threading.Event().wait(.005)
            manager.status(refresh=True);self.assertEqual(call.call_count,1)

    def test_checks_disabled_in_fixtures_and_failures_do_not_leak_exception(self):
        manager=self.manager()
        with patch.object(manager,'fetch',side_effect=RuntimeError('PRIVATE-SENTINEL')) as fetch:
            manager.status();fetch.assert_not_called();manager.check()
        self.assertNotIn('PRIVATE-SENTINEL',json.dumps(manager.snapshot()));self.assertTrue(manager.snapshot()['checkFailed'])

    def test_success_uses_six_hour_cache_and_failure_cooldown(self):
        clock=[100];manager=self.manager(clock=lambda:clock[0]);manager.config={};manager.last_success=100;manager.last_attempt=100
        with patch('storiesonhand_web.updates.threading.Thread') as thread:
            clock[0]=200;manager.status();thread.assert_not_called()
            clock[0]=21700;manager.status();thread.assert_called_once()
        manager=self.manager(clock=lambda:clock[0]);manager.config={};manager.last_attempt=clock[0]
        with patch('storiesonhand_web.updates.threading.Thread') as thread:manager.status();thread.assert_not_called()

    def test_fetch_is_fixed_anonymous_no_redirect_and_size_bounded(self):
        manager=self.manager();response=Mock(status_code=200,headers={});response.__enter__=Mock(return_value=response);response.__exit__=Mock(return_value=False)
        session=Mock();session.__enter__=Mock(return_value=session);session.__exit__=Mock(return_value=False);session.get.return_value=response
        response.raw.read1.side_effect=[json.dumps(manifest(('1.0.0','normal'))).encode(),b'']
        with patch('storiesonhand_web.updates.requests.Session',return_value=session):self.assertEqual(manager.fetch()['channel'],'latest')
        self.assertFalse(session.trust_env);args=session.get.call_args;self.assertEqual(args.args,(FEED,));self.assertFalse(args.kwargs['allow_redirects']);self.assertEqual(set(args.kwargs['headers']),{'Accept','Accept-Encoding','User-Agent'});self.assertEqual(args.kwargs['headers']['Accept-Encoding'],'identity')
        response.raw.read1.side_effect=[b'x'*(MAXIMUM+1)]
        with patch('storiesonhand_web.updates.requests.Session',return_value=session),self.assertRaises(ValueError):manager.fetch()
        response.headers={'Content-Encoding':'gzip'};response.raw.read1.reset_mock()
        with patch('storiesonhand_web.updates.requests.Session',return_value=session),self.assertRaises(ValueError):manager.fetch()
        response.raw.read1.assert_not_called()

    def test_trickling_body_stops_at_total_deadline(self):
        manager=self.manager();response=Mock(status_code=200,headers={});response.__enter__=Mock(return_value=response);response.__exit__=Mock(return_value=False);response.raw.read1.return_value=b'x'
        session=Mock();session.__enter__=Mock(return_value=session);session.__exit__=Mock(return_value=False);session.get.return_value=response
        with patch('storiesonhand_web.updates.requests.Session',return_value=session),patch('storiesonhand_web.updates.time.monotonic',side_effect=[0,1,7,11]),self.assertRaises(TimeoutError):manager.fetch()
        self.assertEqual(response.raw.read1.call_count,2);response.__exit__.assert_called_once()
        response.status_code=302
        with patch('storiesonhand_web.updates.requests.Session',return_value=session),self.assertRaises(ValueError):manager.fetch()

    def test_authenticated_member_can_read_but_anonymous_cannot_start_checks(self):
        with tempfile.TemporaryDirectory() as directory:
            config={'data_dir':directory,'public_url':'https://fictional.invalid','session_secret':secrets.token_urlsafe(40),'owner':{'username':'Fictional'},'disable_background':True}
            app=create_app(config,catalog=Mock());self.addCleanup(lambda:app.extensions['video_library_work'].executor.shutdown(wait=True));client=app.test_client()
            with client.get('/settings/updates',base_url=config['public_url']) as page:
                self.assertEqual(page.status_code,200)
            with patch.object(app.extensions['updates'],'status',return_value={'status':'unknown'}) as status:
                self.assertEqual(client.get('/api/updates?refresh=1',base_url=config['public_url']).status_code,401);status.assert_not_called()
                with client.session_transaction(base_url=config['public_url']) as session:session.update(user_id=1,owner_session=owner_proof(config),csrf='fictional')
                self.assertEqual(client.get('/api/updates',base_url=config['public_url']).status_code,200);status.assert_called_once_with(refresh=False)

    def test_site_exposes_only_public_manifest_and_demo_never_checks_network(self):
        result=create_site().test_client().get('/updates.json');self.assertEqual(result.status_code,200);self.assertEqual(validate_manifest(result.json),result.json)
        with patch('storiesonhand_web.updates.requests.Session') as network:
            result=create_demo().test_client().get('/api/updates?refresh=1');self.assertEqual(result.status_code,200);self.assertTrue(result.json['readOnly']);network.assert_not_called()
