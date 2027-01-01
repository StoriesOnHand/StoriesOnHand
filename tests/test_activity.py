import sqlite3
import tempfile
import unittest
from pathlib import Path

from storiesonhand_core.acquisition import Jobs, SCHEMA
from storiesonhand_core.activity import activity_details, activity_jobs
from storiesonhand_core.client_observation import ABSENCE_WINDOW, CHECKING, MISSING, OUTAGE, clear, observe
import test_request_visibility as fixture


class ActivityTests(unittest.TestCase):
    def setUp(self):
        self.db=sqlite3.connect(':memory:');self.db.row_factory=sqlite3.Row
        self.db.executescript('CREATE TABLE catalog(id INTEGER PRIMARY KEY,title TEXT,kind TEXT);'+SCHEMA)

    def tearDown(self):self.db.close()

    def title(self,title,kind='tv',states=('queued',)):
        identity=self.db.execute('INSERT INTO catalog(title,kind) VALUES(?,?)',(title,kind)).lastrowid
        for n,state in enumerate(states):self.job(identity,str(n),state)
        return identity

    def job(self,identity,unit,state,detached=0):
        self.db.execute('INSERT INTO acquisition_job(catalog_id,unit_key,unit,state,updated,detached) VALUES(?,?,?,?,?,?)',
                        (identity,unit,'{}',state,'2026-01-01T12:00:00Z',detached))

    def test_job_history_only_exposes_valid_managed_seed_minimum(self):
        from storiesonhand_core.job_history import install, history
        import json
        self.title('Fixture',states=('available',))
        install(self.db)
        for minutes,release,client,expected in (
            (43200,3,'qbittorrent:gather-1-3',43200),
            (1,3,'qbittorrent:gather-1-3',1),
            (43200,3,'qbittorrent-shared:fixture',None),
            (43200,2,'qbittorrent:gather-1-3',None),
            (True,3,'qbittorrent:gather-1-3',None),
            (0,3,'qbittorrent:gather-1-3',None)):
            unit=json.dumps(dict(_managedSeed=dict(minutes=minutes,release=release,hash='private-value')))
            self.db.execute('UPDATE acquisition_job SET unit=?,selected_release=3,client_id=?',(unit,client))
            result=history(self.db,{})['items'][0]
            self.assertEqual(result['seedMinimumMinutes'],expected)
            self.assertNotIn('private-value',json.dumps(result))
            self.assertNotIn('qbittorrent',json.dumps(result))

    def test_history_upgrade_privacy_and_rollback(self):
        from storiesonhand_core.job_history import install, history
        self.title("Pilot’s 100%_show")
        install(self.db)
        install(self.db)
        self.assertEqual(history(self.db, {})['items'][0]['events'], [])
        self.title('Other', 'book')
        self.assertEqual(history(self.db, {})['total'], 1)
        self.assertEqual(history(self.db, {'q':"pilot's 100%_"})['total'], 1)
        self.db.execute("UPDATE acquisition_job SET state='searching',message='private',client_id='private'")
        self.db.commit()
        self.db.execute("UPDATE acquisition_job SET state='failed'")
        self.db.rollback()
        self.db.execute("UPDATE acquisition_job SET selected_release=123")
        self.db.execute("UPDATE acquisition_job SET state='downloading', progress=45")
        self.db.execute("UPDATE acquisition_job SET state='downloading', progress=62")
        job=history(self.db, {'q':'#1','status':'active'})['items'][0]
        self.assertEqual(job['percent'],62)
        self.assertNotIn('private',str(job))
        self.assertEqual([(e['state'],e['selected']) for e in job['events']],
                         [('downloading',0),('searching',1),('searching',0)])
        self.db.execute('UPDATE acquisition_job SET detached=1')
        self.assertEqual(history(self.db,{'status':'detached'})['items'][0]['state'],'detached')
        self.db.execute('DELETE FROM acquisition_job')
        self.assertEqual(self.db.execute('SELECT count(*) FROM video_job_event').fetchone()[0],0)

    def test_history_bounds_and_reused_identity(self):
        from storiesonhand_core.job_history import install, history
        install(self.db)
        self.title('Season',states=['queued']*13)
        self.assertEqual(history(self.db,{'page':2})['items'][0]['id'],1)
        for i in range(10002):
            self.db.execute("UPDATE acquisition_job SET selected_release=? WHERE id=1",(i,))
        self.assertEqual(self.db.execute('SELECT count(*) FROM video_job_event').fetchone()[0],10000)
        self.assertTrue(history(self.db,{'q':'#1'})['items'][0]['more'])
        last=history(self.db,{'q':'#1','eventPage':400})['items'][0]
        self.assertFalse(last['more'])
        self.assertEqual(len(last['events']),25)
        self.db.execute("INSERT OR REPLACE INTO acquisition_job(id,catalog_id,unit_key,unit,state,updated) VALUES(1,1,'s01e02','{}','blocked','now')")
        self.assertEqual(len(history(self.db,{'status':'attention'})['items'][0]['events']),1)

    def test_groups_all_units_before_pagination_and_keeps_completed_out_of_current(self):
        identity=self.title('A long series',states=['available']*85+['downloading']*4+['waiting']*11)
        self.title('Finished film','movie',['available'])
        for n in range(12):self.title('Other series '+str(n))
        data=activity_jobs(self.db)
        self.assertEqual((data['total'],len(data['items']),data['pages']),(13,10,2))
        row=data['items'][0];self.assertEqual(row['catalog_id'],identity)
        self.assertEqual((row['total'],row['ready'],row['active'],row['waiting']),(100,85,4,11))
        second=activity_jobs(self.db,page=2)
        self.assertEqual(len(second['items']),3)
        self.assertFalse({r['catalog_id'] for r in data['items']}&{r['catalog_id'] for r in second['items']})
        self.assertEqual(activity_jobs(self.db,status='completed')['items'][0]['title'],'Finished film')

    def test_filters_combine_and_search_treats_sql_wildcards_literally(self):
        self.title('100% Orbit_One','anime',['blocked','available'])
        self.title('100 Orbit Two','tv',['waiting'])
        self.title('Quiet Atlas','book',['available'])
        self.assertEqual(activity_jobs(self.db,status='attention',kind='anime',query='%')['total'],1)
        self.assertEqual(activity_jobs(self.db,kind='book')['total'],0)
        self.assertEqual(activity_jobs(self.db,status='all',kind='book')['total'],1)
        self.assertEqual(activity_jobs(self.db,query="' OR 1=1 --")['total'],0)
        self.assertEqual(activity_jobs(self.db,query='orbit_')['total'],1)
        self.assertEqual(activity_jobs(self.db,status='waiting')['total'],1)

    def test_detached_and_expanded_jobs_do_not_inflate_totals(self):
        identity=self.title('Orbit Nine',states=['available']*4)
        self.job(identity,'title','expanded');self.job(identity,'old','failed',1)
        data=activity_jobs(self.db,status='completed')
        self.assertEqual(data['items'][0]['total'],4)
        self.assertEqual(data['stateCounts'],[{'state':'available','count':4}])
    def test_problem_reference_job_lookup_keeps_the_full_title_group(self):
        identity=self.title('Fictional series',states=['blocked','available']);self.title('Another series')
        job=self.db.execute('SELECT id FROM acquisition_job WHERE catalog_id=? LIMIT 1',(identity,)).fetchone()[0]
        result=activity_jobs(self.db,status='all',query='#'+str(job));self.assertEqual(result['total'],1);self.assertEqual(result['items'][0]['total'],2)
        self.db.execute('UPDATE acquisition_job SET detached=1 WHERE id=?',(job,))
        self.assertEqual(activity_jobs(self.db,status='all',query='job #'+str(job))['total'],0)

    def test_ongoing_parent_keeps_monitoring_visible_without_inventing_an_extra_episode(self):
        identity=self.title('Ongoing',states=['available']*5)
        self.job(identity,'title','monitoring')
        row=activity_jobs(self.db)['items'][0]
        self.assertEqual((row['total'],row['ready'],row['state']),(5,5,'monitoring'))
        self.assertTrue(row['monitoring'])
        self.assertEqual(activity_jobs(self.db,status='completed')['total'],0)
        self.assertEqual(activity_jobs(self.db,status='waiting')['total'],1)

    def test_page_bounds_unknown_states_and_empty_results(self):
        self.title('Needs a check',states=['future-state'])
        self.assertEqual(activity_jobs(self.db)['items'][0]['state'],'attention')
        self.assertEqual(activity_jobs(self.db,page=999)['page'],1)
        self.assertEqual(activity_jobs(self.db,page=-5)['page'],1)
        self.assertEqual(activity_jobs(self.db,query='absent')['items'],[])
        for args in ({'page':'bad'},{'status':'invalid'}):
            with self.assertRaises(ValueError):activity_jobs(self.db,**args)

    def test_detail_page_is_bounded_and_does_not_expose_client_identity(self):
        identity=self.title('Orbit Nine',states=['available']*15)
        self.job(identity,'s01e09','blocked')
        self.job(identity,'old','removed')
        self.db.execute("UPDATE acquisition_job SET client_id='sabnzbd:private-marker',progress=42 WHERE state='blocked'")
        data=activity_details(self.db,identity)
        self.assertEqual((data['total'],data['pages'],len(data['items'])),(16,2,12))
        first=data['items'][0]
        self.assertEqual((first['label'],first['client'],first['percent']),('S01E09','SABnzbd',42))
        self.assertNotIn('private-marker',str(data))
        self.assertEqual(len(activity_details(self.db,identity,page=999)['items']),4)

    def test_client_absence_requires_two_samples_and_survives_restart(self):
        with tempfile.TemporaryDirectory() as directory:
            path=Path(directory)/'fixture.db'
            def connect():
                db=sqlite3.connect(path)
                db.row_factory=sqlite3.Row
                return db
            def job(db):
                return db.execute('SELECT * FROM acquisition_job').fetchone()
            db=connect()
            try:
                Jobs(db)
                db.execute("""INSERT INTO acquisition_job(catalog_id,unit_key,unit,state,updated,progress,client_id,selected_release)
                    VALUES(1,'title','{}','downloading','demo',28,'sabnzbd:example','{}')""")
                db.execute("INSERT INTO acquisition_transfer_estimate VALUES(1,'sabnzbd:example',100,300)")
                db.commit()
                observe(db,job(db),'missing',stamp=100)
                self.assertEqual(job(db)['message'],CHECKING)
                self.assertIsNone(db.execute('SELECT job_id FROM acquisition_transfer_estimate').fetchone())
                observe(db,job(db),'missing',stamp=101)
                self.assertEqual(job(db)['state'],'downloading')
                observe(db,job(db),'unreachable',stamp=120)
                self.assertEqual(job(db)['message'],OUTAGE)
                observe(db,job(db),'missing',stamp=140)
                self.assertEqual(job(db)['state'],'downloading')
                clear(db,job(db))
                observe(db,job(db),'missing',stamp=200)
                self.assertEqual(job(db)['state'],'downloading')
            finally:
                db.close()
            db=connect()
            try:
                observe(db,job(db),'missing',stamp=200+ABSENCE_WINDOW)
                result=job(db)
                self.assertEqual((result['state'],result['message']),('blocked',MISSING))
                self.assertEqual((result['progress'],result['client_id'],result['selected_release']),
                                 (28,'sabnzbd:example','{}'))
            finally:
                db.close()


