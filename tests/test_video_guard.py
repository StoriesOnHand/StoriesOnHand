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
        self.job = dict(catalog_id=4, unit_key='title', unit='{}')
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
