import sqlite3
from datetime import date
import json
import time
import unittest
from contextlib import closing
from unittest.mock import patch

from storiesonhand_core import release_timing
from storiesonhand_core import movie_availability
from storiesonhand_core.acquisition import Jobs, assess
import test_worker_concurrency as worker_fixture


class StreamingWindowTests(unittest.TestCase):
    def test_only_current_matching_regional_streams_fill_missing_dates(self):
        market={'flatrate':[{'provider_id':8}]}
        item={'kind':'movie','regionalReleaseDates':{}}
        policy={'window':'home','country':'US'}
        def observe(country='US',identity=42,status='Released',providers=market):
            row={'id':identity,'status':status,'watch/providers':{'results':{country:providers}}}
            movie_availability.record_streaming(item['regionalReleaseDates'],row,'42',1704067200)
        observe('GB');observe(identity=43);observe(status='Planned');observe(providers={'buy':[{'provider_id':8}]})
        self.assertTrue(movie_availability.waiting(item,policy,date(2024,1,1)))
        observe()
        self.assertTrue(movie_availability.waiting(item,policy,date(2023,12,31)))
        self.assertIsNone(movie_availability.waiting(item,policy,date(2024,1,1)))
        self.assertIn('streaming confirmed',movie_availability.card_timing(item,policy,date(2024,1,1))['message'])
        item['regionalReleaseDates']['US']={'home':'2030-01-01'}
        observe()
        self.assertTrue(movie_availability.waiting(item,policy,date(2024,1,1)))

class ReleaseDelayTests(unittest.TestCase):
    def test_wait_for_publication_age_by_protocol(self):
        item = {'kind': 'movie', 'title': 'Fictional Flight', 'year': '2023',
                '_releaseDelays': {'usenet': 60, 'torrent': 0}}
        release = {'title': 'Fictional Flight 2023 2160p WEB-DL', 'protocol': 'usenet',
                   'published': 1000, 'size': 18 * 1024**3}
        with patch('storiesonhand_core.release_timing.time.time', return_value=4599):
            result = assess(release, item, {})
            self.assertTrue(result['selectable'])
            self.assertFalse(result['eligible'])
            self.assertIn('Waiting for release age', ' '.join(result['reasons']))
            self.assertTrue(assess(dict(release, protocol='torrent', seeders=2), item, {})['eligible'])
        with patch('storiesonhand_core.release_timing.time.time', return_value=4600):
            self.assertTrue(assess(release, item, {})['eligible'])
            self.assertFalse(assess(dict(release, published=None), item, {})['eligible'])

    def test_defaults_persistence_and_validation(self):
        with closing(sqlite3.connect(':memory:')) as db:
            Jobs(db)
            self.assertEqual(release_timing.read(db), {'usenet': 0, 'torrent': 0})
            chosen = {'usenet': 10080, 'torrent': 90}
            release_timing.save(db, chosen)
            for invalid in [True, -1, 1.2, 10081, '1']:
                with self.assertRaises(ValueError):
                    release_timing.save(db, dict(chosen, usenet=invalid))
            self.assertEqual(release_timing.read(db), chosen)

    def test_publication_requires_timezone(self):
        self.assertEqual(release_timing.published_at('2023-01-01T01:00:00+01:00'),
                         release_timing.published_at('2023-01-01T00:00:00Z'))
        self.assertIsNone(release_timing.published_at('2023-01-01'))