class ActivityEndpointTests(unittest.TestCase):
    setUp=fixture.VisibilityTests.setUp
    tearDown=fixture.VisibilityTests.tearDown
    get=fixture.VisibilityTests.get

    def test_seed_status_requires_owner_receipt_and_only_reads(self):
        import json
        from unittest.mock import patch,MagicMock
        from storiesonhand_core.library import Library
        from storiesonhand_core.job_history import install
        from storiesonhand_web.services import ServiceError
        item=dict(kind='movie',title='Fixture',ref='tmdb:movie:111',provider='tmdb',providerId='111')
        cid=Library(self.db).catalog(kind='movie',provider='tmdb',provider_id='111',title='Fixture',metadata=item)
        Jobs(self.db)
        install(self.db)
        unit=dict(_managedSeed=dict(release=5,hash='a'*40,minutes=30))
        with self.db:
            self.db.execute("""INSERT INTO acquisition_job(id,catalog_id,unit_key,unit,state,selected_release,
                client_id,updated) VALUES(22,?,'title',?,'available',5,'qbittorrent:gather-22-5','fixture')""",
                (cid,json.dumps(unit)))
        url='/api/admin/activity/history/22/seed-status'
        engine=self.app.extensions['engine']
        session=MagicMock()
        qb=self.enterContext(patch.object(engine.services,'qb',return_value=(session,'https://fixture.invalid')))
        self.assertEqual(self.get(url).status_code,403)
        engine.config['_managed_seeds']=False
        self.assertIn('turned off',self.get(url,True).json['message'])
        qb.assert_not_called()
        engine.config['_managed_seeds']=True
        response=session.get.return_value
        response.status_code=200
        row=dict(hash='a'*40,category='gather',tags='gather-22-5',state='stalledUP',completion_on=100,
                 seeding_time=1800,progress=1,save_path='private')
        response.json.return_value=[row]
        for edits,expected in [({},'Stalled'),(dict(state='uploading'),'Waiting'),
                (dict(state='stoppedUP'),'Time checks passed'),(dict(seeding_time_limit=60),'30 of 60'),
                (dict(completion_on=0),'Cannot verify')]:
            row.update(edits)
            result=self.get(url,True)
            self.assertIn(expected,result.json['message'])
            for secret in ('private','a'*40,'gather-22'):
                self.assertNotIn(secret,result.text)
        response.json.return_value=[row,row]
        self.assertEqual(self.get(url,True).status_code,400)
        response.json.return_value=[]
        self.assertIn('missing',self.get(url,True).json['message'])
        with patch.object(engine.services,'qb',side_effect=ServiceError('private')):
            self.assertEqual(self.get(url,True).status_code,400)
        def change():
            with self.db:self.db.execute("UPDATE acquisition_job SET detached=1 WHERE id=22")
            return [row]
        response.json.side_effect=change
        self.assertEqual(self.get(url,True).status_code,400)
        qb.reset_mock()
        self.assertEqual(self.get(url,True).status_code,400)
        qb.assert_not_called()
        session.post.assert_not_called()

    def test_seed_review_is_scoped_read_only_and_never_rearms_cleanup(self):
        import json
        from unittest.mock import patch,MagicMock
        from storiesonhand_core.library import Library
        from storiesonhand_core.job_history import install
        from storiesonhand_web.services import ServiceError
        item=dict(kind='movie',title='Fixture',ref='tmdb:movie:111',provider='tmdb',providerId='111')
        cid=Library(self.db).catalog(kind='movie',provider='tmdb',provider_id='111',title='Fixture',metadata=item)
        Jobs(self.db)
        install(self.db)
        unit=dict(_managedSeed=dict(release=5,hash='a'*40,cleanupAttempt=10))
        with self.db:
            self.db.execute("""INSERT INTO acquisition_job(id,catalog_id,unit_key,unit,state,selected_release,
                client_id,updated) VALUES(22,?,'title',?,'available',5,'qbittorrent:gather-22-5','fixture')""",
                (cid,json.dumps(unit)))
        url='/api/admin/activity/history/22/seed-review'
        def ack(token,csrf='fixture',client=None):
            return (client or self.admin).post(url,base_url='https://gather.test',json={'receipt':token},
                headers={'X-CSRF-Token':csrf})
        services=self.app.extensions['engine'].services
        session=MagicMock()
        qb=self.enterContext(patch.object(services,'qb',return_value=(session,'https://fixture.invalid')))
        self.assertEqual(self.get(url).status_code,403)
        qb.assert_not_called()
        row=dict(hash='a'*40,category='gather',tags='gather-22-5')
        response=session.get.return_value
        response.status_code=200
        for invalid in ([row,row],[dict(row,hash='b'*40)],[dict(row,category='personal')],[dict(row,tags='changed')]):
            response.json.return_value=invalid
            self.assertEqual(self.get(url,True).status_code,400)
        response.json.side_effect=[[],[row]]
        self.assertEqual(self.get(url,True).status_code,400)
        response.json.side_effect=None
        with patch.object(services,'qb',side_effect=ServiceError('private')):
            failed=self.get(url,True)
            self.assertEqual(failed.status_code,400)
            self.assertNotIn('private',failed.text)
        response.json.return_value=[]
        result=self.get(url,True)
        self.assertEqual(result.json['status'],'absent')
        self.assertNotIn('a'*40,result.text)
        receipt=result.json['receipt']
        self.assertEqual(ack(receipt,client=self.member).status_code,403)
        self.assertGreaterEqual(ack(receipt,csrf='bad').status_code,400)
        self.assertEqual(ack('fake').status_code,400)
        with self.db:self.db.execute("UPDATE acquisition_job SET updated='changed' WHERE id=22")
        self.assertEqual(ack(receipt).status_code,400)
        response.json.return_value=[row]
        result=self.get(url,True)
        self.assertEqual(result.json['status'],'present')
        receipt=result.json['receipt']
        self.assertEqual(ack(receipt).status_code,200)
        self.assertEqual(ack(receipt).status_code,400)
        session.post.assert_not_called()
        self.assertEqual(self.get('/api/admin/activity/history?status=attention',True).json['total'],0)
        saved=json.loads(self.db.execute('SELECT unit FROM acquisition_job WHERE id=22').fetchone()[0])
        self.assertEqual(saved['_managedSeed']['cleanupAttempt'],10)
        self.assertTrue(saved['_managedSeed']['reviewedAt'])
        self.assertEqual(self.db.execute("SELECT count(*) FROM account_audit WHERE event='seed-cleanup-reviewed'").fetchone()[0],1)

    def test_admin_only_and_invalid_filters_rejected(self):
        url='/api/admin/activity/history'
        self.assertEqual(self.get(url).status_code,403)
        self.assertEqual(self.get(url+'?status=invalid',True).status_code,400)
        self.assertEqual(self.get(url,True).status_code,200)
        self.assertEqual(self.get('/api/admin/activity').status_code,403)
        self.assertEqual(self.get('/api/admin/activity/1').status_code,403)
        self.assertEqual(self.get('/api/admin/activity/1?page=bad',True).status_code,400)
        for query in ('kind=invalid','status=invalid','page=bad'):
            self.assertEqual(self.get('/api/admin/activity?'+query,True).status_code,400)
        data=self.get('/api/admin/activity',True).json
        self.assertEqual(data['jobGroups']['pageSize'],10)
        self.assertEqual(data['jobGroups']['status'],'current')
        self.assertNotIn('jobs',data)
