import json
import os
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import MagicMock, patch

from storiesonhand_web.arr_transfers import transfer
from storiesonhand_web.video_guard import retry_details


class Transfers(unittest.TestCase):
    def test_unambiguous_receipts_only_and_preserve_ratio(self):
        root=Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(patch.dict(os.environ,SOH_LEGACY_CONFIG_ROOT=str(root)))
        (root/'sonarr').mkdir()
        history=sqlite3.connect(root/'sonarr/sonarr.db')
        history.executescript("""
            CREATE TABLE History(DownloadId,SeriesId,Date,EventType);
            CREATE TABLE Series(Id,Title);
            INSERT INTO Series VALUES(1,'Series A'),(2,'Series B');
        """)
        with history:
            for digest,title in [('a',1),('b',1),('b',2),('c',2)]:
                history.execute('INSERT INTO History VALUES(?,?,?,1)',(digest*40,title,'2026-01-01'))
        history.close()
        db=sqlite3.connect(':memory:')
        self.addCleanup(db.close)
        db.execute('CREATE TABLE engine_setting(key PRIMARY KEY,value)')
        cfg={'_managed_seeds':True,'_seed_minutes':43200,'download_clients':{'qbittorrent':{}}}
        services=MagicMock()
        session=MagicMock()
        services.qb.return_value=session,'https://fixture.invalid'
        services.qb_submission_lookup.return_value=[dict(hash=h*40,state='stoppedUP' if h=='c' else 'stalledUP',
            ratio_limit=1.5,seeding_time_limit=-2,inactive_seeding_time_limit=-2,
            category='tv',progress=1,seeding_time=86400) for h in 'abcd']
        session.post.return_value.status_code=200
        report=transfer(db,cfg,services,{'apply':False})
        self.assertEqual(report['unmatched'],2)
        self.assertEqual(report['items'][0]['remainingSeconds'],29*86400)
        self.assertEqual(db.execute('SELECT count(*) FROM engine_setting').fetchone()[0],0)
        transfer(db,cfg,services,{'apply':True})
        session.post.assert_not_called()
        report=transfer(db,cfg,services,{'apply':True,'seedGoals':True})
        self.assertEqual(db.execute('SELECT count(*) FROM engine_setting').fetchone()[0],2)
        self.assertNotIn('a'*40,json.dumps(report))
        session.post.assert_called_once()
        data=session.post.call_args.kwargs['data']
        self.assertEqual((data['hashes'],data['ratioLimit'],data['shareLimitsMode'],data['shareLimitAction']),
                         ('a'*40,1.5,'MatchAll','Stop'))

    def test_retry_scoped_to_requested_episode(self):
        db=sqlite3.connect(':memory:')
        self.addCleanup(db.close)
        db.executescript("""
            CREATE TABLE engine_setting(key PRIMARY KEY,value);
            CREATE TABLE acquisition_job(id,catalog_id,unit_key,message,selected_release,state,detached);
            CREATE TABLE job_subscription(job_id,request_id);
            CREATE TABLE acquisition_release(id,job_id,rejected);
            INSERT INTO engine_setting VALUES('video-attempt:1:s01e01:failure','1000');
            INSERT INTO acquisition_job VALUES(1,1,'s01e01','SABnzbd could not complete this copy.',2,'waiting',0);
            INSERT INTO job_subscription VALUES(1,9);
            INSERT INTO acquisition_release VALUES(2,1,1);
        """)
        self.assertEqual(retry_details(db,8),[])
        self.assertEqual(retry_details(db,9),[dict(unit='S01E01',reason='Incomplete Usenet copy',retryAt=22600)])
        db.execute("UPDATE acquisition_job SET message='This copy does not provide the requested audio or subtitle language. Waiting 30 minutes before retrying.'")
        self.assertEqual(retry_details(db,9),[dict(unit='S01E01',reason='Audio or subtitle language mismatch',retryAt=22600)])
        self.assertEqual(retry_details(db,8),[])
