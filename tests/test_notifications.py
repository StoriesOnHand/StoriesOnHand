"""Fictional inboxes and mocked delivery: no live notification is sent."""
import json,secrets,sqlite3,tempfile,time,unittest
from contextlib import closing
from pathlib import Path
from unittest.mock import patch,MagicMock
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.accounts import Accounts
from storiesonhand_core.notifications import emit,list_events,mark_read
from storiesonhand_web.notification_settings import NotificationSettings
from storiesonhand_web.notifications import Notifications
from storiesonhand_web.notification_delivery import send,DeliveryRejected,DeliveryUncertain
import test_web


class NotificationTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.config={'data_dir':self.temp.name,'session_secret':secrets.token_urlsafe(40),'public_url':'https://stories.test','disable_background':True}
        self.settings=NotificationSettings(self.config);self.worker=Notifications(self.config,self.settings)
        self.db=sqlite3.connect(Path(self.temp.name)/'gather.sqlite3');self.library=Library(self.db);Accounts(self.db,{'username':'owner'})
        with self.db:self.db.executemany('INSERT INTO gather_user(id,username,display_name) VALUES(?,?,?)',[(2,'alice','Alice'),(3,'bob','Bob')])
        self.alice=Principal(2,True);self.bob=Principal(3,True);self.admin=Principal(1,True,True)

    def tearDown(self):self.db.close();self.temp.cleanup()

    def channel(self,owner=None,**options):
        body={'kind':'pushbullet','name':'Phone','enabled':True,'events':['request','ready'],'fields':{'token':secrets.token_urlsafe(30)}}|options
        return self.settings.save_channel(owner or self.alice,body)

    def event(self,owner=2,key='event',**options):
        with self.db:emit(self.db,owner,'request','Fictional title','Your request was saved.',key=key,**options)

    def test_inbox_ownership_admin_scopes_read_and_content_filter(self):
        for owner in (0,2,3):self.event(owner,str(owner))
        self.assertEqual(len(list_events(self.db,self.alice)['items']),1)
        self.assertEqual(len(list_events(self.db,self.admin)['items']),1)
        mark_read(self.db,self.alice,1)
        self.assertEqual(list_events(self.db,self.alice)['unread'],1)
        mark_read(self.db,self.alice)
        self.assertEqual(list_events(self.db,self.alice)['unread'],0)
        self.assertEqual(list_events(self.db,self.admin)['unread'],1)
        self.assertEqual(list_events(self.db,self.bob,permits=lambda item:False)['unread'],0)

    @patch.dict('os.environ',STORIESONHAND_VIDEO_ONLY='1')
    def test_delivery_skips_legacy_catalog_notices_for_members_and_admins(self):
        cid=self.library.catalog(kind='movie',provider='tmdb',provider_id='71',title='Example',
                                 metadata={'kind':'legacy','ref':'legacy:71'})
        with self.db:
            self.db.execute('UPDATE catalog SET metadata=? WHERE id=?',(json.dumps({'kind':'legacy','ref':'legacy:71'}),cid))
        for owner in (0,2):
            self.assertFalse(self.worker.permitted(self.db,owner,{'catalog_id':cid}))
            self.assertTrue(self.worker.permitted(self.db,owner,{}))

    def test_credentials_encrypted_write_only_and_scope_bound(self):
        identity=self.channel();secret=self.settings.value['channels'][identity]['token']
        self.assertNotIn(secret,self.settings.path.read_text())
        self.assertNotIn(secret,json.dumps(self.settings.describe(self.alice)))
        self.assertEqual(NotificationSettings(self.config).value,self.settings.value)
        with self.assertRaises(PermissionError):self.settings.delete(self.bob,identity)
        with self.assertRaises(PermissionError):self.settings.describe(self.bob,True)
        with self.assertRaises(PermissionError):self.channel(self.bob,id=identity)

    def test_personal_destinations_cannot_choose_arbitrary_network_endpoints(self):
        for kind,url in [('discord','https://127.0.0.1/api/webhooks/123/abc'),('slack','https://hooks.slack.com.evil.test/services/abc')]:
            with self.assertRaises(ValueError):self.channel(kind=kind,fields={'url':url})
        with self.assertRaises(PermissionError):self.channel(kind='webhook',fields={'url':'https://private.test/hook'})
        with self.assertRaises(ValueError):self.channel(kind='gotify',fields={'serverId':'unapproved','token':'fictional'})
        for address in ('http://push.test','https://user:pass@push.test','https://push.test/#fragment'):
            with self.assertRaises(ValueError):self.settings.save_server(self.admin,{'kind':'ntfy','name':'Push','url':address})

    def test_changed_destination_does_not_reuse_credentials(self):
        first=self.settings.save_server(self.admin,{'kind':'gotify','name':'First','url':'https://first.test'})
        second=self.settings.save_server(self.admin,{'kind':'gotify','name':'Second','url':'https://second.test'})
        identity=self.channel(kind='gotify',fields={'serverId':first,'token':secrets.token_urlsafe(24)})
        with self.assertRaises(ValueError):self.channel(id=identity,kind='gotify',fields={'serverId':second,'token':''})
        with self.assertRaises(ValueError):self.settings.delete_server(self.admin,first)

    def test_future_events_only_exactly_one_submission_and_disabled_member(self):
        self.event(key='before');identity=self.channel();self.event(key='after');self.event(3,'other')
        with patch('storiesonhand_web.notifications.send') as transport:
            self.worker.tick();self.worker.tick();self.assertEqual(transport.call_count,1)
            self.event(key='disabled')
            with self.db:self.db.execute('UPDATE gather_user SET disabled=1 WHERE id=2')
            self.worker.tick();self.assertEqual(transport.call_count,1)

    def test_member_changes_destination_during_other_delivery(self):
        self.channel()
        second=self.channel(self.bob)
        self.event()
        self.event(3,'before-change')
        sent=[]
        def collect(settings,channel,event,base):
            sent.append((channel['owner'],event['owner_id'],event['event_key']))
            if len(sent)==1:
                self.channel(self.bob,id=second)
                self.event(3,'after-change')
        with patch('storiesonhand_web.notifications.send',side_effect=collect):
            self.worker.tick()
            self.worker.tick()
        self.assertEqual(sent,[(2,2,'event'),(3,3,'after-change')])

    def test_queued_delivery_rechecks_owner_and_event_selection(self):
        channel=self.channel()
        revision=self.settings.value['channels'][channel]['revision']
        self.event(3,'wrong-owner')
        with self.db:
            emit(self.db,2,'issue','Example','Example',key='unselected')
            self.db.execute('INSERT INTO notification_delivery(event_id,channel_id,revision) SELECT id,?,? FROM notification_event',(channel,revision))
        with patch('storiesonhand_web.notifications.send') as transport:
            self.worker.tick()
            transport.assert_not_called()
        self.assertEqual(self.db.execute("SELECT count(*) FROM notification_delivery WHERE state='canceled'").fetchone()[0],2)

    def test_uncertain_delivery_never_retries_but_explicit_rejection_is_bounded(self):
        self.channel();self.event()
        with patch('storiesonhand_web.notifications.send',side_effect=DeliveryUncertain()) as transport:
            self.worker.tick();self.worker.tick();self.assertEqual(transport.call_count,1)
        self.assertEqual(self.db.execute('SELECT state FROM notification_delivery').fetchone()[0],'uncertain')
        self.event(key='retry')
        with patch('storiesonhand_web.notifications.send',side_effect=DeliveryRejected(retry=True)) as transport:
            for _ in range(7):
                with self.db:self.db.execute('UPDATE notification_delivery SET next_attempt=0')
                self.worker.tick()
            self.assertEqual(transport.call_count,5)

    def test_email_requires_address_proof_and_bad_codes_are_bounded(self):
        identity=self.channel(kind='email',enabled=False,fields={'address':'member@example.test'})
        with self.assertRaises(ValueError):self.channel(id=identity,kind='email',fields={'address':'member@example.test'})
        with patch('storiesonhand_web.notifications.secrets.randbelow',return_value=123456),patch('storiesonhand_web.notifications.email') as transport:
            self.worker.send_email_code(self.alice,identity);self.assertEqual(transport.call_count,1)
            with self.assertRaises(ValueError):self.worker.send_email_code(self.alice,identity)
        for _ in range(5):
            with self.assertRaises(ValueError):self.worker.verify_email(self.alice,identity,'000000')
        with self.assertRaises(ValueError):self.worker.verify_email(self.alice,identity,'123456')
        with self.db:self.db.execute('UPDATE notification_email_challenge SET attempts=0')
        self.worker.verify_email(self.alice,identity,'123456')
        self.assertTrue(self.settings.value['channels'][identity]['verified'])
        self.channel(id=identity,kind='email',enabled=False,fields={'address':'new@example.test'})
        self.assertFalse(self.settings.value['channels'][identity]['verified'])

    def test_test_message_requires_owner_and_is_rate_limited(self):
        identity=self.channel()
        with patch('storiesonhand_web.notifications.send') as transport:
            with self.assertRaises(PermissionError):self.worker.test(self.bob,identity)
            self.worker.test(self.alice,identity)
            with self.assertRaises(ValueError):self.worker.test(self.alice,identity)
            self.assertEqual(transport.call_count,1)

    def test_http_adapters_never_follow_redirects_and_do_not_parse_untrusted_responses(self):
        for kind,fields in [('discord',{'url':'https://discord.com/api/webhooks/123/abc'}),('slack',{'url':'https://hooks.slack.com/services/example'}),('telegram',{'token':'fictional','chat_id':'123'}),('pushover',{'token':'fictional','recipient':'recipient'}),('pushbullet',{'token':'fictional'}),('ntfy',{'serverId':'ntfy-public','topic':'fictional'}),('gotify',{'serverId':'push','token':'fictional'}),('webhook',{'url':'https://hook.test/','token':'fictional'})]:
            self.settings.value['servers']['push']={'kind':'gotify','url':'https://push.test'}
            response=MagicMock();response.status_code=302;response.__enter__.return_value=response
            with patch('storiesonhand_web.notification_delivery.requests.post',return_value=response) as post:
                with self.assertRaises(DeliveryRejected):send(self.settings,{'kind':kind,**fields},{'id':1,'category':'request','title':'Fictional','message':'Saved.'},self.config['public_url'])
                self.assertFalse(post.call_args.kwargs['allow_redirects']);self.assertTrue(post.call_args.kwargs['stream'])


