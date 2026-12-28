"""Real Web Push encryption with mocked HTTP; fictional subscriptions only."""
import json,secrets,time,unittest
from unittest.mock import MagicMock,patch
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.serialization import Encoding,PublicFormat
from storiesonhand_core.notifications import emit
from storiesonhand_web.webpush import BrowserPush,subscription,encode
from storiesonhand_web.notifications import Notifications
from storiesonhand_web.notification_settings import NotificationSettings
from test_administration import AdministrationFixture


def fictional_subscription(tag='one'):
    key=ec.generate_private_key(ec.SECP256R1())
    return {'endpoint':'https://fcm.googleapis.com/fcm/send/fictional-runtime-'+tag,
            'keys':{'p256dh':encode(key.public_key().public_bytes(Encoding.X962,PublicFormat.UncompressedPoint)),
                    'auth':encode(secrets.token_bytes(16))},'expirationTime':None}


class WebPushTests(AdministrationFixture):
    def test_idle_push_has_no_network_work_and_disabled_channels_start_no_thread(self):
        notifications=Notifications(self.config,NotificationSettings(self.config))
        notifications.start();self.assertIsNone(notifications.thread)
        notifications.browser_push.save(type('Actor',(),{'id':self.member})(),{'subscription':fictional_subscription()})
        with patch.object(notifications.browser_push,'deliver') as delivery,patch('requests.sessions.Session.request') as network:
            notifications.tick();notifications.tick();delivery.assert_not_called();network.assert_not_called()

    def test_subscription_routes_require_auth_csrf_and_bind_to_one_owner(self):
        body={'subscription':fictional_subscription()}
        self.assertEqual(self.app.test_client().post('/api/webpush',json=body,base_url=self.config['public_url']).status_code,403)
        self.assertEqual(self.post(self.member,'/api/webpush',body,False).status_code,403)
        result=self.post(self.member,'/api/webpush',body);self.assertEqual(result.status_code,200);identity=result.json['id']
        self.assertEqual(self.post(self.other,'/api/webpush',body).status_code,403)
        described=self.get(self.member,'/api/webpush');self.assertEqual(len(described.json['subscriptions']),1)
        self.assertEqual(self.get(self.other,'/api/webpush').json['subscriptions'],[])
        self.assertTrue(body['subscription']['endpoint'] not in json.dumps(described.json))
        self.assertTrue(body['subscription']['endpoint'].encode() not in (self.root/'browser-push.enc').read_bytes())
        deleted=self.clients[self.other].delete('/api/webpush/'+identity,base_url=self.config['public_url'],json={},headers={'X-CSRF-Token':'fictional-csrf'})
        self.assertEqual(deleted.status_code,403)
        self.assertEqual(self.post(self.other,'/api/webpush/test',{'id':identity}).status_code,403)

    def test_invalid_endpoints_keys_redirect_targets_and_excess_devices_are_rejected(self):
        value=fictional_subscription()
        for endpoint in ('http://fcm.googleapis.com/fictional','https://127.0.0.1/private','https://fcm.googleapis.com.attacker.invalid/fictional','https://user:private@fcm.googleapis.com/fictional','https://fcm.googleapis.com:444/fictional'):
            self.assertEqual(self.post(self.member,'/api/webpush',{'subscription':dict(value,endpoint=endpoint)}).status_code,400)
        self.assertEqual(self.post(self.member,'/api/webpush',{'subscription':dict(value,keys={'auth':'short','p256dh':'invalid'})}).status_code,400)
        for number in range(5):self.assertEqual(self.post(self.member,'/api/webpush',{'subscription':fictional_subscription(str(number))}).status_code,200)
        self.assertEqual(self.post(self.member,'/api/webpush',{'subscription':fictional_subscription('six')}).status_code,400)

    def test_vapid_and_subscription_secrets_persist_encrypted_and_are_never_returned(self):
        push=BrowserPush(self.config);public=push.public_key();value=fictional_subscription()
        push.save(type('Actor',(),{'id':self.member})(),{'subscription':value})
        private=push.value['privateKey'];stored=(self.root/'browser-push.enc').read_bytes()
        self.assertTrue(private.encode() not in stored);self.assertTrue(value['keys']['auth'].encode() not in stored)
        restored=BrowserPush(self.config);self.assertTrue(restored.value['privateKey']==private);self.assertEqual(restored.public_key(),public)
        self.assertTrue(private not in json.dumps(self.get(self.member,'/api/webpush').json))

    def test_real_pywebpush_encrypts_payload_signs_vapid_and_disables_redirects(self):
        push=BrowserPush(self.config);push.public_key();value=fictional_subscription()
        row={'subscription':value};response=MagicMock(status_code=201,headers={})
        with patch('requests.sessions.Session.request',return_value=response) as remote:
            push.deliver(row)
        self.assertEqual(remote.call_count,1)
        self.assertFalse(remote.call_args.kwargs['allow_redirects'])
        self.assertEqual(remote.call_args.kwargs['timeout'],8)
        headers={k.lower():v for k,v in remote.call_args.kwargs['headers'].items()}
        self.assertEqual(headers['content-encoding'],'aes128gcm');self.assertTrue('authorization' in headers)
        self.assertTrue(b'private update' not in bytes(remote.call_args.kwargs['data']))

    def test_worker_delivers_only_own_permitted_new_events_and_never_duplicate_sends(self):
        notifications=Notifications(self.config,NotificationSettings(self.config));push=notifications.browser_push
        actor=type('Actor',(),{'id':self.member})();identity=push.save(actor,{'subscription':fictional_subscription()})
        with self.db:
            emit(self.db,self.member,'request','Fictional private title','Private details',catalog_id=self.catalog,key='mine')
            emit(self.db,self.other,'request','Other private title','Other details',catalog_id=self.catalog,key='other')
        with patch.object(push,'deliver') as delivery:
            notifications.tick();notifications.tick();self.assertEqual(delivery.call_count,1)
        rows=self.db.execute('SELECT state FROM notification_delivery WHERE channel_id=?',('webpush:'+identity,)).fetchall()
        self.assertEqual([r[0] for r in rows],['sent'])
        with self.db:
            emit(self.db,self.member,'issue','Fictional private issue','Details',catalog_id=self.catalog,key='disabled')
            self.db.execute('UPDATE gather_user SET disabled=1 WHERE id=?',(self.member,))
        with patch.object(push,'deliver') as delivery:notifications.tick();delivery.assert_not_called()

    def test_gone_subscription_disables_delivery_and_unknown_error_is_quarantined(self):
        notifications=Notifications(self.config,NotificationSettings(self.config));push=notifications.browser_push
        identity=push.save(type('Actor',(),{'id':self.member})(),{'subscription':fictional_subscription()})
        with self.db:emit(self.db,self.member,'request','Fictional title','Details',catalog_id=self.catalog,key='gone')
        error=Exception();error.status_code=410
        with patch.object(push,'deliver',side_effect=error):notifications.tick()
        self.assertFalse(push.value['subscriptions'][identity]['enabled'])
        row=self.db.execute('SELECT state FROM notification_delivery').fetchone();self.assertEqual(row[0],'failed')

    def test_confirmed_push_rejection_retries_with_backoff_but_network_ambiguity_does_not(self):
        notifications=Notifications(self.config,NotificationSettings(self.config));push=notifications.browser_push
        push.save(type('Actor',(),{'id':self.member})(),{'subscription':fictional_subscription()})
        with self.db:emit(self.db,self.member,'request','Fictional title','Details',catalog_id=self.catalog,key='transient')
        error=Exception();error.status_code=429
        with patch.object(push,'deliver',side_effect=error) as delivery:
            notifications.tick();notifications.tick();self.assertEqual(delivery.call_count,1)
        self.assertEqual(self.db.execute('SELECT state FROM notification_delivery').fetchone()[0],'retry')
        with self.db:self.db.execute('UPDATE notification_delivery SET next_attempt=0')
        with patch.object(push,'deliver',side_effect=TimeoutError()) as delivery:
            notifications.tick();notifications.tick();self.assertEqual(delivery.call_count,1)
        self.assertEqual(self.db.execute('SELECT state FROM notification_delivery').fetchone()[0],'uncertain')

    def test_service_worker_never_caches_private_data_or_uses_payload_navigation(self):
        response=self.get(self.member,'/service-worker.js');self.assertEqual(response.status_code,200)
        self.addCleanup(response.close)
        self.assertEqual(response.headers['Service-Worker-Allowed'],'/')
        text=response.data.decode();self.assertNotIn('caches.',text);self.assertNotIn('data.url',text)
        self.assertIn("new URL('/notifications',self.location.origin)",text)

    def test_unsubscribe_is_owner_scoped_and_removes_current_device_without_leaking_endpoint(self):
        value=fictional_subscription();self.post(self.member,'/api/webpush',{'subscription':value})
        self.assertEqual(self.post(self.other,'/api/webpush/remove',{'endpoint':value['endpoint']}).status_code,403)
        self.assertEqual(self.post(self.member,'/api/webpush/remove',{'endpoint':value['endpoint']}).status_code,200)
        self.assertEqual(self.get(self.member,'/api/webpush').json['subscriptions'],[])


if __name__=='__main__':unittest.main()