class TimingWorkflowTests(unittest.TestCase):
    setUp = worker_fixture.WorkerConcurrencyTests.setUp
    finish = worker_fixture.WorkerConcurrencyTests.finish
    post = worker_fixture.WorkerConcurrencyTests.post

    def state(self):
        return self.db.execute('SELECT state,message FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()

    def test_admin_delay_worker_resumes_once_due_without_calling_indexer_twice(self):
        self.assertEqual(self.post('/api/admin/release-delays',{'usenet':1,'torrent':0}).status_code,200)
        settings=self.client.get('/api/admin/settings',base_url=self.url).get_json()
        self.assertEqual(settings['releaseDelays'],{'usenet':1,'torrent':0})
        clock=time.time()
        release=dict(self.release_data,published=clock,fetched=clock)
        def search(item,unit,**kwargs):
            return [dict(release,assessment=assess(release,item,unit))],1
        with patch.object(self.engine.services,'search',side_effect=search) as lookup, \
                patch.object(self.engine.services,'submit',return_value='sabnzbd:fictional') as submit, \
                patch('storiesonhand_web.storage.require_free'),patch('time.time',return_value=clock) as now:
            self.engine.tick()
            self.assertEqual(self.state()[0],'waiting',self.state()[1])
            self.assertIn('Waiting for release age',self.state()[1])
            now.return_value=clock+59
            self.engine.tick()
            submit.assert_not_called()
            now.return_value=clock+60
            self.engine.tick()
            self.assertEqual(self.state()[0],'downloading',self.state()[1])
            submit.assert_called_once()
            lookup.assert_called_once()

    def test_movie_window_respects_region_and_setting_changes_wake_only_its_wait(self):
        self.assertEqual(self.post('/api/admin/movie-window',{'window':'home','country':'gb'}).status_code,200)
        metadata=dict(self.item,releaseYears=['2024'],releaseDatesCheckedAt=time.time(),
                      regionalReleaseDates={'US':{'home':'2020-01-01'},'GB':{'cinema':'2020-01-01'}})
        with self.db:
            self.db.execute('UPDATE catalog SET metadata=? WHERE id=?',(json.dumps(metadata),self.catalog))
        with patch.object(self.engine.services,'search',return_value=([],1)) as search:
            self.engine.tick()
            search.assert_not_called()
            self.assertEqual(tuple(self.state()),('waiting','Waiting for a confirmed digital or physical release date in GB.'))
            self.assertEqual(self.post('/api/admin/release-delays',{'usenet':60,'torrent':60}).status_code,200)
            self.assertEqual(self.state()[0],'waiting')
            self.assertEqual(self.post('/api/admin/movie-window',{'window':'cinema','country':'GB'}).status_code,200)
            self.assertEqual(self.state()[0],'retrying')
            self.engine.tick()
            search.assert_called_once()

    def test_home_fallback_keeps_future_dates_and_rejects_cinema_only(self):
        from storiesonhand_core import movie_availability as movie
        from datetime import date
        day=date(2026,12,29)
        rule=movie.validate(dict(window='home',country='gb',fallbackCountry='nl'))
        dates={'GB':{'cinema':'1970-04-03'},'NL':{'cinema':'1970-04-03'}}
        film={'kind':'movie','regionalReleaseDates':dates}
        self.assertTrue(movie.waiting(film,rule,day))
        dates['NL']['home']='2026-12-29'
        self.assertIsNone(movie.waiting(film,rule,day))
        self.assertIn('NL',movie.card_timing(film,rule,day)['message'])
        dates['GB']['home']='2027-01-01'
        self.assertIn('GB',movie.waiting(film,rule,day))
        with self.assertRaises(ValueError):movie.validate(dict(rule,fallbackCountry='GB'))

    def test_regional_dates_and_boundaries(self):
        groups=[{'iso_3166_1':'GB','release_dates':[
            {'type':1,'release_date':'2020-01-01T00:00:00Z'},
            {'type':3,'release_date':'2021-03-04T00:00:00Z'},
            {'type':4,'release_date':'2021-05-04T00:00:00Z'},
            {'type':5,'release_date':'2021-05-01T00:00:00Z'}]}]
        dates=movie_availability.regional_dates(groups)
        self.assertEqual(dates,{'GB':{'cinema':'2021-03-04','home':'2021-05-01'}})
        item={'kind':'movie','regionalReleaseDates':dates}
        settings={'country':'GB','window':'home'}
        self.assertIn('2021-05-01',movie_availability.waiting(item,settings,today=date(2021,4,30)))
        self.assertIsNone(movie_availability.waiting(item,settings,today=date(2021,5,1)))

    def test_changed_policy_before_client_submission_holds_and_releases_cached_choice(self):
        choice=dict(self.release_data,published=time.time())
        def search(item,unit,**kwargs):
            return [dict(choice,assessment=assess(choice,item,unit))],1
        def tighten(*_args):
            self.assertEqual(self.post('/api/admin/release-delays',{'usenet':180,'torrent':0}).status_code,200)
        with patch.object(self.engine.services,'search',side_effect=search) as lookup, \
                patch.object(self.engine.services,'submit',return_value='sabnzbd:fictional') as submit:
            with patch('storiesonhand_web.storage.require_free',side_effect=tighten):
                self.engine.tick()
            self.assertEqual(self.state()[0],'waiting',self.state()[1])
            submit.assert_not_called()
            self.assertEqual(self.post('/api/admin/release-delays',{'usenet':0,'torrent':0}).status_code,200)
            with patch('storiesonhand_web.storage.require_free'):
                self.engine.tick()
            self.assertEqual(self.state()[0],'downloading',self.state()[1])
            submit.assert_called_once()
            lookup.assert_called_once()

    def test_timing_settings_require_administrator_and_validate_input(self):
        for endpoint,invalid in [('release-delays',{'usenet':-1,'torrent':0}),('movie-window',{'window':'all','country':'US'})]:
            self.assertEqual(self.post('/api/admin/'+endpoint,invalid).status_code,400)
            response=self.app.test_client().post('/api/admin/'+endpoint,json=invalid,base_url=self.url)
            self.assertIn(response.status_code,(401,403))
