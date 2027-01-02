"""Fictional delegation, private instance settings and request option boundaries."""
import json,secrets,sqlite3,tempfile,unittest
from pathlib import Path
from unittest.mock import patch,MagicMock
from storiesonhand_core.accounts import Accounts,AuthSessions
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.community import Community
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.privileges import CAPABILITIES,save,capabilities
from storiesonhand_core.profiles import Profiles
from storiesonhand_core.request_policy import KINDS
from storiesonhand_web.app import create_app
from storiesonhand_web.instance_settings import InstanceSettings
from storiesonhand_web.catalog import Catalog


class FictionalCatalog:
    def cached(self,key,operation,**kwargs):return operation()
    def details(self,item):return item


class AdministrationFixture(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.addCleanup(self.temp.cleanup);self.root=Path(self.temp.name)
        self.config={'data_dir':str(self.root),'public_url':'https://fictional.invalid','session_secret':secrets.token_urlsafe(40),
            'owner':{'username':'Fictional owner'},'disable_background':True,'engine':{'configured':True,'test_library':str(self.root)}}
        self.app=create_app(self.config,catalog=FictionalCatalog());self.app.config['TESTING']=True
        self.db=sqlite3.connect(self.root/'gather.sqlite3');self.db.row_factory=sqlite3.Row;self.addCleanup(self.db.close)
        users=Accounts(self.db,self.config['owner']);self.member=users.external('emby','fictional','member','Fictional requester')['id']
        self.delegate=users.external('emby','fictional','delegate','Fictional delegate')['id'];self.other=users.external('emby','fictional','other','Other member')['id']
        self.clients={}
        for identity in (1,self.member,self.delegate,self.other):
            client=self.app.test_client();proof=AuthSessions(self.db,self.config['session_secret']).create(identity,{'provider':'emby','server_id':'fictional','remote_id':str(identity)})
            with client.session_transaction(base_url=self.config['public_url']) as session:session.update(user_id=identity,media_session=proof,csrf='fictional-csrf')
            self.clients[identity]=client
        self.item={'title':'Fictional Adventure','kind':'movie','provider':'tmdb','providerId':'123','ref':'tmdb:movie:123','destination':'Movies'}
        self.catalog=Library(self.db).catalog(kind='movie',provider='tmdb',provider_id='123',title=self.item['title'],metadata=self.item)

    def get(self,identity,url):return self.clients[identity].get(url,base_url=self.config['public_url'])
    def post(self,identity,url,body,csrf=True):return self.clients[identity].post(url,json=body,base_url=self.config['public_url'],headers={'X-CSRF-Token':'fictional-csrf'} if csrf else {})
    def grant(self,*keys):
        return save(self.db,Principal(1,is_admin=True),self.delegate,{key:key in keys for key in CAPABILITIES})


class LinkedHistoryTests(AdministrationFixture):
    def link(self):
        return self.post(1,'/api/admin/users/merge',dict(targetId=self.member,sourceIds=[self.other],confirmed=True))

    def test_disabled_member_stays_separate_in_either_direction(self):
        for disabled in (self.member,self.other):
            with self.db:self.db.execute('UPDATE gather_user SET disabled=(id=?)',(disabled,))
            self.assertEqual(self.link().status_code,400)
            self.assertEqual(self.db.execute("SELECT user_id FROM media_identity WHERE remote_id='other'").fetchone()[0],self.other)

    def test_linked_history_and_issues_are_private_and_source_session_ends(self):
        from storiesonhand_core.history import import_record,match_account
        library=Library(self.db)
        source=Principal(self.other,True)
        row=dict(id=17,type='movie',status=2,tmdbId='123',createdAt='2025-01-02T03:04:05Z')
        with self.db:import_record(library,'fictional',row,self.item,self.other)
        issue=Community(self.db).create(source,self.catalog,'video','Fictional playback issue')
        path=f'/api/issues/{issue}'
        self.assertEqual(self.post(self.other,path+'/comments',{'body':'Private followup'}).status_code,200)
        self.assertEqual(self.get(self.member,path).status_code,403)
        self.assertEqual(self.link().status_code,200)
        for remote in ('member','other'):
            self.assertEqual(match_account(self.db,[dict(provider='emby',server_id='fictional',remote_id=remote)]),self.member)
        with self.db:self.assertFalse(import_record(library,'fictional',row,self.item,self.member)['imported'])
        self.assertEqual(len(library.requests(Principal(self.member,True))),1)
        self.assertEqual(library.requests(Principal(self.delegate,True)),[])
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)
        self.assertEqual(self.get(self.other,path).status_code,401)
        self.assertEqual(self.get(self.delegate,path).status_code,403)
        reply=self.get(self.member,path).json['comments'][-1]
        self.assertEqual(reply['body'],'Private followup')
        self.assertTrue(reply['byYou'])


