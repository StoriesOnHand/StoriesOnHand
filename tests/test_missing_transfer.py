import unittest
from unittest.mock import patch

import test_request_visibility as fixture
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.client_observation import observe, ABSENCE_WINDOW
from storiesonhand_core.library import Library, Principal
from storiesonhand_web.services import ServiceError


class MissingTransferTests(unittest.TestCase):
    tearDown = fixture.VisibilityTests.tearDown

    def setUp(self):
        fixture.VisibilityTests.setUp(self)
        self.engine = self.app.extensions['engine']
        self.engine.config.setdefault('engine', {})['configured'] = True
        jobs = Jobs(self.db)
        jobs.set_enabled(True)
        library = Library(self.db)
        cid = library.catalog(kind='movie', provider='tmdb', provider_id='451', title='Fixture',
            metadata=dict(kind='movie', provider='tmdb', providerId='451', title='Fixture',
                          ref='tmdb:movie:451', destination='Movies'))
        rid = library.request(Principal(1, True), cid)
        jobs.enqueue(rid, cid, {'key':'title'})
        self.job = self.db.execute('SELECT id FROM acquisition_job WHERE catalog_id=?', (cid,)).fetchone()[0]
        self.url = f'/api/admin/activity/history/{self.job}/reconnect'
        self.release = self.db.execute("""INSERT INTO acquisition_release(job_id,fingerprint,payload)
            VALUES(?, 'fixture','{"protocol":"usenet"}')""", (self.job,)).lastrowid
        self.db.execute("""UPDATE acquisition_job SET state='downloading',progress=42,client_id='sabnzbd:owned',
            selected_release=? WHERE id=?""", (self.release, self.job))
        self.db.commit()
        for t in (100, 100+ABSENCE_WINDOW):
            observe(self.db, self.row(), 'missing', stamp=t)
        self.assertEqual(self.row()['state'], 'blocked')
        self.lookup = self.enterContext(patch.object(self.engine.services,'recover_submission',return_value='sabnzbd:owned'))
        self.progress = self.enterContext(patch.object(self.engine,'download_progress',return_value={'state':'downloading'}))
        self.submit = self.enterContext(patch.object(self.engine.services,'submit'))
        self.addCleanup(self.submit.assert_not_called)

    def row(self):
        return self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.job,)).fetchone()

    def post(self, client=None, token='fixture', release=None):
        return (client or self.admin).post(self.url,base_url='https://gather.test',
            headers={'X-CSRF-Token':token},json={'releaseId':self.release if release is None else release})

    def test_confirm_and_resume_once(self):
        history=self.admin.get('/api/admin/activity/history',base_url='https://gather.test')
        self.assertEqual(history.json['items'][0]['missingRelease'],self.release)
        self.assertNotIn('sabnzbd:owned',history.text)
        result=self.post()
        self.assertEqual(result.status_code,200,result.text)
        self.assertEqual((self.row()['state'],self.row()['progress']),('downloading',42))
        self.assertFalse(self.db.execute('SELECT 1 FROM acquisition_client_observation').fetchone())
        self.assertGreaterEqual(self.post().status_code,400)
        self.lookup.assert_called_once_with({'protocol':'usenet'},f'{self.job}-{self.release}')

    def test_permissions_pause_and_stale_selection(self):
        self.assertEqual(self.post(self.member).status_code,403)
        self.assertGreaterEqual(self.post(token='wrong').status_code,400)
        self.assertEqual(self.post(release=True).status_code,400)
        self.assertEqual(self.post(release=self.release+1).status_code,400)
        Jobs(self.db).set_enabled(False)
        self.assertEqual(self.post().status_code,400)
        self.lookup.assert_not_called()

    def test_missing_wrong_or_ambiguous(self):
        for value in (None,'sabnzbd:another'):
            self.lookup.return_value=value
            self.assertEqual(self.post().status_code,400)
        self.lookup.side_effect=ServiceError('private-marker')
        response=self.post()
        self.assertEqual(response.status_code,409)
        self.assertNotIn('private-marker',response.text)
        self.progress.assert_not_called()
        self.assertEqual(self.row()['state'],'blocked')

    def test_changed_during_read(self):
        def changed(*args):
            with self.db:
                self.db.execute('UPDATE acquisition_job SET detached=1 WHERE id=?',(self.job,))
            return {'state':'importing'}
        self.progress.side_effect=changed
        self.assertEqual(self.post().status_code,400)
        self.assertTrue(self.row()['detached'])
        self.assertEqual(self.row()['state'],'blocked')

    def test_shared_torrent_after_restart_is_read_only_and_bound_to_release(self):
        import json
        from unittest.mock import MagicMock
        from storiesonhand_web.engine import Engine
        original='ab'*20
        identity='qbittorrent-shared:'+original
        with self.db:
            for table in ('acquisition_job','acquisition_client_observation'):
                self.db.execute(f"UPDATE {table} SET client_id=? WHERE client_id='sabnzbd:owned'",(identity,))
        def select_hash(value):
            with self.db:
                self.db.execute('UPDATE acquisition_release SET payload=? WHERE id=?',
                    (json.dumps(dict(protocol='torrent',infoHash=value)),self.release))
        select_hash(original)
        history=self.admin.get('/api/admin/activity/history',base_url='https://gather.test')
        self.assertEqual(history.json['items'][0]['missingRelease'],self.release)
        self.assertNotIn(original,history.text)
        restarted=Engine(self.engine.config,None)
        session=MagicMock()
        response=session.get.return_value
        response.status_code=200
        qb=self.enterContext(patch.object(restarted.services,'qb',return_value=(session,'https://fixture.invalid')))
        submit=self.enterContext(patch.object(restarted.services,'submit'))
        def reconnect():
            restarted.reconnect_missing(self.job,self.release,1)
        for invalid in (None,original[:10],'cd'*20):
            select_hash(invalid)
            with self.assertRaises(ValueError):reconnect()
        qb.assert_not_called()
        select_hash(original.upper())
        row=dict(hash=original,category='personal',tags='',state='downloading',progress=0.54)
        for rows in ([],[row,row],[dict(row,hash='cd'*20)],[dict(row,state='missingFiles')]):
            response.json.return_value=rows
            with self.assertRaises((ValueError,ServiceError)):reconnect()
            self.assertEqual(self.row()['state'],'blocked')
        response.json.return_value=[row]
        reconnect()
        self.assertEqual(self.row()['client_id'],identity)
        self.assertEqual(self.row()['state'],'downloading')
        with self.assertRaises(ValueError):reconnect()
        for call in session.get.call_args_list:
            self.assertEqual(call.kwargs['params'],{'hashes':original})
        session.post.assert_not_called()
        submit.assert_not_called()
