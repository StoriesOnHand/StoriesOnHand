"""Managed reader identities, explicit library grants and recoverable native setup.

Display names and email addresses are never identity evidence. Existing native
accounts are neither adopted nor reset. Credentials stay encrypted at rest and
are returned only by the authenticated owner's explicit credential action.
"""
import base64
import hashlib
import hmac
import json
import secrets
import string
import sqlite3
import threading
import time
from contextlib import contextmanager,closing,ExitStack
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

from cryptography.fernet import Fernet
import requests

from storiesonhand_core.content_policy import ContentPolicies, KINDS
from .services import ServiceError
from .addresses import valid_url

PROVIDERS = ('kavita', 'grimmory')
SCHEMA = '''
CREATE TABLE IF NOT EXISTS reader_grant(
 user_id INTEGER NOT NULL,provider TEXT NOT NULL,server_key TEXT NOT NULL,
 libraries TEXT NOT NULL,policy_key TEXT NOT NULL,
 PRIMARY KEY(user_id,provider,server_key));
CREATE TABLE IF NOT EXISTS reader_account(
 user_id INTEGER NOT NULL,provider TEXT NOT NULL,server_key TEXT NOT NULL,
 username TEXT NOT NULL,remote_id TEXT,state TEXT NOT NULL,secret BLOB NOT NULL,
 message TEXT NOT NULL DEFAULT '',updated REAL NOT NULL,
 PRIMARY KEY(user_id,provider,server_key));
CREATE UNIQUE INDEX IF NOT EXISTS reader_native_identity ON reader_account(provider,server_key,remote_id) WHERE remote_id IS NOT NULL;
CREATE TABLE IF NOT EXISTS reader_default(provider TEXT NOT NULL,server_key TEXT NOT NULL,libraries TEXT NOT NULL,PRIMARY KEY(provider,server_key));
CREATE TABLE IF NOT EXISTS reader_work(user_id INTEGER NOT NULL,provider TEXT NOT NULL,server_key TEXT NOT NULL,owner TEXT NOT NULL,expires REAL NOT NULL,PRIMARY KEY(user_id,provider,server_key));
CREATE TABLE IF NOT EXISTS reader_alternative(id INTEGER PRIMARY KEY,user_id INTEGER NOT NULL,provider TEXT NOT NULL,server_key TEXT NOT NULL,username TEXT NOT NULL,remote_id TEXT NOT NULL,state TEXT NOT NULL,secret BLOB NOT NULL,message TEXT NOT NULL DEFAULT '',updated REAL NOT NULL,libraries TEXT NOT NULL,policy_key TEXT NOT NULL);
CREATE UNIQUE INDEX IF NOT EXISTS reader_alternative_identity ON reader_alternative(provider,server_key,remote_id);
'''


def policy_key(policy):
    return ContentPolicies.fingerprint(policy)


def restricted(policy):
    return (policy.get('age') is not None or policy.get('movieRating') is not None
            or policy.get('tvRating') is not None or set(policy.get('allowedKinds', [])) != set(KINDS))


def library_ids(value):
    if (not isinstance(value, list) or not 1 <= len(value) <= 100
            or any(type(x) is not int or x < 1 for x in value)):
        raise ValueError('Choose one or more reader libraries.')
    return sorted(set(value))


def native_admin(value):
    permissions = value.get('permissions') if isinstance(value, dict) else None
    if not isinstance(permissions, dict):
        raise ServiceError('Reader permissions could not be verified.')
    flags = [permissions[k] for k in ('admin', 'isAdmin', 'permissionAdmin') if k in permissions]
    if not flags or any(type(flag) is not bool for flag in flags):
        raise ServiceError('Reader permissions could not be verified.')
    return any(flags)