class MemberPermissionTests(AdministrationFixture):
    def helper_preview(self):
        from unittest.mock import patch
        from storiesonhand_web.migration import SeerrSource,helper_suggestions
        users=[dict(id=i,name=remote,helpers=helper_suggestions(16),
                    identities=[dict(provider='emby',server_id='fictional',remote_id=remote)])
               for i,remote in [(9,'delegate'),(10,'other')]]
        data=dict(source='fixture',users=users,rows=[],watchlist=[],blocklist=[])
        with patch.object(SeerrSource,'snapshot',return_value=data):
            plan=self.post(1,'/api/admin/migration/seerr/preview',
                           dict(url='https://old.example.invalid',apiKey=secrets.token_urlsafe(20))).json
        target=plan['accounts'][0]['helperReview']['targetId']
        self.assertEqual(target,self.delegate)
        return '/api/admin/migration/seerr/'+plan['planId']+'/helper',dict(
            sourceId=9,targetId=target,changes={'requests.approve':True})

    def test_helper_preview_requires_current_unique_match(self):
        url,body=self.helper_preview()
        self.assertEqual(self.post(self.member,url,body).status_code,403)
        self.assertEqual(self.post(1,url,dict(body,targetId=self.other)).status_code,400)
        with self.db:self.db.execute("UPDATE media_identity SET user_id=? WHERE remote_id='other'",(self.delegate,))
        self.assertEqual(self.post(1,url,body).status_code,400)
        with self.db:self.db.execute("UPDATE media_identity SET user_id=? WHERE remote_id='other'",(self.other,))
        for change in ("actor=2","actor=1,status='running'","status='ready',expires=0"):
            with self.db:self.db.execute('UPDATE history_plan SET '+change)
            self.assertEqual(self.post(1,url,body).status_code,400)
        self.assertEqual(self.db.execute('SELECT count(*) FROM user_privilege').fetchone()[0],0)

    def test_helper_preview_approval_preserves_privacy(self):
        url,body=self.helper_preview()
        result=self.post(1,url,body)
        self.assertEqual(result.status_code,200,result.json)
        grants=result.json['members'][0]['capabilities']
        self.assertEqual({k for k,v in grants.items() if v},{'requests.approve','requests.view'})
        rid=Library(self.db).request(Principal(self.member,True),self.catalog)
        with self.db:self.db.execute("UPDATE request_approval SET state='pending' WHERE request_id=?",(rid,))
        queue=self.get(self.delegate,'/api/requests?scope=all').json
        self.assertEqual(len(queue['items']),1)
        for field in ('Fictional requester','owner_id','requesters'):self.assertNotIn(field,json.dumps(queue))
        self.assertFalse(queue['items'][0]['canManage'])
        self.assertEqual(self.post(self.delegate,f'/api/admin/requests/{rid}/decision',{'decision':'approved'}).status_code,200)
        self.assertEqual(self.get(self.delegate,f'/api/requests/{rid}/releases').status_code,403)
        self.assertEqual(self.post(self.delegate,url,body).status_code,403)


    def test_only_admin_can_read_one_active_members_grants(self):
        self.grant('requests.approve')
        url=f'/api/admin/users/{self.delegate}/privileges'
        for actor in (self.member,self.delegate):
            self.assertEqual(self.get(actor,url).status_code,403)
        result=self.get(1,url).json
        self.assertEqual(result['id'],self.delegate)
        self.assertEqual(result['labels'],CAPABILITIES)
        self.assertEqual({k for k,v in result['capabilities'].items() if v},{'requests.view','requests.approve'})
        self.assertEqual(self.get(1,'/api/admin/users/1/privileges').status_code,404)
        with self.db:self.db.execute('UPDATE gather_user SET disabled=1 WHERE id=?',(self.delegate,))
        self.assertEqual(self.get(1,url).status_code,404)


