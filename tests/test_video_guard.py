import sqlite3
import unittest
from unittest.mock import patch
from datetime import date
from storiesonhand_web import video_guard as guard


class VideoGuard(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(':memory:')
        self.addCleanup(self.db.close)
        self.db.execute('CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT)')
        self.job = dict(id=1,catalog_id=4, unit_key='title', unit='{}')
        self.movie = dict(kind='movie',regionalReleaseDates={'US':{'cinema':'2000-01-01'}})

    @patch.object(guard,'today',return_value=date(2026,1,2))
    def test_windows(self, _):
        for action in ('search','submit'):
            with self.assertRaises(guard.ServiceError):
                guard.reserve(self.db,self.job,self.movie,action)
        self.movie['regionalReleaseDates']['US']['home']='2026-01-03'
        self.assertTrue(guard.waiting(self.db,self.movie,{}))
        self.movie['regionalReleaseDates']['US']['home']='2026-01-02'
        self.assertIsNone(guard.waiting(self.db,self.movie,{}))
        for kind in ('tv','anime'):
            unit={'airDate':'2026-01-02'}
            self.assertIsNone(guard.waiting(self.db,dict(kind=kind),unit))
            for late in ({},{'airDate':'2026-01-03'}):
                self.assertTrue(guard.waiting(self.db,dict(kind=kind),dict(_pack=[unit,late])))

    def test_recreated_episode_waits_only_until_original_deadline(self):
        from storiesonhand_core.acquisition import Jobs
        self.db.executescript('''
            CREATE TABLE acquisition_job(id,catalog_id,unit_key,message,selected_release,state,detached,
                updated,scope_key,language_key);
            CREATE TABLE job_subscription(job_id,request_id);
            CREATE TABLE acquisition_release(id,job_id,rejected,failed_at,fingerprint);
            INSERT INTO acquisition_job VALUES
              (1,4,'s01e01','The download client reported a failed copy.',9,'waiting',1,'a','','en'),
              (2,4,'s01e01','This request is cooling down.',NULL,'waiting',0,'z','','en'),
              (3,4,'s01e02','This request is cooling down.',NULL,'waiting',0,'a','','en'),
              (4,4,'s01e01','Manual review',NULL,'manual',0,'a','','fr');
            INSERT INTO acquisition_release VALUES (9,1,1,1000,'bad'),(10,1,0,NULL,'good');
            INSERT INTO job_subscription VALUES (2,7),(3,8);
            INSERT INTO engine_setting VALUES ('video-retry-minutes','5'),
              ('video-attempt:4:s01e01:failure','1000.5'),
              ('video-attempt:4:s01e02:search','1000'),
              ('video-attempt:4:s01e02:submit','1020');
        ''')
        self.assertEqual(guard.retry_details(self.db,7),
                         [dict(unit='S01E01',reason='Retry cooldown',retryAt=1301)])
        for instant, queued in [(1300,[]),(1301,[2]),(1320,[2,3])]:
            with patch.object(guard.time,'time',return_value=instant):
                guard.wake_waiters(self.db,'b')
            self.assertEqual([r[0] for r in self.db.execute(
                "SELECT id FROM acquisition_job WHERE state='queued' ORDER BY id")],queued)
        jobs = Jobs.__new__(Jobs)
        jobs.db = self.db
        self.assertEqual(jobs.previous_failures(2),{'bad'})
        self.assertEqual(jobs.previous_failures(3),set())
        self.assertEqual(jobs.previous_failures(4),set())

    def test_attempts(self):
        self.movie['regionalReleaseDates']['US']['home']='2000-01-01'
        def attempt(action):
            with self.db:
                guard.reserve(self.db,self.job,self.movie,action)
        with patch.object(guard.time,'time',return_value=100):
            attempt('search')
            attempt('submit')
        self.assertEqual(guard.minutes(self.db),360)
        self.db.execute("insert into engine_setting values('video-retry-minutes','5')")
        self.db.commit()
        with patch.object(guard.time,'time',return_value=399):
            for action in ('search','submit'):
                with self.assertRaises(guard.ServiceError):
                    attempt(action)
        with patch.object(guard.time,'time',return_value=400):
            attempt('search')
            guard.mark(self.db,self.job,'failure')
            with self.assertRaises(guard.ServiceError):
                attempt('submit')

    def test_collection_cutoff(self):
        from storiesonhand_web.engine import Engine
        self.db.row_factory = sqlite3.Row
        self.db.executescript('''
            INSERT INTO engine_setting VALUES ('enabled','true'),('video-first-id','8');
            CREATE TABLE collection_request_member(request_id);
            CREATE TABLE request(id,catalog_id);
            CREATE TABLE job_subscription(job_id,request_id);
            CREATE TABLE request_approval(request_id,state);
            INSERT INTO request VALUES(7,70),(8,80),(9,90);
            INSERT INTO collection_request_member VALUES(7),(8),(9);
            INSERT INTO request_approval VALUES(9,'pending');
        ''')
        with patch('storiesonhand_web.engine.Jobs.enqueue') as enqueue:
            Engine.enqueue_collections(None,self.db)
            enqueue.assert_called_once_with(8,80)