class NativeReader:
    def __init__(self, provider, settings, transport=None):
        if provider not in PROVIDERS:
            raise ValueError('Choose a supported reader.')
        self.provider, self.settings = provider, settings
        self.base = valid_url(settings['url'])
        self.transport = transport or requests
        self.headers = {}
        self.identified_admin=False

    def call(self, method, path, **kwargs):
        try:
            with self.transport.request(method, self.base + path, headers=self.headers,
                                        timeout=(3, 12), allow_redirects=False, stream=True, **kwargs) as response:
                if response.status_code not in (200, 201, 204):
                    raise ServiceError('The reader rejected account setup. Check its connection and permissions.')
                chunks = []; size = 0
                for chunk in response.iter_content(65536):
                    size += len(chunk)
                    if size > 2_000_000:
                        raise ServiceError('The reader account response is too large.')
                    chunks.append(chunk)
                content = b''.join(chunks)
                return json.loads(content) if content else None
        except (requests.RequestException, ValueError):
            raise ServiceError('The reader could not complete account setup. No existing password was changed.') from None

    def admin(self):
        if self.provider == 'kavita':
            key=self.settings.get('api_key')
            if not isinstance(key,str) or not key:raise ServiceError('Connect a reader administrator to manage reader accounts.')
            self.headers = {'x-api-key': key}
        else:
            self.headers={}
            if not self.settings.get('username') or not self.settings.get('password'):
                raise ServiceError('Connect a reader administrator to manage reader accounts.')
            value = self.call('POST', '/api/v1/auth/login', json={
                'username': self.settings['username'], 'password': self.settings['password']})
            token = value.get('accessToken') if isinstance(value, dict) else None
            if not isinstance(token, str) or not 16 <= len(token) <= 16000:
                raise ServiceError('The reader did not supply a valid administrator session.')
            self.headers = {'Authorization': 'Bearer ' + token}
            me = self.call('GET', '/api/v1/users/me')
            if not native_admin(me):
                raise ServiceError('Connect a reader administrator to create member accounts.')

    def libraries(self):
        self.admin()
        rows = self.call('GET', '/api/library/libraries' if self.provider == 'kavita' else '/api/v1/libraries')
        if not isinstance(rows, list) or len(rows) > 1000:
            raise ServiceError('The reader library list is unavailable.')
        return [{'id': x['id'], 'name': str(x.get('name', 'Library'))[:200]}
                for x in rows if isinstance(x, dict) and type(x.get('id')) is int and x['id'] > 0]

    def create(self, username, secret, libraries, checkpoint):
        self.admin()
        if self.provider == 'grimmory':
            self.call('POST', '/api/v1/auth/register', json={
                'username': username, 'name': username, 'email': username + '@accounts.invalid',
                'password': secret['password'], 'selectedLibraries': libraries,
                'permissionAdmin': False, 'permissionDownload': True,
                'permissionAccessOpds': True})
        else:
            if self.settings.get('invitation_logging_safe') is not True:
                raise ServiceError('Reader invitations require a version that omits setup links from logs.')
            if 'confirmation' not in secret:
                # A non-email native invite avoids transmitting a setup link to an
                # unrelated mailbox. Kavita supports its local invitation flow.
                value = self.call('POST', '/api/account/invite', json={
                    # Kavita adds Pleb itself for a non-admin invitation. Sending
                    # it twice makes native Identity reject the second addition.
                    'email': username, 'roles': ['Login', 'Download', 'Bookmark', 'Change Password'], 'libraries': libraries,
                    'ageRestriction': {'ageRating': -1, 'includeUnknowns': True}})
                link = value.get('emailLink') if isinstance(value, dict) else None
                if not isinstance(link, str) or len(link) > 16000:
                    raise ServiceError('The reader invitation could not be verified.')
                query = parse_qs(urlsplit(link).query)
                token = query.get('token', [''])[0]
                email = query.get('email', [''])[0]
                if not token or email != username:
                    raise ServiceError('The reader invitation did not match the new account.')
                secret['confirmation'] = token
                checkpoint(secret, 'invited')
            self.call('POST', '/api/account/confirm-email', json={
                'email': username, 'username': username, 'password': secret['password'],
                'token': secret['confirmation']})

    def identify(self, username, password, *, allow_admin=False):
        self.headers = {}
        if self.provider == 'kavita':
            me = self.call('POST', '/api/account/login', json={'username': username, 'password': password})
            # Login proves control of the generated credential; library assignment
            # is checked independently through the administrator's native roster.
            native_id = me.get('id') if isinstance(me, dict) else None
            if not isinstance(me, dict) or not isinstance(me.get('username'), str) or me['username'].casefold() != username.casefold():
                raise ServiceError('Reader identity verification failed.')
            self.admin()
            members = self.call('GET', '/api/users')
            if not isinstance(members, list):
                raise ServiceError('The reader account list is unavailable.')
            matches = [x for x in members if isinstance(x, dict) and isinstance(x.get('username'), str) and x['username'].casefold() == username.casefold()]
            if len(matches) != 1:
                raise ServiceError('Reader account ownership could not be verified.')
            me = matches[0]
            native_id = me.get('id', native_id)
            roles = me.get('roles', [])
            if not isinstance(roles, list) or any(not isinstance(x, str) for x in roles):
                raise ServiceError('Reader permissions could not be verified.')
            self.identified_admin=any(x.casefold() in ('admin','administrator') for x in roles)
            if not allow_admin and self.identified_admin:
                raise ServiceError('A managed member must not have reader administrator privileges.')
            libraries = me.get('libraries')
            if not isinstance(libraries, list):raise ServiceError('Reader libraries could not be verified.')
            ids = [x.get('id') if isinstance(x, dict) else x for x in libraries]
        else:
            value = self.call('POST', '/api/v1/auth/login', json={'username': username, 'password': password})
            token = value.get('accessToken') if isinstance(value, dict) else None
            if not isinstance(token, str):
                raise ServiceError('Reader identity verification failed.')
            self.headers = {'Authorization': 'Bearer ' + token}
            me = self.call('GET', '/api/v1/users/me')
            self.identified_admin=native_admin(me)
            if not isinstance(me, dict) or me.get('username') != username or (not allow_admin and self.identified_admin):
                raise ServiceError('Reader member permissions did not match the requested account.')
            native_id = me.get('id')
            libraries = me.get('assignedLibraries')
            if not isinstance(libraries, list):raise ServiceError('Reader libraries could not be verified.')
            ids = [x.get('id') if isinstance(x, dict) else None for x in libraries]
        if type(native_id) is not int or native_id < 1 or any(type(x) is not int or x < 1 for x in ids):
            raise ServiceError('The reader did not supply a stable account identity.')
        return str(native_id), sorted(ids)

    def member(self,remote_id,username,*,allow_admin=False):
        """Use the administrator's stable native ID, never a member password."""
        self.admin()
        if self.provider=='kavita':
            rows=self.call('GET','/api/users')
            if not isinstance(rows,list):raise ServiceError('The reader member list is unavailable.')
            matches=[x for x in rows if isinstance(x,dict) and str(x.get('id'))==str(remote_id) and x.get('username')==username]
            if len(matches)!=1:raise ServiceError('The native reader identity changed. Review the linked account.')
            me=matches[0];roles=me.get('roles')
            if not isinstance(roles,list) or any(not isinstance(x,str) for x in roles):raise ServiceError('Reader permissions could not be verified.')
            self.identified_admin=any(x.casefold() in ('admin','administrator') for x in roles)
            if self.identified_admin and not allow_admin:raise ServiceError('Reader administrator accounts need separate permission management.')
            values=me.get('libraries')
        else:
            me=self.call('GET','/api/v1/users/'+str(remote_id))
            self.identified_admin=native_admin(me)
            if not isinstance(me,dict) or str(me.get('id'))!=str(remote_id) or me.get('username')!=username or (self.identified_admin and not allow_admin):raise ServiceError('Reader member permissions could not be verified.')
            values=me.get('assignedLibraries')
        if not isinstance(values,list):raise ServiceError('Reader libraries could not be verified.')
        ids=[x.get('id') if isinstance(x,dict) else x for x in values]
        if any(type(x) is not int or x<1 for x in ids):raise ServiceError('Reader libraries could not be verified.')
        return me,sorted(ids)

    def verify_admin(self,remote_id,username):
        self.member(remote_id,username,allow_admin=True)
        if not self.identified_admin:raise ServiceError('Reader permissions changed. Verify its saved sign-in before changing content settings.')

    def assign_libraries(self, remote_id, username, libraries):
        me,_=self.member(remote_id,username)
        if self.provider == 'kavita':
            # The grant endpoint validates complete native LibraryDto objects,
            # even though it changes membership by ID. Keep those objects inside
            # this adapter; public configuration receives only names and IDs.
            roster = self.call('GET','/api/library/libraries')
            if not isinstance(roster,list) or len(roster)>1000:raise ServiceError('The reader library list is unavailable.')
            chosen = [row for row in roster if isinstance(row,dict) and type(row.get('id')) is int and row['id'] in libraries]
            if sorted(x['id'] for x in chosen) != libraries:
                raise ServiceError('Reader libraries changed. Refresh the library list.')
            self.call('POST', '/api/library/grant-access', json={'username': username, 'selectedLibraries': chosen})
        else:
            self.call('PUT', '/api/v1/users/' + str(remote_id), json={
                'name': me.get('name'), 'email': me.get('email'), 'assignedLibraries': libraries})
        _,actual=self.member(remote_id,username)
        if actual != libraries:
            raise ServiceError('The reader did not confirm the requested library permissions.')