class LocalInvitationTests(AdministrationFixture):
    def guest(self):
        client=self.app.test_client()
        session=client.get('/api/session',base_url=self.config['public_url']).json
        return client,{'X-CSRF-Token':session['csrf']}

    def test_pending_list_never_reveals_codes_and_revocation_is_versioned(self):
        route='/api/admin/local-invitations'
        data={'username':'fictional-pending','displayName':'Fictional pending member'}
        first=self.post(1,route,data).json
        self.assertEqual(self.get(self.member,route).status_code,403)
        listed=self.get(1,route)
        self.assertIn('no-store',listed.headers['Cache-Control'])
        self.assertNotIn(first['code'],listed.get_data(as_text=True))
        self.assertEqual(listed.json['items'][0]['expiresAt'],first['expiresAt'])
        request={'username':first['username'],'expiresAt':first['expiresAt']}
        self.assertEqual(self.post(1,route+'/revoke',request,False).status_code,403)
        recent=self.post(1,route,data).json
        self.assertEqual(self.post(1,route+'/revoke',request).status_code,400)
        request['expiresAt']=recent['expiresAt']
        self.assertEqual(self.post(self.member,route+'/revoke',request).status_code,403)
        self.assertEqual(self.post(1,route+'/revoke',request).status_code,200)
        self.assertEqual(self.get(1,route).json['items'],[])
        client,headers=self.guest()
        self.assertEqual(client.post('/api/auth/local-invitation',
            json={'code':recent['code'],'password':'fictional-unused-password'},headers=headers,
            base_url=self.config['public_url']).status_code,400)

    def test_issuer_demotion_invalidates_codes_even_after_reactivation(self):
        route='/api/admin/local-invitations'
        data={'username':'fictional-delegate-invite','displayName':'Fictional pending member'}
        with self.db:self.db.execute('UPDATE gather_user SET is_admin=1 WHERE id=?',(self.delegate,))
        invite=self.post(self.delegate,route,data)
        self.assertEqual(invite.status_code,201)
        self.assertEqual(len(self.get(1,route).json['items']),1)
        with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=?',(self.delegate,))
        self.assertEqual(self.db.execute('SELECT count(*) FROM local_invitation').fetchone()[0],0)
        with self.db:self.db.execute('UPDATE gather_user SET is_admin=1 WHERE id=?',(self.delegate,))
        client,headers=self.guest()
        self.assertEqual(client.post('/api/auth/local-invitation',
            json={'code':invite.json['code'],'password':'fictional-unused-password'},headers=headers,
            base_url=self.config['public_url']).status_code,400)

    def test_member_accepts_once_and_can_sign_in_without_media_account(self):
        route='/api/admin/local-invitations'
        details={'username':'Fictional-Member','displayName':'Fictional local member'}
        self.assertEqual(self.post(self.member,route,details).status_code,403)
        self.assertEqual(self.post(1,route,details,False).status_code,403)
        invite=self.post(1,route,details)
        self.assertEqual(invite.status_code,201)
        self.assertIn('no-store',invite.headers['Cache-Control'])
        code=invite.json['code']
        self.assertNotEqual(self.db.execute('SELECT digest FROM local_invitation').fetchone()[0],code)
        client,headers=self.guest()
        data={'code':code,'password':'fictional-member-password'}
        accept='/api/auth/local-invitation'
        self.assertEqual(client.post(accept,json=data,base_url=self.config['public_url']).status_code,403)
        response=client.post(accept,json=data,headers=headers,base_url=self.config['public_url'])
        self.assertEqual(response.status_code,200)
        session=client.get('/api/session',base_url=self.config['public_url']).json
        self.assertFalse(session['user']['admin'])
        self.assertEqual(session['user']['username'],'fictional-member')
        self.assertEqual(client.get('/api/admin/users',base_url=self.config['public_url']).status_code,403)
        other,headers=self.guest()
        self.assertEqual(other.post(accept,json=data,headers=headers,base_url=self.config['public_url']).status_code,400)
        login=other.post('/api/login',json={'username':'FICTIONAL-MEMBER','password':data['password']},
                         headers=headers,base_url=self.config['public_url'])
        self.assertEqual(login.status_code,200)

    def test_local_reset_revokes_old_sessions_and_retains_member_identity(self):
        route='/api/admin/local-invitations'
        credentials={'username':'Fictional-Reset','displayName':'Fictional reset member'}
        first=self.post(1,route,credentials).json
        first_client,headers=self.guest()
        accept='/api/auth/local-invitation'
        response=first_client.post(accept,json={'code':first['code'],'password':'fictional-old-password'},
                                   headers=headers,base_url=self.config['public_url'])
        self.assertEqual(response.status_code,200)
        old_id=first_client.get('/api/session',base_url=self.config['public_url']).json['user']['id']
        reset=self.post(1,route,{'username':credentials['username'],'reset':True})
        self.assertEqual(reset.status_code,201)
        second,headers=self.guest()
        response=second.post(accept,json={'code':reset.json['code'],'password':'fictional-new-password'},
                             headers=headers,base_url=self.config['public_url'])
        self.assertEqual(response.status_code,200)
        self.assertIsNone(first_client.get('/api/session',base_url=self.config['public_url']).json['user'])
        self.assertEqual(second.get('/api/session',base_url=self.config['public_url']).json['user']['id'],old_id)

