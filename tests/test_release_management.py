"""Release history, admin-only exact blocks and acquisition enforcement."""
import json
import time
import unittest
from unittest.mock import patch

from storiesonhand_core import release_management
from storiesonhand_core.acquisition import assess
from storiesonhand_core.content_policy import ContentPolicies
import test_worker_concurrency as fixtures


class ReleaseManagementTests(unittest.TestCase):
    setUp=fixtures.WorkerConcurrencyTests.setUp
    finish=fixtures.WorkerConcurrencyTests.finish
    post=fixtures.WorkerConcurrencyTests.post

    def candidate(self, **changes):
        data=dict(self.release_data,**changes)
        data['assessment']=assess(data,self.item,{})
        return self.jobs.record_release(self.identity,data)

    def get(self,path):
        return self.client.get(path,base_url=self.url)

    def test_history_captures_transitions_without_raw_download_urls(self):
        with self.db:
            first=self.candidate(guid='https://fixture.example.invalid/private-download-pointer')
        self.jobs.update(self.identity,state='submitting',selected_release=first)
        self.jobs.update(self.identity,state='downloading',client_id='sabnzbd:fixture')
        self.jobs.update(self.identity,state='downloading',progress=42)
        self.jobs.update(self.identity,state='importing')
        self.jobs.update(self.identity,state='available',imported=json.dumps({'files':['not-for-history']}))
        self.jobs.reject(self.identity,first)
        data=self.get('/api/admin/releases').json
        self.assertEqual([row['event'] for row in data['items']],['failed','imported','grabbed'])
        self.assertNotIn('private-download-pointer',json.dumps(data))
        self.assertNotIn('not-for-history',json.dumps(data))
        self.assertEqual(self.get('/api/admin/releases?event=imported').json['total'],1)
        ContentPolicies(self.db).save(1,{'allowedKinds':['book']})
        self.assertEqual(self.get('/api/admin/releases').json['total'],0)

    def test_preview_confirm_unblock_and_same_named_provider_alternative(self):
        with self.db:
            first=self.candidate()
            other=self.candidate(provider='Another fictional index')
        endpoint='/api/admin/releases/block';source={'jobId':self.identity,'releaseId':first}
        self.assertEqual(self.client.post(endpoint,json=source,base_url=self.url).status_code,403)
        proposal=self.post(endpoint,source).json
        self.assertFalse(release_management.blocked_release(self.db,self.identity,first))
        self.assertGreaterEqual(self.post(endpoint,dict(source,releaseId=other,preview=proposal['preview'])).status_code,400)
        self.assertEqual(self.post(endpoint,dict(source,preview=proposal['preview'])).status_code,200)
        self.assertTrue(release_management.blocked_release(self.db,self.identity,first))
        self.assertFalse(release_management.blocked_release(self.db,self.identity,other))
        rows={row['id']:row for row in self.jobs.choices(self.identity)}
        self.assertTrue(rows[first]['assessment']['releaseBlocked'])
        self.assertFalse(rows[first]['assessment']['selectable'])
        with patch.object(self.engine.services,'stop_owned') as stop:
            with self.assertRaisesRegex(ValueError,'blocked'):
                self.engine.select(self.identity,first,replace=True)
            stop.assert_not_called()
        self.assertEqual(self.get('/api/admin/releases?view=blocks').json['total'],1)
        self.assertFalse(self.db.execute('SELECT 1 FROM blocked_title').fetchone())
        result=self.client.delete(endpoint+'/'+proposal['release']['fingerprint'],json={},base_url=self.url,headers={'X-CSRF-Token':'fictional-csrf'})
        self.assertEqual(result.status_code,200)
        self.assertFalse(release_management.blocked_release(self.db,self.identity,first))

    def test_history_retains_at_most_cap_and_prunes_old_entries(self):
        with self.db:
            first=self.candidate()
        with patch.object(release_management,'HISTORY_LIMIT',2),self.db:
            for _ in range(4):release_management.record(self.db,self.identity,first,'failed')
        self.assertEqual(self.get('/api/admin/releases').json['total'],2)
        with self.db:
            self.db.execute('UPDATE release_history SET created_at=1 WHERE id=(SELECT min(id) FROM release_history)')
            release_management.prune(self.db,time.time())
        self.assertEqual(self.get('/api/admin/releases').json['total'],1)

    def test_admin_scope_and_existing_active_download_not_stopped(self):
        with self.db:
            first=self.candidate()
        self.jobs.update(self.identity,state='submitting',selected_release=first)
        self.jobs.update(self.identity,state='downloading',client_id='sabnzbd:fixture')
        history=self.get('/api/admin/releases').json['items'][0]
        source={'historyId':history['id']};endpoint='/api/admin/releases/block'
        preview=self.post(endpoint,source).json['preview']
        with patch.object(self.engine.services,'stop_owned') as stop:
            self.assertEqual(self.post(endpoint,dict(source,preview=preview)).status_code,200)
            stop.assert_not_called()
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()[0],'downloading')
        with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
        self.assertEqual(self.get('/api/admin/releases').status_code,403)
        self.assertEqual(self.post(endpoint,source).status_code,403)

    def test_block_added_after_selection_is_checked_again_before_switch(self):
        with self.db:
            current=self.candidate(guid='current-fictional')
            candidate=self.candidate(guid='next-fictional')
            self.db.execute("UPDATE acquisition_job SET state='downloading',selected_release=?,client_id=? WHERE id=?",
                            (current,'sabnzbd:fictional-current',self.identity))
        endpoint='/api/admin/releases/block'
        source={'jobId':self.identity,'releaseId':candidate}
        preview=self.post(endpoint,source).json['preview']
        self.assertEqual(self.post(endpoint,dict(source,preview=preview)).status_code,200)
        row=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()
        with patch.object(self.engine.services,'stop_owned') as stop, patch.object(self.engine.services,'submit') as submit:
            with self.assertRaisesRegex(ValueError,'blocked'):
                self.engine.perform_selection(self.db,row,candidate,True)
            stop.assert_not_called()
            submit.assert_not_called()
