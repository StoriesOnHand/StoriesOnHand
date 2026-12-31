import unittest
from unittest import mock

from storiesonhand_web.services import Services, ServiceError, SubmissionUncertain


class QbAuthenticationTests(unittest.TestCase):
    def login(self, status, body, cookie=None, cookie_name='SID'):
        session=mock.Mock()
        session.headers={}
        session.cookies={cookie_name:cookie} if cookie else {}
        session.post.return_value=mock.Mock(status_code=status,text=body)
        service=Services({'download_clients':{'qbittorrent':{'url':'http://download.test','username':'example','password':'synthetic-test-value'}}})
        with mock.patch('storiesonhand_web.services.requests.Session',return_value=session):
            return service.qb()

    def test_legacy_success_response(self):
        session,base=self.login(200,'Ok.')
        self.assertEqual(base,'http://download.test')

    def test_no_content_success_requires_authenticated_session(self):
        session,base=self.login(204,'','synthetic-session')
        self.assertEqual(base,'http://download.test')

    def test_no_content_without_session_is_rejected(self):
        with self.assertRaises(ServiceError):self.login(204,'')

    def test_port_specific_session_cookie_is_supported(self):
        session,base=self.login(204,'','synthetic-session','QBT_SID_8081')
        self.assertEqual(base,'http://download.test')

    def test_unrelated_cookie_is_not_authentication(self):
        with self.assertRaises(ServiceError):self.login(204,'','synthetic-session','theme')

    def test_legacy_failure_is_rejected(self):
        with self.assertRaises(ServiceError):self.login(200,'Fails.')

    def test_failure_status_cannot_reuse_a_cookie(self):
        with self.assertRaises(ServiceError):self.login(401,'','synthetic-session')


class QbSubmissionTests(unittest.TestCase):
    def check(self,reply,rows=None,status=200,text='json'):
        response=mock.Mock(status_code=status,text=text);response.json.return_value=reply
        session=mock.Mock();session.get.return_value=mock.Mock(status_code=200)
        session.get.return_value.json.return_value=rows or []
        Services.confirm_qb_add(session,'http://download.test',response,'gather-fictional','a'*40)
        return session

    @mock.patch('storiesonhand_web.services.time.sleep')
    def test_delayed_tag_visibility_rechecks_without_resubmitting(self,sleep):
        reply=mock.Mock(status_code=200,text='json')
        reply.json.return_value=dict(success_count=1,pending_count=0,failure_count=0)
        session=mock.Mock()
        session.get.return_value.status_code=200
        record=dict(category='gather',tags='gather-43',hash='a'*40)
        def verify():
            Services.confirm_qb_add(session,'http://download.test',reply,'gather-43','a'*40)
        session.get.return_value.json.side_effect=[[],[],[record]]
        verify()
        self.assertEqual(session.get.call_count,3)
        self.assertEqual(sleep.call_count,2)
        session.get.return_value.json.side_effect=[[],[dict(record,hash='b'*40)],[record]]
        with self.assertRaises(SubmissionUncertain):verify()
        self.assertEqual(session.get.call_count,5)
        session.get.return_value.json.side_effect=[[]]*5
        with self.assertRaises(SubmissionUncertain):verify()
        self.assertEqual(session.get.call_count,9)
        session.post.assert_not_called()

    def test_legacy_add_reply_still_works(self):
        self.check(None,text='Ok.').get.assert_not_called()

    def test_json_success_requires_the_own_tag_and_expected_hash(self):
        session=self.check({'success_count':1,'pending_count':0,'failure_count':0},[{'category':'gather','tags':'other, gather-fictional','hash':'a'*40}])
        self.assertEqual(session.get.call_args.kwargs['params'],{'tag':'gather-fictional'})

    def test_add_without_provider_hash_still_requires_one_identifiable_torrent(self):
        reply = mock.Mock(status_code=200, text='json')
        reply.json.return_value = {'success_count': 1, 'pending_count': 0, 'failure_count': 0}
        session = mock.Mock()
        session.get.return_value.status_code = 200
        row = {'category': 'gather', 'tags': 'gather-1-2'}
        for candidate in (row, dict(row, hash='a'*40, tags='gather-1-2, gather-2-3')):
            session.get.return_value.json.return_value = [candidate]
            with self.subTest(candidate=candidate), self.assertRaises(SubmissionUncertain):
                Services.confirm_qb_add(session, 'http://download.test', reply, 'gather-1-2')

    def test_json_success_without_registered_torrent_is_uncertain(self):
        with self.assertRaises(SubmissionUncertain):self.check({'success_count':1,'pending_count':0,'failure_count':0})

    def test_pending_reply_is_never_a_confirmed_rejection(self):
        with self.assertRaises(SubmissionUncertain):self.check({'success_count':0,'pending_count':1,'failure_count':0})

    def test_explicit_json_failure_is_rejected_when_nothing_registered(self):
        with self.assertRaises(ServiceError) as error:self.check({'success_count':0,'pending_count':0,'failure_count':1})
        self.assertNotIsInstance(error.exception,SubmissionUncertain)

    def test_unexpected_or_malformed_reply_is_uncertain(self):
        for reply in (None,{},[],{'success_count':True,'pending_count':0,'failure_count':0},{'success_count':2,'pending_count':0,'failure_count':0}):
            with self.subTest(reply=reply),self.assertRaises(SubmissionUncertain):self.check(reply)

    def test_wrong_category_tag_hash_or_multiple_torrents_cannot_confirm_add(self):
        correct={'category':'gather','tags':'gather-fictional','hash':'a'*40}
        for rows in ([dict(correct,category='other')],[dict(correct,tags='different')],[dict(correct,hash='b'*40)],[correct,correct]):
            with self.subTest(rows=rows),self.assertRaises(SubmissionUncertain):self.check({'success_count':1,'pending_count':0,'failure_count':0},rows)

    def test_proxy_or_unknown_http_response_cannot_trigger_automatic_resubmission(self):
        for status in (202,301,400,401,403,408,429,500,502,503,504):
            with self.subTest(status=status),self.assertRaises(SubmissionUncertain):self.check(None,status=status)

    def test_documented_invalid_torrent_response_is_a_definite_rejection(self):
        with self.assertRaises(ServiceError) as error:self.check(None,status=415)
        self.assertNotIsInstance(error.exception,SubmissionUncertain)

class TorrentIdentityTests(unittest.TestCase):
    def test_poll_and_stop_check_identity_even_if_server_ignores_query(self):
        service = Services({})
        session = mock.MagicMock()
        session.get.return_value.status_code = 200
        good = {'hash': 'a'*40, 'category': 'gather', 'tags': 'gather-11', 'progress': 0.5}
        with mock.patch.object(service, 'qb', return_value=(session, 'http://download.test')):
            for row in [dict(good,tags='gather-12'), dict(good,hash='invalid'), dict(good,category='another')]:
                session.get.return_value.json.return_value = [row]
                self.assertEqual(service.progress('qbittorrent:gather-11')['state'], 'blocked')
                with self.assertRaises(ServiceError):
                    service.stop_owned('qbittorrent:gather-11')
                session.post.assert_not_called()
            session.get.return_value.json.return_value = [good]
            self.assertEqual(service.progress('qbittorrent-shared:'+'b'*40)['state'], 'blocked')
            self.assertEqual(service.progress('qbittorrent-shared:'+'A'*40)['state'], 'downloading')
            self.assertEqual(service.progress('qbittorrent:gather-11')['progress'], 50)