class DelegationTests(AdministrationFixture):
    def test_request_management_does_not_grant_deletion_of_other_members_history(self):
        self.grant('requests.manage');library=Library(self.db)
        identity=library.request(Principal(self.member,True),self.catalog)
        response=self.clients[self.delegate].delete(f'/api/requests/{identity}',base_url=self.config['public_url'],json={},headers={'X-CSRF-Token':'fictional-csrf'})
        self.assertEqual(response.status_code,403);self.assertTrue(self.db.execute('SELECT 1 FROM request WHERE id=?',(identity,)).fetchone())
        group,_=library.request_group(Principal(self.member,True),root_catalog_id=self.catalog,source_ref='fictional:collection',title='Fictional collection',members=[self.catalog],expected_count=1,source_complete=True)
        response=self.clients[self.delegate].delete(f'/api/collection-requests/{group}',base_url=self.config['public_url'],json={},headers={'X-CSRF-Token':'fictional-csrf'})
        self.assertEqual(response.status_code,403)
        shown=self.get(self.delegate,'/api/requests?scope=all').json['collections'][0]
        self.assertFalse(shown['canDelete']);self.assertTrue(all(not row['canDelete'] for row in shown['items']))

    def test_approval_permission_revoked_before_final_transaction_cannot_approve(self):
        from storiesonhand_core.request_policy import decide
        from storiesonhand_core.privileges import allows
        request_id=Library(self.db).request(Principal(self.member,True),self.catalog)
        with self.db:self.db.execute("UPDATE request_approval SET state='pending' WHERE request_id=?",(request_id,))
        self.grant('requests.approve');calls=0
        def checked(db,actor,key):
            nonlocal calls
            permitted=allows(db,actor,key);calls+=1
            if calls==1:
                with self.db:self.db.execute("DELETE FROM user_privilege WHERE user_id=? AND capability='requests.approve'",(self.delegate,))
            return permitted
        with patch('storiesonhand_core.privileges.allows',side_effect=checked),self.assertRaises(PermissionError):decide(self.db,Principal(self.delegate),request_id,'approved')
        self.assertEqual(self.db.execute('SELECT state FROM request_approval WHERE request_id=?',(request_id,)).fetchone()[0],'pending')

    def test_stale_admin_principal_cannot_grant_permissions_after_demotion(self):
        actor=Principal(self.delegate,is_admin=True)
        with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=?',(self.delegate,))
        with self.assertRaises(PermissionError):save(self.db,actor,self.other,{key:True for key in CAPABILITIES})
    def test_grants_are_admin_only_csrf_protected_and_granular(self):
        body={key:True for key in CAPABILITIES}
        path=f'/api/admin/users/{self.delegate}/privileges'
        self.assertEqual(self.post(self.member,path,body).status_code,403)
        self.assertEqual(self.post(1,path,body,False).status_code,403)
        self.assertEqual(self.post(1,path,dict(body,unexpected=True)).status_code,400)
        result=self.post(1,path,{key:key=='requests.approve' for key in CAPABILITIES})
        self.assertEqual(result.status_code,200);self.assertTrue(result.json['capabilities']['requests.view'])
        self.assertFalse(result.json['capabilities']['requests.manage']);self.assertFalse(result.json['capabilities']['issues.view'])
        self.assertEqual(self.get(self.delegate,'/api/admin/users').status_code,403)
        self.assertEqual(self.get(self.delegate,'/api/admin/privileges').status_code,403)

    def test_bulk_permissions_are_atomic_and_leave_unselected_permissions_alone(self):
        self.grant('issues.reply','requests.manage')
        path='/api/admin/privileges/bulk'
        body={'userIds':[self.delegate,self.member],'changes':{'requests.view':False,'issues.resolve':True}}
        self.assertEqual(self.post(self.member,path,body).status_code,403)
        self.assertEqual(self.post(1,path,body,False).status_code,403)
        self.assertEqual(self.post(1,path,dict(body,userIds=[self.delegate,1])).status_code,400)
        original=capabilities(self.db,Principal(self.delegate))
        self.assertTrue(original['requests.manage'])
        self.assertFalse(original['issues.resolve'])
        changed=self.post(1,path,body)
        self.assertEqual(changed.status_code,200)
        values={row['id']:row['capabilities'] for row in changed.json['members']}
        self.assertTrue(values[self.delegate]['issues.reply'])
        self.assertTrue(values[self.member]['issues.resolve'])
        self.assertTrue(values[self.member]['issues.view'])
        self.assertFalse(values[self.delegate]['requests.manage'])
        self.assertFalse(capabilities(self.db,Principal(self.other))['issues.view'])

    def test_delegated_queue_hides_owner_identity_but_allows_only_assigned_tasks(self):
        request_id=Library(self.db).request(Principal(self.member,True),self.catalog)
        with self.db:self.db.execute("UPDATE request_approval SET state='pending' WHERE request_id=?",(request_id,))
        self.grant('requests.view')
        queue=self.get(self.delegate,'/api/requests?scope=all')
        self.assertEqual(queue.status_code,200);self.assertEqual(len(queue.json['items']),1)
        encoded=json.dumps(queue.json)
        self.assertTrue('Fictional requester' not in encoded);self.assertTrue('owner_id' not in encoded);self.assertTrue('requesters' not in queue.json)
        self.assertFalse(queue.json['items'][0]['canManage']);self.assertFalse(queue.json['items'][0]['canOpenFiles'])
        path=f'/api/admin/requests/{request_id}/decision'
        self.assertEqual(self.post(self.delegate,path,{'decision':'approved'}).status_code,403)
        self.grant('requests.approve')
        self.assertEqual(self.post(self.delegate,path,{'decision':'approved'}).status_code,200)
        self.assertEqual(self.get(self.delegate,f'/api/requests/{request_id}/releases').status_code,403)
        self.assertEqual(self.get(self.delegate,'/api/requests?owner='+str(self.member)).status_code,403)

    def test_issue_view_reply_and_resolution_are_independent_and_hide_people(self):
        issue=Community(self.db).create(Principal(self.member,True),self.catalog,'video','Fictional picture problem')
        self.assertEqual(self.get(self.delegate,f'/api/issues/{issue}').status_code,403)
        self.grant('issues.view')
        result=self.get(self.delegate,f'/api/issues/{issue}')
        self.assertEqual(result.status_code,200);self.assertNotIn('owner_id',result.json['issue'])
        self.assertEqual(self.post(self.delegate,f'/api/issues/{issue}/comments',{'body':'Fictional reply'}).status_code,403)
        self.assertEqual(self.post(self.delegate,f'/api/issues/{issue}/state',{'state':'resolved'}).status_code,403)
        self.grant('issues.reply','issues.resolve')
        self.assertEqual(self.post(self.delegate,f'/api/issues/{issue}/comments',{'body':'Fictional reply'}).status_code,200)
        self.assertEqual(self.post(self.delegate,f'/api/issues/{issue}/state',{'state':'resolved'}).status_code,200)
        own=self.get(self.member,f'/api/issues/{issue}');self.assertTrue(all('author' not in row for row in own.json['comments']))

    def test_revoked_or_disabled_delegate_immediately_loses_access(self):
        self.grant('requests.manage');self.assertTrue(self.get(self.delegate,'/api/session').json['user']['capabilities']['requests.manage'])
        self.grant();self.assertFalse(self.get(self.delegate,'/api/session').json['user']['capabilities']['requests.manage'])
        self.grant('issues.view')
        with self.db:self.db.execute('UPDATE gather_user SET disabled=1 WHERE id=?',(self.delegate,))
        self.assertEqual(self.get(self.delegate,'/api/issues').status_code,401)


