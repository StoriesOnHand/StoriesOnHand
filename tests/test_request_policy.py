import copy,json,sqlite3,tempfile,threading,time,unittest
from pathlib import Path
from unittest.mock import patch
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.accounts import Accounts
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core import request_policy as policy


class RequestPolicyTests(unittest.TestCase):
    def setUp(self):
        self.db=sqlite3.connect(':memory:');self.library=Library(self.db)
        Accounts(self.db,{'username':'owner'})
        with self.db:self.db.execute("INSERT INTO gather_user(id,username,display_name) VALUES(2,'member','Member')")
        self.member=Principal(2,True);self.admin=Principal(1,True,True)
        self.items=[self.library.catalog(kind='book',provider='fixture',provider_id=str(i),title='Fictional '+str(i),metadata={'kind':'book'}) for i in range(5)]
    def tearDown(self):self.db.close()
    def configure(self,limit=0,approval=False):
        value=copy.deepcopy(policy.DEFAULT);value['weeklyLimits']['book']=limit;value['approvalRequired']=approval
        policy.save(self.db,self.admin,0,value)
    def test_imported_rules_are_additive_and_share_series_quota(self):
        from storiesonhand_core.imported_video_policy import add,source_policy
        from storiesonhand_core.schema import apply
        apply(self.db)
        quotas={'movieQuotaLimit':None,'movieQuotaDays':None,'globalMovieQuotaLimit':2,'globalMovieQuotaDays':7,
                'tvQuotaLimit':1,'tvQuotaDays':3}
        self.assertIsNone(source_policy(2,quotas))
        self.assertIsNone(source_policy(8,quotas))
        self.assertIsNone(source_policy(32,dict(quotas,tvQuotaDays='3')))
        imported=source_policy(32|256|4096|131072,quotas)
        self.assertEqual(imported['quotas']['movie'],{'limit':2,'days':7})
        self.assertFalse(add(self.db,1,imported))
        with self.db:
            self.assertTrue(add(self.db,2,imported))
            self.assertFalse(add(self.db,2,source_policy(0,quotas)))
        movie,tv,anime=[self.library.catalog(kind=k,provider='fixture',provider_id=k,title=k) for k in ('movie','tv','anime')]
        self.configure(approval=True)
        self.assertEqual(policy.state(self.db,self.library.request(self.member,movie)),'pending')
        with self.assertRaises(PermissionError):self.library.request(self.member,movie,variant='4k')
        self.configure()
        first={'mode':'selected','seasons':[1],'knownMax':2,'futureSeasons':False}
        second=dict(first,seasons=[2])
        request_id=self.library.request(self.member,tv,season_policy=first)
        self.assertEqual(policy.state(self.db,request_id),'pending')
        policy.decide(self.db,self.admin,request_id,'approved')
        with self.assertRaisesRegex(PermissionError,'review additions'):
            self.library.request(self.member,tv,season_policy=second)
        from storiesonhand_core.seasons import SeasonRequests
        self.assertEqual(SeasonRequests(self.db).get(request_id),first)
        with self.assertRaisesRegex(ValueError,'3-day series limit'):
            self.library.request(self.member,anime,variant='4k',season_policy=first)
        with self.assertRaisesRegex(ValueError,'Choose specific seasons'):
            self.library.request(self.member,anime,variant='4k',season_policy={'mode':'all','includeSpecials':True})
        with self.assertRaisesRegex(ValueError,'Choose specific seasons'):
            self.library.request(self.member,anime,variant='4k')
        self.assertTrue(policy.allowed(self.db,self.library.request(self.member,self.items[0])))
        self.assertTrue(policy.allowed(self.db,self.library.request(self.admin,movie,variant='4k')))

    def test_imported_season_budget_counts_scope_not_episode_count(self):
        from storiesonhand_core.imported_video_policy import add,source_policy
        from storiesonhand_core.schema import apply
        apply(self.db)
        imported=source_policy(32|512,{'movieQuotaLimit':0,'tvQuotaLimit':2,'tvQuotaDays':5})
        comic,series,anime=[self.library.catalog(kind=k,provider='fixture',provider_id=k,title=k) for k in ('comic','tv','anime')]
        with self.db:self.assertTrue(add(self.db,2,imported))
        scope={'mode':'selected','seasons':[],'knownMax':3,'futureSeasons':False,'episodes':{'1':[1,2,3]}}
        self.library.request(self.member,series,season_policy=scope)
        self.library.request(self.member,series,season_policy=dict(scope,episodes={'1':[4],'2':[1]}))
        self.assertEqual(self.db.execute('SELECT sum(seasons) FROM imported_series_budget').fetchone()[0],2)
        with self.assertRaisesRegex(ValueError,'5-day series limit'):
            self.library.request(self.member,anime,season_policy=dict(scope,seasons=[0],episodes={}))
        self.library.request(self.member,comic)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],2)

    def test_reviewed_lifetime_usage_carries_over_without_fabricating_rolling_dates(self):
        from storiesonhand_core.imported_video_policy import add,source_policy
        from storiesonhand_core.schema import apply
        apply(self.db)
        lifetime={'limit':3,'days':0,'used':2,'restricted':False}
        imported=source_policy(32,{'movie':lifetime,'tv':lifetime},effective=True)
        self.assertEqual(imported['quotas']['movie']['sourceUsed'],2)
        self.assertEqual(imported['quotas']['series']['sourceUsed'],2)
        rolling=source_policy(32,{'movie':dict(lifetime,days=5),'tv':lifetime},effective=True)
        self.assertNotIn('sourceUsed',rolling['quotas']['movie'])
        with self.db:self.assertTrue(add(self.db,2,imported))
        def title(kind,key):return self.library.catalog(kind=kind,provider='fixture',provider_id=key,title=key)
        self.library.request(self.member,title('movie','first'))
        with self.assertRaisesRegex(ValueError,'lifetime movie limit'):
            self.library.request(self.member,title('movie','second'))
        scope={'mode':'selected','seasons':[1],'knownMax':2,'futureSeasons':False}
        self.library.request(self.member,title('tv','first show'),season_policy=scope)
        with self.assertRaisesRegex(ValueError,'lifetime series limit'):
            self.library.request(self.member,title('anime','second show'),season_policy=scope)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],2)
    def test_rolling_source_usage_expires_and_never_doubles_on_reimport(self):
        from storiesonhand_core import imported_video_policy as rules
        from storiesonhand_core.schema import apply
        from datetime import datetime,timezone
        from unittest.mock import patch
        apply(self.db)
        stamp=1800000000
        def source(i,kind,age,**extra):
            return dict(id=i,type=kind,status=2,createdAt=datetime.fromtimestamp(stamp-age,timezone.utc).isoformat(),**extra)
        rows=[source(1,'movie',86400),source(2,'tv',86400,seasons=[{'seasonNumber':1},{'seasonNumber':2}]),
              source(3,'movie',3600,ignoreQuota=True),dict(source(4,'movie',10),status=3),source(5,'movie',172800)]
        effective=dict(movie=dict(limit=1,days=2,used=1,restricted=True),tv=dict(limit=2,days=2,used=2,restricted=True))
        imported=rules.source_policy(32,effective,effective=True)
        self.assertEqual(list(rules.reconcile_usage(imported,effective,rows,stamp)),[])
        with self.db:
            self.assertTrue(rules.add(self.db,2,imported))
            self.assertFalse(rules.add(self.db,2,imported))
        scope={'mode':'selected','seasons':[1],'knownMax':2,'futureSeasons':False}
        with patch.object(rules.time,'time',return_value=stamp):
            summary=rules.preview(imported)
            self.assertNotIn('expirations',summary['quotas']['movie'])
            self.assertEqual(summary['quotas']['series']['sourceUsed'],2)
            with self.assertRaisesRegex(ValueError,'2-day movie'):
                rules.check(self.db,2,imported,{'movie'},{'movie':1},'standard',stamp,False)
            with self.assertRaisesRegex(ValueError,'2-day series'):
                rules.reserve_seasons(self.db,2,imported['quotas']['series'],None,scope,existing_whole=False)
        with patch.object(rules.time,'time',return_value=stamp+86400):
            rules.check(self.db,2,imported,{'movie'},{'movie':1},'standard',stamp+86400,False)
            rules.reserve_seasons(self.db,2,imported['quotas']['series'],None,scope,existing_whole=False)
        for bad in [rows[:1],rows+rows,[dict(rows[0],createdAt='invalid')]]:
            policy=rules.source_policy(32,effective,effective=True)
            self.assertIn('series',list(rules.reconcile_usage(policy,effective,bad,stamp)))
            self.assertNotIn('expirations',policy['quotas']['series'])

    def test_4k_approval_and_pending_capacity(self):
        value=copy.deepcopy(policy.DEFAULT)
        value.update(approve4k=True,pendingLimit=1)
        policy.save(self.db,self.admin,0,value)
        movies=[self.library.catalog(kind='movie',provider='fixture',provider_id=str(i),title='Example') for i in range(2)]
        ordinary=self.library.request(self.member,movies[0])
        first=self.library.request(self.member,movies[0],variant='4k')
        self.assertTrue(policy.allowed(self.db,ordinary))
        self.assertEqual(policy.state(self.db,first),'pending')
        self.assertEqual(first,self.library.request(self.member,movies[0],variant='4k'))
        with self.assertRaisesRegex(ValueError,'awaiting approval'):
            self.library.request(self.member,movies[1],variant='4k')
        policy.decide(self.db,self.admin,first,'approved')
        second=self.library.request(self.member,movies[1],variant='4k')
        self.assertEqual(policy.state(self.db,second),'pending')
        policy.save(self.db,self.admin,0,{'approvalRequired':False,'weeklyLimits':value['weeklyLimits']})
        self.assertEqual(policy.settings(self.db)['pendingLimit'],1)
    def test_competing_4k_requests_cannot_exceed_pending_limit(self):
        with tempfile.TemporaryDirectory() as directory:
            path=Path(directory)/'fictional.sqlite'
            seed=sqlite3.connect(path)
            lib=Library(seed)
            ids=[lib.catalog(kind='movie',provider='fixture',provider_id=str(i),title='Example') for i in range(2)]
            policy.save(seed,self.admin,0,dict(copy.deepcopy(policy.DEFAULT),approve4k=True,pendingLimit=1))
            seed.close()
            def submit(identity):
                db=sqlite3.connect(path,timeout=5)
                try:
                    lib=Library(db)
                    barrier.wait(timeout=5)
                    return lib.request(self.member,identity,variant='4k')
                except ValueError as error:
                    if 'awaiting approval' not in str(error):raise
                    return None
                finally:db.close()
            from concurrent.futures import ThreadPoolExecutor
            barrier=threading.Barrier(2)
            with ThreadPoolExecutor(2) as pool:
                results=list(pool.map(submit,ids))
            self.assertEqual(sum(i is not None for i in results),1)

    def test_reservation_uses_the_same_rolling_boundary_as_usage(self):
        config=copy.deepcopy(policy.DEFAULT)
        config['weeklyLimits']['book']=1
        config['periodDays']['book']=3
        policy.save(self.db,self.admin,0,config)
        start=1_700_000_000.0
        with patch('storiesonhand_core.request_policy.time.time',return_value=start):
            self.library.request(self.member,self.items[0])
        with patch('storiesonhand_core.request_policy.time.time',return_value=start+3*86400-0.1):
            self.assertEqual(policy.usage(self.db,self.member.id)['used']['book'],1)
            with self.assertRaisesRegex(ValueError,'3-day book limit'):
                self.library.request(self.member,self.items[1])
        with patch('storiesonhand_core.request_policy.time.time',return_value=start+3*86400):
            self.assertEqual(policy.usage(self.db,self.member.id)['used']['book'],0)
            self.library.request(self.member,self.items[1])
            self.assertEqual(policy.usage(self.db,self.member.id)['used']['book'],1)

    def test_collection_budget_is_atomic(self):
        self.configure(2);collection=self.library.collection(title='Fictional series',members=self.items[:3],expected_count=3,source_complete=True)
        with self.assertRaises(ValueError):self.library.request_collection(self.member,collection)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],0)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request_budget').fetchone()[0],0)
    def test_group_budget_rolls_back_members_and_ledger(self):
        self.configure(2)
        with self.assertRaises(ValueError):self.library.request_group(self.member,root_catalog_id=self.items[0],source_ref='fixture:series:1',title='Fictional',members=self.items,expected_count=5,source_complete=True)
        self.assertEqual(self.db.execute('SELECT count(*) FROM collection_request').fetchone()[0],0)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request_budget').fetchone()[0],0)
    def test_repeat_does_not_spend_twice_deletion_does_not_refund(self):
        self.configure(1);r=self.library.request(self.member,self.items[0]);self.library.request(self.member,self.items[0])
        self.assertEqual(policy.usage(self.db,2)['used']['book'],1)
        with self.db:self.db.execute('DELETE FROM request WHERE id=?',(r,))
        with self.assertRaises(ValueError):self.library.request(self.member,self.items[1])
    def test_old_events_expire_and_administrators_are_exempt(self):
        self.configure(1);self.library.request(self.member,self.items[0])
        with self.db:self.db.execute('UPDATE request_budget SET created=?',(time.time()-604801,))
        self.library.request(self.member,self.items[1]);self.library.request_collection(self.admin,self.library.collection(title='All',members=self.items,expected_count=5,source_complete=True))
    def test_approval_blocks_all_enqueue_and_cannot_be_self_approved(self):
        self.configure(approval=True);r=self.library.request(self.member,self.items[0]);jobs=Jobs(self.db)
        with self.assertRaises(PermissionError):jobs.enqueue(r,self.items[0])
        with self.assertRaises(PermissionError):policy.decide(self.db,self.member,r,'approved')
        policy.decide(self.db,self.admin,r,'approved');self.assertIsInstance(jobs.enqueue(r,self.items[0]),int)
        with self.assertRaises(ValueError):policy.decide(self.db,self.admin,r,'declined')
    def test_declined_stays_declined_and_existing_requests_are_grandfathered(self):
        old=self.library.request(self.member,self.items[0]);self.configure(approval=True)
        self.assertTrue(policy.allowed(self.db,old))
        new=self.library.request(self.member,self.items[1]);policy.decide(self.db,self.admin,new,'declined')
        Library(self.db);self.library.request(self.member,self.items[1]);self.assertEqual(policy.state(self.db,new),'declined')
    def test_per_user_override_and_invalid_limits(self):
        self.configure(1,True);settings=copy.deepcopy(policy.DEFAULT)
        policy.save(self.db,self.admin,2,settings);r=self.library.request(self.member,self.items[0]);self.assertTrue(policy.allowed(self.db,r))
        for bad in (-1,True,1.5,10001):
            settings['weeklyLimits']['book']=bad
            with self.assertRaises(ValueError):policy.save(self.db,self.admin,2,settings)
    def test_concurrent_requests_cannot_overspend(self):
        with tempfile.TemporaryDirectory() as directory:
            path=Path(directory)/'db.sqlite';seed=sqlite3.connect(path);lib=Library(seed)
            ids=[lib.catalog(kind='book',provider='fixture',provider_id=str(i),title='Fictional') for i in range(2)]
            value=copy.deepcopy(policy.DEFAULT);value['weeklyLimits']['book']=1
            policy.save(seed,self.admin,0,value);seed.close();barrier=threading.Barrier(2);results=[]
            def request(identity):
                db=sqlite3.connect(path,timeout=5);lib=Library(db);barrier.wait()
                try:lib.request(self.member,identity);results.append(True)
                except ValueError:results.append(False)
                finally:db.close()
            threads=[threading.Thread(target=request,args=(i,)) for i in ids]
            for thread in threads:thread.start()
            for thread in threads:thread.join(10)
            self.assertEqual(sorted(results),[False,True])