class ReaderAccounts:
    def __init__(self, config, db, adapter=NativeReader):
        self.config, self.db, self.adapter = config, db, adapter
        self.db.executescript(SCHEMA)
        raw = hashlib.sha256((config['session_secret'] + '\0stories-reader-accounts-v1').encode()).digest()
        self.cipher = Fernet(base64.urlsafe_b64encode(raw))

    def setting(self, provider):
        if provider not in PROVIDERS:
            raise ValueError('Choose a supported reader.')
        value = self.config.get('services', {}).get(provider, {})
        if not value.get('url') or not value.get('public_url'):
            raise ValueError('An administrator must connect this reader first.')
        valid_url(value['url']);valid_url(value['public_url'])
        return value

    def server_key(self, provider):
        return hashlib.sha256(self.setting(provider)['url'].rstrip('/').encode()).hexdigest()

    def default(self, actor, provider, libraries):
        if not actor.is_admin:
            raise PermissionError('Only administrators can configure reader libraries.')
        ids = library_ids(libraries)
        actual = self.adapter(provider, self.setting(provider)).libraries()
        if not set(ids).issubset(x['id'] for x in actual):
            raise ValueError('Choose existing reader libraries.')
        with self.db:
            self.db.execute('INSERT INTO reader_default VALUES(?,?,?) ON CONFLICT(provider,server_key) DO UPDATE SET libraries=excluded.libraries',
                            (provider, self.server_key(provider), json.dumps(ids)))

    def update_policy(self, actor, user_id, body, grants=None):
        with ExitStack() as stack:
            for provider in sorted(self.connected()):stack.enter_context(self.lease(user_id,provider))
            return self._update_policy(actor,user_id,body,grants)

    def _update_policy(self, actor, user_id, body, grants=None):
        """Changing an age cap requires fresh, verified native library assignments.

        There is no reliable cross-reader title-rating filter. An administrator
        therefore reviews whole-library suitability rather than inheriting adult
        access after a stricter Stories on Hand policy is selected.
        """
        if not actor.is_admin:raise PermissionError('Only administrators can change content settings.')
        user=self.active(user_id)
        policy = ContentPolicies.normalize(body)
        current = ContentPolicies(self.db).get(user_id)
        rows=self.bindings(user_id)
        if policy_key(current) == policy_key(policy) and grants is None:
            return ContentPolicies(self.db).save(user_id, body)
        independent=[];members=[]
        for row in rows:
            value=json.loads(self.cipher.decrypt(row['secret']))
            if value.get('native_admin') is True and user['is_admin']:
                self.adapter(row['provider'],self.setting(row['provider'])).verify_admin(row['remote_id'],row['username'])
                independent.append(row)
            else:members.append(row)
        rows=members
        required = {row['provider'] for row in rows}
        if required and (not isinstance(grants, dict) or not required.issubset(grants)):
            raise ValueError('Review the libraries for every linked reader before changing content settings.')
        if grants is not None and (not isinstance(grants, dict) or not set(grants).issubset(self.connected())):
            raise ValueError('Choose connected reader libraries.')
        selections = {}
        for provider, selected in (grants or {}).items():
            ids = library_ids(selected)
            actual = self.adapter(provider, self.setting(provider)).libraries()
            if not set(ids).issubset(x['id'] for x in actual):raise ValueError('Choose existing reader libraries.')
            selections[provider] = ids
        # Native changes are verified before committing the new local content cap.
        # An interrupted operation requires another explicit administrator review.
        for row in rows:
            provider = row['provider']
            self.adapter(provider, self.setting(provider)).assign_libraries(row['remote_id'], row['username'], selections[provider])
        with self.db:
            self.db.execute('INSERT INTO user_content_policy VALUES(?,?) ON CONFLICT(user_id) DO UPDATE SET settings=excluded.settings', (user_id, json.dumps(policy)))
            for provider, selected in selections.items():
                self.db.execute('INSERT INTO reader_grant VALUES(?,?,?,?,?) ON CONFLICT(user_id,provider,server_key) DO UPDATE SET libraries=excluded.libraries,policy_key=excluded.policy_key',
                                (user_id, provider, self.server_key(provider), json.dumps(selected), policy_key(policy)))
                self.db.execute('UPDATE reader_alternative SET libraries=?,policy_key=? WHERE user_id=? AND provider=? AND server_key=?',
                                (json.dumps(selected),policy_key(policy),user_id,provider,self.server_key(provider)))
            for row in independent:
                self.db.execute('UPDATE reader_grant SET policy_key=? WHERE user_id=? AND provider=? AND server_key=?',(policy_key(policy),user_id,row['provider'],row['server_key']))
                self.db.execute('UPDATE reader_alternative SET policy_key=? WHERE user_id=? AND provider=? AND server_key=? AND remote_id=?',(policy_key(policy),user_id,row['provider'],row['server_key'],row['remote_id']))
        return policy

    def link(self, actor, provider, username, password, account_id=None):
        with self.lease(actor.id,provider):return self._link(actor,provider,username,password,account_id)

    def _link(self, actor, provider, username, password, account_id=None):
        self.active(actor.id)
        if (not isinstance(username, str) or not 1 <= len(username) <= 150
                or not isinstance(password, str) or not 1 <= len(password) <= 1024):
            raise ValueError('Enter your existing reader sign-in.')
        server = self.server_key(provider)
        if account_id is not None:
            if type(account_id) is not int or account_id<1:raise ValueError('Choose one of your reader accounts.')
            existing=self.db.execute('SELECT * FROM reader_alternative WHERE user_id=? AND provider=? AND server_key=? AND id=?',(actor.id,provider,server,account_id)).fetchone()
            if existing is None:raise ValueError('Choose one of your reader accounts.')
        else:existing=self.db.execute('SELECT * FROM reader_account WHERE user_id=? AND provider=? AND server_key=?',(actor.id,provider,server)).fetchone()
        policy = ContentPolicies(self.db).get(actor.id)
        if existing and existing['state']!='ready' and username!=existing['username']:
            raise ValueError('Review pending reader setup before linking a different sign-in.')
        adapter=self.adapter(provider,self.setting(provider))
        remote_id, assigned = adapter.identify(username, password, allow_admin=actor.is_admin)
        native_role=bool(getattr(adapter,'identified_admin',False))
        grant=self.db.execute('SELECT * FROM reader_grant WHERE user_id=? AND provider=? AND server_key=?',(actor.id,provider,server)).fetchone()
        if account_id is not None:grant=existing
        if restricted(policy) and not (native_role and actor.is_admin):
            if not grant or grant['policy_key']!=policy_key(policy) or assigned!=json.loads(grant['libraries']):raise PermissionError('Restricted accounts need administrator-reviewed reader libraries.')
        if existing:
            if existing['remote_id'] is not None and str(existing['remote_id'])!=remote_id:raise ValueError('This reader is already linked to a different native identity.')
            if self.db.execute('SELECT 1 FROM reader_account WHERE provider=? AND server_key=? AND remote_id=? AND user_id<>? UNION ALL SELECT 1 FROM reader_alternative WHERE provider=? AND server_key=? AND remote_id=? AND (? IS NULL OR id<>?)',(provider,server,remote_id,actor.id,provider,server,remote_id,account_id,account_id)).fetchone():
                raise ValueError('This native reader identity is already linked to another account.')
            if (restricted(policy) and not (native_role and actor.is_admin)) or existing['state']!='ready':
                if not grant or grant['policy_key']!=policy_key(policy) or assigned!=json.loads(grant['libraries']):raise PermissionError('An administrator must review the reader library permissions.')
            value=json.loads(self.cipher.decrypt(existing['secret']));value['password']=password;value['native_admin']=native_role;value.pop('confirmation',None)
            encrypted=self.cipher.encrypt(json.dumps(value).encode())
            with self.db:
                if account_id is None:self.db.execute("UPDATE reader_account SET secret=?,updated=?,remote_id=?,state='ready',message='' WHERE user_id=? AND provider=? AND server_key=?",(encrypted,time.time(),remote_id,actor.id,provider,server))
                else:self.db.execute("UPDATE reader_alternative SET secret=?,updated=?,message='' WHERE user_id=? AND provider=? AND server_key=? AND id=?",(encrypted,time.time(),actor.id,provider,server,account_id))
            return self.summary(actor.id,provider) if account_id is None else next(x for x in self.summaries(actor.id) if x.get('accountId')==account_id)
        if self.db.execute('SELECT 1 FROM reader_account WHERE provider=? AND server_key=? AND remote_id=? UNION ALL SELECT 1 FROM reader_alternative WHERE provider=? AND server_key=? AND remote_id=?', (provider, server, remote_id,provider,server,remote_id)).fetchone():
            raise ValueError('This reader account is already linked to another account.')
        with self.db:
            self.db.execute("INSERT INTO reader_account VALUES(?,?,?,?,?,'ready',?,'',?)",
                            (actor.id, provider, server, username, remote_id,
                             self.cipher.encrypt(json.dumps({'password': password, 'existing': True,'native_admin':native_role}).encode()), time.time()))
            self.db.execute('INSERT INTO reader_grant VALUES(?,?,?,?,?) ON CONFLICT(user_id,provider,server_key) DO UPDATE SET libraries=excluded.libraries,policy_key=excluded.policy_key',
                            (actor.id, provider, server, json.dumps(assigned), policy_key(policy)))
        return self.summary(actor.id, provider)

    def grant(self, actor, user_id, provider, libraries):
        with self.lease(user_id,provider):return self._grant(actor,user_id,provider,libraries)

    def _grant(self, actor, user_id, provider, libraries):
        if not actor.is_admin:
            raise PermissionError('Only administrators can choose reader library access.')
        user = self.db.execute('SELECT * FROM gather_user WHERE id=? AND merged_into IS NULL', (user_id,)).fetchone()
        if user is None or user['disabled']:
            raise ValueError('Choose an active account.')
        ids = library_ids(libraries)
        actual = self.adapter(provider, self.setting(provider)).libraries()
        if not set(ids).issubset(x['id'] for x in actual):
            raise ValueError('Choose existing libraries from this reader.')
        row = self.db.execute('SELECT * FROM reader_account WHERE user_id=? AND provider=? AND server_key=?',
                              (user_id, provider, self.server_key(provider))).fetchone()
        if row:
            if row['state'] != 'ready':raise ValueError('Finish or review the pending reader account before changing its libraries.')
            for binding in self.bindings(user_id,provider):
                self.adapter(provider,self.setting(provider)).assign_libraries(binding['remote_id'],binding['username'],ids)
        with self.db:
            self.db.execute('INSERT INTO reader_grant VALUES(?,?,?,?,?) ON CONFLICT(user_id,provider,server_key) DO UPDATE SET libraries=excluded.libraries,policy_key=excluded.policy_key',
                            (user_id, provider, self.server_key(provider), json.dumps(ids),
                             policy_key(ContentPolicies(self.db).get(user_id))))
            self.db.execute('UPDATE reader_alternative SET libraries=?,policy_key=? WHERE user_id=? AND provider=? AND server_key=?',
                            (json.dumps(ids),policy_key(ContentPolicies(self.db).get(user_id)),user_id,provider,self.server_key(provider)))

    def active(self, user_id):
        user = self.db.execute('SELECT * FROM gather_user WHERE id=? AND merged_into IS NULL', (user_id,)).fetchone()
        if user is None or user['disabled']:
            raise PermissionError('This account is not active.')
        return user

    @contextmanager
    def lease(self, user_id, provider):
        server = self.server_key(provider); owner = secrets.token_urlsafe(24); now = time.time()
        with self.db:
            self.db.execute('''INSERT INTO reader_work VALUES(?,?,?,?,?) ON CONFLICT(user_id,provider,server_key)
                DO UPDATE SET owner=excluded.owner,expires=excluded.expires WHERE reader_work.expires<?''',
                (user_id, provider, server, owner, now + 600, now))
            acquired = self.db.execute('SELECT owner FROM reader_work WHERE user_id=? AND provider=? AND server_key=?', (user_id, provider, server)).fetchone()[0] == owner
        if not acquired:raise ServiceError('Reader account setup is already running. Try again shortly.')
        try:yield
        finally:
            with self.db:self.db.execute('DELETE FROM reader_work WHERE user_id=? AND provider=? AND server_key=? AND owner=?', (user_id, provider, server, owner))

    def provision(self, user_id, provider):
        with self.lease(user_id, provider):return self._provision(user_id, provider)

    def _provision(self, user_id, provider):
        settings = self.setting(provider)
        self.active(user_id)  # raises for disabled or merged accounts
        if user_id!=1 and not self.db.execute('''SELECT 1 FROM media_identity i LEFT JOIN media_membership m USING(provider,server_id,remote_id)
                WHERE i.user_id=? AND coalesce(m.active,1)=1''',(user_id,)).fetchone():
            raise PermissionError('An active connected-server account is required for automatic reader setup.')
        server = self.server_key(provider)
        if self.db.execute('SELECT 1 FROM reader_account WHERE user_id=? AND provider=? AND server_key<>?',(user_id,provider,server)).fetchone() and not self.db.execute('SELECT 1 FROM reader_account WHERE user_id=? AND provider=? AND server_key=?',(user_id,provider,server)).fetchone():
            raise ValueError('The reader address changed. Link your existing reader sign-in before creating another account.')
        grant = self.db.execute('SELECT * FROM reader_grant WHERE user_id=? AND provider=? AND server_key=?',
                                (user_id, provider, server)).fetchone()
        policy = ContentPolicies(self.db).get(user_id)
        if grant is None and not restricted(policy) and user_id != 1:
            default = self.db.execute('SELECT libraries FROM reader_default WHERE provider=? AND server_key=?', (provider, server)).fetchone()
            if default:
                with self.db:
                    self.db.execute('INSERT INTO reader_grant VALUES(?,?,?,?,?) ON CONFLICT DO NOTHING',
                                    (user_id, provider, server, default['libraries'], policy_key(policy)))
                grant = self.db.execute('SELECT * FROM reader_grant WHERE user_id=? AND provider=? AND server_key=?', (user_id, provider, server)).fetchone()
        if not grant or grant['policy_key'] != policy_key(policy):
            raise ValueError('An administrator must approve reader libraries for this account and content policy.')
        row = self.db.execute('SELECT * FROM reader_account WHERE user_id=? AND provider=? AND server_key=?',
                              (user_id, provider, server)).fetchone()
        if row and row['state'] == 'ready':
            return self.summary(user_id, provider)
        if row is None:
            tag = hmac.new(self.config['session_secret'].encode(), f'{provider}:{user_id}'.encode(), hashlib.sha256).hexdigest()[:20]
            username = 'soh-' + tag
            secret = {'password': secrets.token_urlsafe(27)+secrets.choice(string.ascii_uppercase)+secrets.choice(string.ascii_lowercase)+secrets.choice(string.digits)+secrets.choice('!@#%')}
            with self.db:
                self.db.execute('INSERT INTO reader_account VALUES(?,?,?,?,NULL,?,?,?,?)',
                                (user_id, provider, server, username, 'prepared',
                                 self.cipher.encrypt(json.dumps(secret).encode()), '', time.time()))
        else:
            username = row['username']
            secret = json.loads(self.cipher.decrypt(row['secret']))
        adapter = self.adapter(provider, settings)

        def checkpoint(value, state):
            with self.db:
                self.db.execute('UPDATE reader_account SET state=?,secret=?,updated=? WHERE user_id=? AND provider=? AND server_key=?',
                                (state, self.cipher.encrypt(json.dumps(value).encode()), time.time(), user_id, provider, server))
        try:
            if row is not None and row['state'] != 'prepared':
                try:
                    remote_id, assigned = adapter.identify(username, secret['password'])
                except ServiceError:
                    if row['state'] == 'invited':
                        adapter.create(username, secret, json.loads(grant['libraries']), checkpoint)
                        remote_id, assigned = adapter.identify(username, secret['password'])
                    else:
                        raise ServiceError('A previous reader setup needs review; it will not create a duplicate or reset a password.') from None
            else:
                checkpoint(secret, 'creating')
                adapter.create(username, secret, json.loads(grant['libraries']), checkpoint)
                remote_id, assigned = adapter.identify(username, secret['password'])
            if assigned != json.loads(grant['libraries']):
                raise ServiceError('Reader library permissions need administrator review.')
            with self.db:
                self.db.execute("UPDATE reader_account SET remote_id=?,state='ready',message='',updated=? WHERE user_id=? AND provider=? AND server_key=?",
                                (remote_id, time.time(), user_id, provider, server))
        except ServiceError:
            with self.db:
                self.db.execute('UPDATE reader_account SET message=?,updated=? WHERE user_id=? AND provider=? AND server_key=?',
                                ('Reader setup needs review. Existing accounts and passwords were preserved.', time.time(), user_id, provider, server))
            raise
        return self.summary(user_id, provider)

    def summary(self, user_id, provider):
        self.setting(provider)
        row = self.db.execute('SELECT username,state,message,secret FROM reader_account WHERE user_id=? AND provider=? AND server_key=?',
                              (user_id, provider, self.server_key(provider))).fetchone()
        grant=self.db.execute('SELECT libraries FROM reader_grant WHERE user_id=? AND provider=? AND server_key=?',(user_id,provider,self.server_key(provider))).fetchone()
        return {'provider': provider, 'state': row['state'] if row else 'not-created',
                'username': row['username'] if row else None, 'message': row['message'] if row else '',
                'libraries':json.loads(grant[0]) if grant else [],
                'nativeAdministrator':bool(row and json.loads(self.cipher.decrypt(row['secret'])).get('native_admin')),
                'url': self.setting(provider)['public_url']}

    def credentials(self, actor, provider, account_id=None):
        user = self.db.execute('SELECT disabled,merged_into FROM gather_user WHERE id=?', (actor.id,)).fetchone()
        if user is None or user['disabled'] or user['merged_into'] is not None:
            raise PermissionError('This account is not active.')
        if account_id is not None:
            if type(account_id) is not int or account_id<1:raise ValueError('Choose one of your reader accounts.')
            row=self.db.execute("SELECT username,secret FROM reader_alternative WHERE user_id=? AND provider=? AND server_key=? AND state='ready' AND id=?",(actor.id,provider,self.server_key(provider),account_id)).fetchone()
        else:
            row = self.db.execute("SELECT username,secret FROM reader_account WHERE user_id=? AND provider=? AND server_key=? AND state='ready'",
                                  (actor.id, provider, self.server_key(provider))).fetchone()
        if row is None:
            raise ValueError('Your reader account is not ready.')
        value = json.loads(self.cipher.decrypt(row['secret']))
        return {'username': row['username'], 'password': value['password']}

    def connected(self):
        return [provider for provider in PROVIDERS if self.config.get('services', {}).get(provider, {}).get('url')
                and self.config.get('services', {}).get(provider, {}).get('public_url')]

    def own(self, actor):
        self.active(actor.id)
        return self.summaries(actor.id)

    def bindings(self,user_id,provider=None):
        rows=self.db.execute("SELECT * FROM reader_account WHERE user_id=? AND state='ready'",(user_id,)).fetchall()
        rows+=self.db.execute("SELECT * FROM reader_alternative WHERE user_id=? AND state='ready'",(user_id,)).fetchall()
        return [row for row in rows if row['provider'] in self.connected() and (provider is None or row['provider']==provider) and self.server_key(row['provider'])==row['server_key']]

    def summaries(self,user_id):
        result=[dict(self.summary(user_id,p),accountId=None) for p in self.connected()]
        for row in self.db.execute('SELECT id,provider,server_key,username,libraries,secret FROM reader_alternative WHERE user_id=?',(user_id,)):
            if row['provider'] in self.connected() and self.server_key(row['provider'])==row['server_key']:
                result.append({'provider':row['provider'],'state':'ready','username':row['username'],'message':'Additional linked reader account. Reading progress was preserved.','libraries':json.loads(row['libraries']),'nativeAdministrator':bool(json.loads(self.cipher.decrypt(row['secret'])).get('native_admin')),'accountId':row['id'],'url':self.setting(row['provider'])['public_url']})
        return result

    def configuration(self, actor):
        if not actor.is_admin:raise PermissionError('Only administrators can configure reader accounts.')
        result = []
        for provider in self.connected():
            item = {'provider': provider, 'libraries': [], 'defaultLibraries': [], 'message': ''}
            row = self.db.execute('SELECT libraries FROM reader_default WHERE provider=? AND server_key=?', (provider, self.server_key(provider))).fetchone()
            if row:item['defaultLibraries'] = json.loads(row[0])
            try:item['libraries'] = self.adapter(provider, self.setting(provider)).libraries()
            except (ServiceError, KeyError):item['message'] = 'Connect a reader administrator to configure automatic accounts.'
            result.append(item)
        return result

    def disable_default(self, actor, provider):
        if not actor.is_admin:raise PermissionError('Only administrators can configure reader accounts.')
        with self.db:self.db.execute('DELETE FROM reader_default WHERE provider=? AND server_key=?', (provider, self.server_key(provider)))