class NotificationApiTests(unittest.TestCase):
    setUp=test_web.WebTests.setUp;tearDown=test_web.WebTests.tearDown;get=test_web.WebTests.get;post=test_web.WebTests.post;login=test_web.WebTests.login

    def test_authentication_csrf_member_admin_separation_and_write_only_fields(self):
        self.assertEqual(self.get('/api/notifications').status_code,401);self.login()
        worker=self.app.extensions['notifications'];worker.config['disable_background']=True
        token=secrets.token_urlsafe(30)
        created=self.post('/api/notification-settings/channels',{'kind':'pushbullet','name':'Phone','enabled':False,'events':['ready'],'fields':{'token':token}})
        self.assertEqual(created.status_code,200);self.assertNotIn(token,self.get('/api/notification-settings').data.decode())
        identity=created.json['id'];self.app.extensions['notifications'].settings.value['channels'][identity]['enabled']=False
        self.app.test_client().post('/api/notifications/read',json={},base_url='https://gather.test')
        self.app.extensions['notifications'].stop.set()
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            db.execute('INSERT INTO gather_user(id,username,display_name) VALUES(2,?,?)',('Member','Member'));db.commit()
        # A real session for the fictional member, through the existing auth API.
        self.app=create_member_app(self);self.client=self.app.test_client();self.csrf=self.get('/api/session').json['csrf']
        result=self.post('/api/auth/media/emby',{'username':'Member','password':secrets.token_urlsafe(20)});self.assertEqual(result.status_code,200);self.csrf=result.json['csrf']
        self.assertEqual(self.get('/api/admin/notification-settings').status_code,403)
        self.assertEqual(self.post('/api/admin/notification-settings/channels',{}).status_code,403)
        self.assertNotIn(identity,self.get('/api/notification-settings').data.decode())

    def test_personal_inbox_excludes_admin_notices_and_other_accounts(self):
        self.login()
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:
            for owner in (0,1,2):
                emit(db,owner,'ready',f'Fixture {owner}','Test notice',key=f'owner-{owner}')
        def titles(query):
            body=self.get('/api/notifications'+query).json
            return {row['title'] for row in body['items'] if row['title'].startswith('Fixture ')}
        self.assertEqual(titles(''),{'Fixture 0','Fixture 1'})
        self.assertEqual(titles('?scope=personal'),{'Fixture 1'})

    def test_request_notice_and_read_state(self):
        self.login();identity=self.get('/api/search?q=test').json['items'][0]['catalogId']
        self.assertEqual(self.post('/api/requests',{'catalogId':identity}).status_code,201)
        inbox=self.get('/api/notifications').json;self.assertEqual(inbox['unread'],1)
        self.assertNotIn('owner_id',inbox['items'][0]);self.post('/api/notifications/read',{'id':inbox['items'][0]['id']})
        self.assertEqual(self.get('/api/notifications').json['unread'],0)


def create_member_app(test):
    from storiesonhand_web.app import create_app
    from test_web import FakeCatalog
    test.config['disable_background']=True
    return create_app(test.config,catalog=FakeCatalog(),media_auth=test_web.FakeMedia())