class InstanceTests(AdministrationFixture):
    def test_instance_changes_are_private_validated_encrypted_and_survive_restart(self):
        self.assertEqual(self.get(self.member,'/api/admin/instance').status_code,403)
        value=dict(InstanceSettings(self.config).value,name='Fictional household',metadataLanguage='fr-FR',metadataRegion='FR',connectTimeout=4,readTimeout=12)
        credential=secrets.token_urlsafe(24);value['outboundProxy']={'url':'http://proxy.example.invalid:8080','username':'fictional','password':credential}
        self.assertEqual(self.post(1,'/api/admin/instance',value,False).status_code,403)
        response=self.post(1,'/api/admin/instance',value);self.assertEqual(response.status_code,200)
        self.assertTrue(credential not in json.dumps(response.json));self.assertTrue(credential.encode() not in (self.root/'instance.enc').read_bytes())
        restored=InstanceSettings(dict(self.config));self.assertTrue(restored.value['outboundProxy']['password']==credential)
        self.assertEqual(restored.value['metadataLanguage'],'fr-FR')
        public=self.get(self.member,'/api/session').json['instance'];self.assertEqual(set(public),{'name','welcome'})
        self.assertEqual(self.post(1,'/api/admin/instance',dict(value,proxyHops=1,trustedProxyCidrs=['0.0.0.0/0'])).status_code,400)
        self.assertEqual(self.post(1,'/api/admin/instance',dict(value,readTimeout=999)).status_code,400)

    def test_catalog_uses_configured_language_region_timeouts_and_proxy(self):
        self.config['tmdb_key']=secrets.token_urlsafe(20)
        value=dict(InstanceSettings(self.config).value,metadataLanguage='de-DE',metadataRegion='DE',connectTimeout=4,readTimeout=10,
                   outboundProxy={'url':'http://proxy.example.invalid:8080','username':'','password':''})
        InstanceSettings(self.config).save(Principal(1,is_admin=True),value)
        catalog=Catalog(self.config);client=MagicMock();client.__enter__.return_value=client;client.get.return_value.status_code=200;client.get.return_value.content=b'{}';client.get.return_value.json.return_value={}
        with patch('storiesonhand_web.catalog.requests.Session',return_value=client):catalog.tmdb('configuration')
        self.assertEqual(client.get.call_args.kwargs['timeout'],(4,10));self.assertEqual(client.get.call_args.kwargs['params']['language'],'de-DE')
        self.assertEqual(client.get.call_args.kwargs['params']['region'],'DE');self.assertFalse(client.trust_env)
        client.proxies.update.assert_called_once()

    def test_proxy_headers_apply_only_to_explicit_trusted_peer(self):
        value=dict(InstanceSettings(self.config).value,proxyHops=1,trustedProxyCidrs=['192.0.2.0/24'])
        self.assertEqual(self.post(1,'/api/admin/instance',value).status_code,200)
        def inspect(environ,start_response):
            start_response('200 OK',[]);return [str((environ['REMOTE_ADDR'],environ['wsgi.url_scheme'])).encode()]
        middleware=InstanceSettings(self.config).middleware(inspect)
        for peer,expected in [('192.0.2.1',"('198.51.100.2', 'https')"),('203.0.113.1',"('203.0.113.1', 'http')")]:
            environment={'REMOTE_ADDR':peer,'wsgi.url_scheme':'http','HTTP_X_FORWARDED_FOR':'198.51.100.2','HTTP_X_FORWARDED_PROTO':'https'}
            self.assertEqual(b''.join(middleware(environment,lambda *args:None)).decode(),expected)

    def test_diagnostics_are_admin_only_and_exclude_private_config_and_records(self):
        self.assertEqual(self.get(self.member,'/api/admin/diagnostics').status_code,403)
        Library(self.db).request(Principal(self.member,True),self.catalog)
        result=self.get(1,'/api/admin/diagnostics');self.assertEqual(result.status_code,200);self.assertTrue(result.json['redacted'])
        text=json.dumps(result.json)
        self.assertTrue(all(value not in text for value in [self.item['title'],'Fictional requester',str(self.root),self.config['session_secret'],self.config['public_url']]))
        self.assertEqual(result.json['counts']['requests'],1)


