import sqlite3
import unittest

from storiesonhand_core.acquisition import SCHEMA
from storiesonhand_core.activity import activity_jobs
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


class ActivityEndpointTests(unittest.TestCase):
    setUp=fixture.VisibilityTests.setUp
    tearDown=fixture.VisibilityTests.tearDown
    get=fixture.VisibilityTests.get

    def test_admin_only_and_invalid_filters_rejected(self):
        self.assertEqual(self.get('/api/admin/activity').status_code,403)
        for query in ('kind=invalid','status=invalid','page=bad'):
            self.assertEqual(self.get('/api/admin/activity?'+query,True).status_code,400)
        data=self.get('/api/admin/activity',True).json
        self.assertEqual(data['jobGroups']['pageSize'],10)
        self.assertEqual(data['jobGroups']['status'],'current')
        self.assertNotIn('jobs',data)
