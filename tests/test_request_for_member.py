import json
import unittest

import test_worker_concurrency as fixtures
from storiesonhand_core.content_policy import ContentPolicies


class RequestForMemberTests(unittest.TestCase):
    setUp = fixtures.WorkerConcurrencyTests.setUp
    finish = fixtures.WorkerConcurrencyTests.finish
    post = fixtures.WorkerConcurrencyTests.post

    def test_request_keeps_member_approval_budget_and_owner(self):
        with self.db:
            self.db.execute("INSERT INTO gather_user(id,username,display_name) VALUES(17,'reader','Fictional reader')")
            self.db.execute("INSERT INTO request_policy VALUES(17,?)",
                            (json.dumps({'approvalRequired':True,'weeklyLimits':{'movie':1}}),))
        url = f'/api/admin/catalog/{self.catalog}/request-for'
        members = self.client.get('/api/admin/request-members?q=reader',base_url=self.url)
        self.assertEqual(members.json['items'],[{'id':17,'name':'Fictional reader'}])
        for _ in range(2):
            response = self.post(url,{'memberId':17})
            self.assertEqual(response.status_code,201,response.json)
            self.assertEqual(response.json['status'],'pending')
        self.assertEqual(self.db.execute('SELECT count(*) FROM request_budget WHERE owner_id=17').fetchone()[0],1)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request WHERE owner_id=17').fetchone()[0],1)
        self.assertEqual(self.post(f'/api/admin/catalog/{self.other}/request-for',{'memberId':17}).status_code,400)
        ContentPolicies(self.db).save(17,{'allowedKinds':['book']})
        self.assertEqual(self.post(url,{'memberId':17}).status_code,403)
        with self.db:
            self.db.execute('UPDATE gather_user SET disabled=1 WHERE id=17')
        self.assertEqual(self.post(url,{'memberId':17}).status_code,403)
        with self.db:
            self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
        self.assertEqual(self.client.get('/api/admin/request-members',base_url=self.url).status_code,403)
        self.assertEqual(self.post(url,{'memberId':17}).status_code,403)

    def test_refreshes_recipient_rating_before_charging_or_queueing(self):
        import time
        from unittest.mock import patch
        with self.db:
            self.db.execute("INSERT INTO gather_user(id,username,display_name) VALUES(17,'reader','Fictional reader')")
            stale=dict(self.item,usRatings=['G'],usRatingChecked=True,usRatingCheckedAt=time.time()-9000)
            self.db.execute("UPDATE catalog SET metadata=? WHERE id=?",(json.dumps(stale),self.catalog))
        ContentPolicies(self.db).save(17,{'movieRating':'PG'})
        url=f'/api/admin/catalog/{self.catalog}/request-for'
        def rated(rating):
            return dict(stale,usRatings=[rating],usRatingCheckedAt=time.time())
        with patch.object(fixtures.Catalog,'details',return_value=rated('R')):
            self.assertEqual(self.post(url,{'memberId':17}).status_code,403)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request_budget WHERE owner_id=17').fetchone()[0],0)
        with patch.object(fixtures.Catalog,'details',return_value=rated('G')):
            result=self.post(url,{'memberId':17})
            self.assertEqual(result.status_code,201)
        report=self.db.execute("SELECT actor_id,details FROM account_audit WHERE event='request-created-for-member'").fetchall()
        self.assertEqual(len(report),1)
        self.assertEqual(report[0]['actor_id'],1)
        self.assertEqual(json.loads(report[0]['details']),{'memberId':17,'requestId':result.json['id']})
        self.assertEqual(self.post(url,{'memberId':17}).status_code,201)
        self.assertEqual(self.db.execute("SELECT count(*) FROM account_audit WHERE event='request-created-for-member'").fetchone()[0],1)
        with self.db:self.db.execute('UPDATE gather_user SET can_request=0 WHERE id=17')
        self.assertEqual(self.engine.enqueue_saved_requests(self.db),0)
        with self.db:self.db.execute('UPDATE gather_user SET can_request=1 WHERE id=17')
        # The batch cursor wraps on the next empty pass.
        self.assertEqual(sum(self.engine.enqueue_saved_requests(self.db) for _ in range(2)),1)

    def test_denies_newly_blocked_title_after_recipient_rating_lookup(self):
        import time
        from unittest.mock import patch
        with self.db:self.db.execute("INSERT INTO gather_user(id,username,display_name) VALUES(17,'reader','Fictional reader')")
        ContentPolicies(self.db).save(17,{'movieRating':'PG'})
        def block(item):
            with self.db:self.db.execute("INSERT INTO blocked_title VALUES(?,?,?)",(self.item['ref'],self.catalog,'2026'))
            return dict(item,usRatingChecked=True,usRatings=['G'],usRatingCheckedAt=time.time())
        with patch.object(fixtures.Catalog,'details',side_effect=block):
            self.assertEqual(self.post(f'/api/admin/catalog/{self.catalog}/request-for',{'memberId':17}).status_code,403)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request WHERE owner_id=17').fetchone()[0],0)

    def test_disabled_or_declined_subscribers_cannot_lend_their_mature_source_grant(self):
        from storiesonhand_core.library import Principal
        with self.db:self.db.execute("INSERT INTO gather_user(id,username,display_name) VALUES(17,'reader','Fictional reader')")
        ContentPolicies(self.db).save(17,{'matureSources':True})
        member=self.library.request(Principal(17,True),self.catalog)
        with self.db:self.db.execute('INSERT INTO job_subscription VALUES(?,?)',(member,self.identity))
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()
        self.assertFalse(self.engine.mature_access(self.db,job))
        ContentPolicies(self.db).save(1,{'matureSources':True})
        self.assertTrue(self.engine.mature_access(self.db,job))
        ContentPolicies(self.db).save(1,{'matureSources':False})
        with self.db:self.db.execute("UPDATE request_approval SET state='declined' WHERE request_id=?",(member,))
        self.assertFalse(self.engine.mature_access(self.db,job))
        with self.db:
            self.db.execute("UPDATE request_approval SET state='approved' WHERE request_id=?",(member,))
            self.db.execute("UPDATE gather_user SET disabled=1 WHERE id=17")
        self.assertFalse(self.engine.mature_access(self.db,job))