class RequestOptionApiTests(AdministrationFixture):
    def test_demotion_while_waiting_for_engine_lock_cannot_save_foreign_request_options(self):
        request_id=Library(self.db).request(Principal(self.member,True),self.catalog)
        with self.db:self.db.execute('UPDATE gather_user SET is_admin=1 WHERE id=?',(self.delegate,))
        fixture=self
        class DemoteOnEnter:
            def __enter__(self):
                with fixture.db:fixture.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=?',(fixture.delegate,))
            def __exit__(self,*args):return False
        with patch.object(self.app.extensions['engine'],'lock',DemoteOnEnter()):
            response=self.post(self.delegate,f'/api/requests/{request_id}/options',{'variant':'standard'})
        self.assertEqual(response.status_code,403)

    def test_account_merge_rejects_conflicting_option_snapshots_without_changing_jobs(self):
        from storiesonhand_core.request_options import RequestOptions
        library=Library(self.db);first=library.request(Principal(self.member,True),self.catalog);second=library.request(Principal(self.other,True),self.catalog)
        RequestOptions(self.db).save(Principal(self.member,True),first,{'variant':'standard'})
        # An explicit HD cap and a legacy standard request have different identities.
        with self.assertRaises(ValueError):Accounts(self.db,self.config['owner']).merge(Principal(1,is_admin=True),target_id=self.member,source_ids=[self.other])
        self.assertEqual(self.db.execute('SELECT count(*) FROM request WHERE id IN (?,?)',(first,second)).fetchone()[0],2)

    def test_profile_resolution_with_explicit_routing(self):
        from storiesonhand_core.request_options import RequestOptions
        self.admin=self.delegate
        with self.db:self.db.execute('UPDATE gather_user SET is_admin=1 WHERE id=?',(self.admin,))
        choices=self.get(self.admin,'/api/request-options?catalogId='+str(self.catalog)).json
        self.assertTrue(choices['canConfigure'])
        self.assertNotIn('path',json.dumps(choices))
        profile=choices['defaultProfileId']
        self.assertIn(profile,[p['id'] for p in choices['profiles']])
        body={'catalogId':self.catalog,'options':{'profileId':profile,'useProfileQuality':True}}
        self.assertEqual(self.post(self.member,'/api/requests',body).status_code,403)
        saved=self.post(self.admin,'/api/requests',body)
        self.assertEqual(saved.status_code,201)
        routing=RequestOptions(self.db).snapshot(saved.json['id'])
        self.assertIsNone(routing['variant'])
        self.assertEqual(routing['profileId'],profile)

    def test_separate_variants_and_profile_options_are_owner_scoped(self):
        profiles=Profiles(self.db);movie_profile=profiles.defaults()['movie']
        first=self.post(self.member,'/api/requests',{'catalogId':self.catalog,'variant':'standard','options':{}})
        second=self.post(self.member,'/api/requests',{'catalogId':self.catalog,'variant':'4k','options':{}})
        self.assertEqual(first.status_code,201);self.assertEqual(second.status_code,201);self.assertNotEqual(first.json['id'],second.json['id'])
        identity=first.json['id'];path=f'/api/requests/{identity}/options'
        self.assertEqual(self.get(self.other,path).status_code,403)
        self.assertEqual(self.post(self.member,path,{'profileId':movie_profile},False).status_code,403)
        self.assertEqual(self.post(self.member,path,{'variant':'4k'}).status_code,403)
        self.grant('requests.manage');self.assertEqual(self.get(self.delegate,path).status_code,200)
        self.assertTrue('path' not in json.dumps(self.get(self.member,'/api/request-options?catalogId='+str(self.catalog)).json))

    def test_invalid_options_do_not_create_a_request_or_spend_budget(self):
        response=self.post(self.member,'/api/requests',{'catalogId':self.catalog,'options':{'profileId':999999}})
        self.assertEqual(response.status_code,403);self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],0)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request_budget').fetchone()[0],0)

    def test_member_or_delegate_cannot_choose_clear_or_read_advanced_overrides(self):
        profile=Profiles(self.db).defaults()['movie']
        for options in ({'profileId':profile},{'profileId':None},{'folderId':None}):
            self.assertEqual(self.post(self.member,'/api/requests',{'catalogId':self.catalog,'options':options}).status_code,403)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request_budget').fetchone()[0],0)
        created=self.post(self.member,'/api/requests',{'catalogId':self.catalog,'variant':'4k','options':{}});self.assertEqual(created.status_code,201)
        path=f"/api/requests/{created.json['id']}/options"
        self.assertEqual(self.post(1,path,{'variant':'4k','profileId':profile}).status_code,200)
        self.grant('requests.manage')
        for actor in (self.member,self.delegate):
            shown=self.get(actor,path);self.assertNotIn('profileId',shown.json['options']);self.assertNotIn('profiles',shown.json);self.assertNotIn('folders',shown.json)
            for body in ({},{'profileId':None},{'folderId':None}):self.assertEqual(self.post(actor,path,body).status_code,403)
        self.assertEqual(self.get(1,path).json['options']['profileId'],profile)

    def test_second_variant_counts_against_weekly_budget(self):
        body={'approvalRequired':False,'weeklyLimits':{kind:1 if kind=='movie' else 0 for kind in KINDS}}
        self.assertEqual(self.post(1,'/api/admin/request-policy',{'userId':self.member,'settings':body}).status_code,200)
        self.assertEqual(self.post(self.member,'/api/requests',{'catalogId':self.catalog}).status_code,201)
        self.assertEqual(self.post(self.member,'/api/requests',{'catalogId':self.catalog,'variant':'4k'}).status_code,400)

    def test_stable_channel_starts_at_one(self):
        from storiesonhand_web.updates import release_stage
        for version,stage in [('0.9.132','beta'),('1.0.0-rc.1','rc'),('1.0.0','stable'),('1.0.1','stable'),('development','development')]:
            self.assertEqual(release_stage(version),stage)

    def test_version_is_available_to_members_and_identifies_the_public_beta(self):
        import os
        with patch.dict(os.environ, {'STORIESONHAND_VERSION':'0.2.4-beta.1','STORIESONHAND_REVISION':'a'*40}):
            response=self.get(self.member,'/api/version')
        self.assertEqual(response.status_code,200)
        self.assertEqual(response.json['version'],'0.2.4-beta.1')
        self.assertEqual(response.json['stage'],'beta')
        self.assertEqual(response.json['revision'],'a'*40)
        self.assertNotIn('settings',response.json)


if __name__=='__main__':unittest.main()