class ReaderWorker:
    """Background provisioning never adds latency to sign-in or catalog requests."""
    def __init__(self, config, adapter=NativeReader):
        self.config, self.adapter = config, adapter
        self.database = Path(config.get('data_dir', '/data')) / 'gather.sqlite3'
        self.trigger = threading.Event()
        self.started=False
        self.start_lock=threading.Lock()

    def tick(self):
        with closing(sqlite3.connect(self.database, timeout=10)) as db:
            db.row_factory = sqlite3.Row
            accounts = ReaderAccounts(self.config, db, self.adapter)
            for provider in accounts.connected():
                settings = accounts.setting(provider)
                if not (settings.get('api_key') if provider == 'kavita' else settings.get('username') and settings.get('password')):continue
                if provider == 'kavita' and settings.get('invitation_logging_safe') is not True:continue
                server = accounts.server_key(provider)
                users = db.execute('''SELECT u.id FROM gather_user u WHERE u.id<>1 AND u.disabled=0 AND u.merged_into IS NULL
                    AND EXISTS(SELECT 1 FROM media_identity i LEFT JOIN media_membership m USING(provider,server_id,remote_id) WHERE i.user_id=u.id AND coalesce(m.active,1)=1)
                    AND NOT EXISTS(SELECT 1 FROM reader_account r WHERE r.user_id=u.id AND r.provider=? AND r.server_key=? AND r.state='ready')
                    ORDER BY COALESCE((SELECT updated FROM reader_account r WHERE r.user_id=u.id AND r.provider=? AND r.server_key=?),0),u.id LIMIT 10000''', (provider, server, provider, server)).fetchall()
                attempted=0
                for user in users:
                    grant=db.execute('SELECT policy_key FROM reader_grant WHERE user_id=? AND provider=? AND server_key=?',(user['id'],provider,server)).fetchone()
                    policy=ContentPolicies(db).get(user['id'])
                    if grant:
                        if grant['policy_key']!=policy_key(policy):continue
                    elif restricted(policy) or not db.execute('SELECT 1 FROM reader_default WHERE provider=? AND server_key=?',(provider,server)).fetchone():continue
                    prior=db.execute('SELECT updated FROM reader_account WHERE user_id=? AND provider=? AND server_key=?',(user['id'],provider,server)).fetchone()
                    if prior and prior['updated']>time.time()-600:continue
                    attempted+=1
                    try:accounts.provision(user['id'], provider)
                    except (ValueError, PermissionError, ServiceError) as error:
                        from .diagnostics import Diagnostics
                        Diagnostics(self.database).record('reader.failed',error,component=provider,action='reader')
                    if attempted>=8:break

    def start(self):
        if self.config.get('testing') or self.config.get('disable_background'):return
        if not any((s.get('api_key') if p=='kavita' else s.get('username') and s.get('password')) and s.get('url') for p in PROVIDERS for s in [self.config.get('services',{}).get(p,{})]):return
        def run():
            while True:
                try:self.tick()
                except Exception as error:
                    from .diagnostics import Diagnostics
                    Diagnostics(self.database).record('reader.failed',error,component='readers',action='reader')
                self.trigger.wait(60); self.trigger.clear()
        with self.start_lock:
            if self.started:return
            self.started=True
            threading.Thread(target=run, name='storiesonhand-reader-accounts', daemon=True).start()
