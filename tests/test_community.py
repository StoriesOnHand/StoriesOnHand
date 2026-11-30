import json
from unittest.mock import patch
import unittest
import test_request_visibility as visibility_fixture
from storiesonhand_core.community import Community
from storiesonhand_core.library import Principal
from storiesonhand_core.acquisition import Jobs
from storiesonhand_web.engine import Engine


class CommunityTests(unittest.TestCase):
    setUp=visibility_fixture.VisibilityTests.setUp
    tearDown=visibility_fixture.VisibilityTests.tearDown
    get=visibility_fixture.VisibilityTests.get

    def post(self,path,body,admin=False):
        return (self.admin if admin else self.member).post(path,json=body,base_url='https://gather.test',headers={'X-CSRF-Token':'fixture'})

    def test_watchlist_is_private_idempotent_and_never_starts_a_request(self):
        for _ in range(2):self.assertEqual(self.post(f'/api/catalog/{self.identity}/watchlist',{'enabled':True}).status_code,200)
        self.assertEqual(len(self.get('/api/watchlist').json['items']),1);self.assertEqual(self.get('/api/watchlist',True).json['items'],[])
        self.assertEqual(self.db.execute('SELECT count(*) FROM watchlist').fetchone()[0],1);self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)
        self.assertEqual(self.post(f'/api/catalog/{self.identity}/watchlist',{'enabled':False}).status_code,200);self.assertEqual(self.get('/api/watchlist').json['items'],[])

    def test_watchlist_flag_in_details_is_per_account(self):
        self.post(f'/api/catalog/{self.identity}/watchlist',{'enabled':True})
        self.assertTrue(self.get(f'/api/catalog/{self.identity}').json['watchlisted']);self.assertFalse(self.get(f'/api/catalog/{self.identity}',True).json['watchlisted'])

    def test_block_is_admin_only_hides_discovery_and_prevents_new_requests(self):
        path=f'/api/admin/catalog/{self.identity}/block'
        self.assertEqual(self.post(path,{'enabled':True}).status_code,403);self.assertEqual(self.post(path,{'enabled':True},True).status_code,200)
        self.assertEqual(self.get('/api/search?q=book').json['items'],[])
        self.assertEqual(self.post('/api/requests',{'catalogId':self.identity}).status_code,403)
        self.assertEqual(len(self.get('/api/admin/blocklist',True).json['items']),1)
        self.assertEqual(self.post(path,{'enabled':False},True).status_code,200);self.assertTrue(self.get('/api/search?q=book').json['items'])

    def test_block_prevents_new_job_dispatch_but_keeps_running_downloads_polling(self):
        self.post(f'/api/admin/catalog/{self.identity}/block',{'enabled':True},True)
        jobs=Jobs(self.db);identity=jobs.enqueue(self.owner_request,self.identity);jobs.update(identity,state='downloading',client_id='fixture:active')
        engine=Engine(self.config,None);job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone();item=engine.item(self.db,job)
        self.assertFalse(engine.permitted(self.db,job,item))
        with patch.object(engine.services,'progress',return_value={'state':'downloading','progress':51}),patch.object(engine.services,'stop_owned') as stop:
            engine.poll(self.db,job);stop.assert_not_called()
        self.assertEqual(self.db.execute('SELECT progress FROM acquisition_job WHERE id=?',(identity,)).fetchone()[0],51)

    def test_issue_reports_are_owner_scoped_and_comments_are_visible_only_to_owner_and_admin(self):
        result=self.post('/api/issues',{'catalogId':self.identity,'type':'reading','body':'Pages are out of order.'});self.assertEqual(result.status_code,201);identity=result.json['id']
        admin_issue=self.post('/api/issues',{'catalogId':self.identity,'type':'metadata','body':'Check the cover.'},True).json['id']
        self.assertEqual(self.get(f'/api/issues/{admin_issue}').status_code,403)
        self.assertEqual(len(self.get('/api/issues').json['items']),1);self.assertNotIn('owner',self.get('/api/issues').json['items'][0])
        self.assertEqual(len(self.get('/api/issues',True).json['items']),2)
        self.assertEqual(self.post(f'/api/issues/{identity}/comments',{'body':'Checking the source now.'},True).status_code,200)
        data=self.get(f'/api/issues/{identity}').json;self.assertEqual(len(data['comments']),1);self.assertNotIn('author',data['comments'][0]);self.assertNotIn('owner_id',data['issue'])
        self.assertEqual(self.post(f'/api/issues/{identity}/state',{'state':'resolved'}).status_code,403)
        self.assertEqual(self.post(f'/api/issues/{identity}/state',{'state':'resolved'},True).status_code,200)
        self.assertEqual(self.get('/api/issues').json['items'],[]);self.assertEqual(len(self.get('/api/issues?state=resolved').json['items']),1)
        self.assertEqual(self.post(f'/api/issues/{identity}/state',{'state':'open'}).status_code,200)

    def test_invalid_issue_payloads_and_untrusted_changes_are_rejected(self):
        for body in ({'catalogId':self.identity,'type':'arbitrary','body':'Body'},{'catalogId':self.identity,'type':'other','body':'x'},{'catalogId':self.identity,'type':'other','body':'x'*3001}):self.assertEqual(self.post('/api/issues',body).status_code,400)
        response=self.member.post('/api/issues',json={'catalogId':self.identity,'type':'other','body':'A report'},base_url='https://gather.test')
        self.assertEqual(response.status_code,403);self.assertEqual(self.db.execute('SELECT count(*) FROM media_issue').fetchone()[0],0)

    def test_members_cannot_read_maintenance_or_change_access(self):
        for path in ('/api/admin/activity','/api/admin/blocklist'):self.assertEqual(self.get(path).status_code,403)
        self.assertEqual(self.post('/api/admin/cache/clear',{}).status_code,403)
        self.assertEqual(self.post(f'/api/admin/users/{self.member_id}/access',{'isAdmin':True}).status_code,403)
        self.assertEqual(self.get('/api/admin/activity',True).status_code,200)

    def test_owner_is_protected_and_disabling_account_revokes_access_without_resetting_passwords(self):
        self.assertEqual(self.post('/api/admin/users/1/access',{'disabled':True},True).status_code,400)
        self.assertEqual(self.post(f'/api/admin/users/{self.member_id}/access',{'isAdmin':'yes'},True).status_code,400)
        self.assertEqual(self.post(f'/api/admin/users/{self.member_id}/access',{'disabled':True},True).status_code,200)
        self.assertEqual(self.get('/api/watchlist').status_code,401)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request WHERE owner_id=?',(self.member_id,)).fetchone()[0],1)

    def test_new_pages_can_refresh_and_anonymous_api_is_denied(self):
        for path in ('/watchlist','/issues','/settings/activity','/settings/blocklist'):
            with self.get(path) as response:self.assertEqual(response.status_code,200);self.assertEqual(response.mimetype,'text/html')
        client=self.app.test_client()
        for path in ('/api/watchlist','/api/issues','/api/admin/activity'):
            self.assertEqual(client.get(path,base_url='https://gather.test').status_code,401)
