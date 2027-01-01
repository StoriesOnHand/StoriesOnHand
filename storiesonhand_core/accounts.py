"""Stable user identities; never merge accounts by display name or email."""
import json
from datetime import datetime,timezone


class DisabledAccountLink(ValueError):
    '''Linking must not restore access through a different profile.'''


class Accounts:
    def __init__(self,connection,owner):
        self.db=connection
        self.db.executescript('''
          CREATE TABLE IF NOT EXISTS gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,
            is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1);
          CREATE TABLE IF NOT EXISTS media_identity(provider TEXT NOT NULL,server_id TEXT NOT NULL,remote_id TEXT NOT NULL,
            user_id INTEGER NOT NULL REFERENCES gather_user(id),PRIMARY KEY(provider,server_id,remote_id));
          CREATE TABLE IF NOT EXISTS user_preferences(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS media_membership(provider TEXT NOT NULL,server_id TEXT NOT NULL,remote_id TEXT NOT NULL,
            display_name TEXT NOT NULL,email TEXT NOT NULL DEFAULT '',active INTEGER NOT NULL DEFAULT 1,
            server_admin INTEGER NOT NULL DEFAULT 0,last_seen TEXT NOT NULL,
            PRIMARY KEY(provider,server_id,remote_id));
          CREATE TABLE IF NOT EXISTS account_audit(id INTEGER PRIMARY KEY,actor_id INTEGER,event TEXT NOT NULL,
            details TEXT NOT NULL,created_at TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS directory_status(provider TEXT PRIMARY KEY,ok INTEGER NOT NULL,
            message TEXT NOT NULL,checked_at TEXT NOT NULL,user_count INTEGER NOT NULL DEFAULT 0);
        ''')
        columns={row[1] for row in self.db.execute('PRAGMA table_info(gather_user)')}
        for column,definition in [('merged_into','INTEGER'),('disabled','INTEGER NOT NULL DEFAULT 0')]:
            if column not in columns:
                with self.db:self.db.execute('ALTER TABLE gather_user ADD COLUMN '+column+' '+definition)
        with self.db:
            self.db.execute('INSERT INTO gather_user(id,username,display_name,is_admin) VALUES(1,?,?,1) ON CONFLICT DO NOTHING',
                            (owner['username'],owner.get('display_name',owner['username'])))

    def get(self,identity):
        row=self.db.execute('SELECT * FROM gather_user WHERE id=?',(identity,)).fetchone()
        return dict(row) if row and row['merged_into'] is None else None

    def external(self,provider,server_id,remote_id,display_name,*,owner_bindings=()):
        if provider not in ('plex','emby','jellyfin') or not all(isinstance(value,str) and 1<=len(value)<=150 for value in (server_id,remote_id,display_name)):
            raise ValueError('Invalid media account identity')
        # BEGIN IMMEDIATE prevents two simultaneous first logins creating two users.
        self.db.execute('BEGIN IMMEDIATE')
        try:
            row=self.db.execute('SELECT user_id FROM media_identity WHERE provider=? AND server_id=? AND remote_id=?',
                                (provider,server_id,remote_id)).fetchone()
            if row:
                user_id=row[0]
            else:
                owner_match=any(binding.get('provider')==provider and binding.get('server_id')==server_id
                                and binding.get('remote_id')==remote_id for binding in owner_bindings)
                user_id=1 if owner_match else self.db.execute(
                    'INSERT INTO gather_user(username,display_name,is_admin) VALUES(?,?,0)',
                    (display_name,display_name)).lastrowid
                self.db.execute('INSERT INTO media_identity VALUES(?,?,?,?)',(provider,server_id,remote_id,user_id))
            self.db.commit()
        except Exception:
            self.db.rollback()
            raise
        user=self.get(user_id)
        if not user or user['disabled']:raise PermissionError('This Stories on Hand account is disabled.')
        return user

    def canonical(self,identity):
        seen=set()
        while identity not in seen:
            seen.add(identity);row=self.db.execute('SELECT id,merged_into FROM gather_user WHERE id=?',(identity,)).fetchone()
            if row is None:return None
            if row['merged_into'] is None:return row['id']
            identity=row['merged_into']
        raise ValueError('Invalid account mapping')

    def audit(self,actor,event,details):
        self.db.execute('INSERT INTO account_audit(actor_id,event,details,created_at) VALUES(?,?,?,?)',
                        (actor,event,json.dumps(details),datetime.now(timezone.utc).isoformat()))

    def provision(self,entry,*,target_id=None):
        """A verified server snapshot may provision access, never merge by name/email."""
        provider,server,remote=(entry[k] for k in ('provider','server_id','remote_id'))
        if provider not in ('plex','emby','jellyfin') or not all(isinstance(v,str) and v for v in (server,remote,entry['name'])):
            raise ValueError('Invalid media account')
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            linked=self.db.execute('SELECT user_id FROM media_identity WHERE provider=? AND server_id=? AND remote_id=?',(provider,server,remote)).fetchone()
            if target_id is not None and not self.get(target_id):raise ValueError('Choose an existing Stories on Hand account')
            if linked:
                identity=self.canonical(linked[0])
                if target_id is not None and identity!=target_id:raise ValueError('This sign-in already belongs to another account; review a merge first')
            else:
                identity=target_id or self.db.execute('INSERT INTO gather_user(username,display_name,is_admin) VALUES(?,?,0)',(entry['name'],entry['name'])).lastrowid
                self.db.execute('INSERT INTO media_identity VALUES(?,?,?,?)',(provider,server,remote,identity))
                self.audit(None,'server-account-provisioned',{'userId':identity,'provider':provider,'remoteId':remote})
            self.db.execute('''INSERT INTO media_membership VALUES(?,?,?,?,?,?,?,?)
             ON CONFLICT(provider,server_id,remote_id) DO UPDATE SET display_name=excluded.display_name,email=excluded.email,
             active=excluded.active,server_admin=excluded.server_admin,last_seen=excluded.last_seen''',
             (provider,server,remote,entry['name'],entry.get('email',''),int(entry.get('active',True)),int(entry.get('admin',False)),datetime.now(timezone.utc).isoformat()))
        return identity

    def transfer_shelves(self,target,source):
        # IDs and membership stay stable for bookmarks and open shelf links.
        occupied={row[0].casefold() for row in self.db.execute(
            'SELECT name FROM reading_shelf WHERE owner_id=?',(target,))}
        shelves=self.db.execute('SELECT id,name FROM reading_shelf WHERE owner_id=? ORDER BY id',(source,)).fetchall()
        reserved=occupied | {name.casefold() for _,name in shelves}
        for shelf,name in shelves:
            new_name=name
            if name.casefold() in occupied:
                number=2
                while True:
                    suffix=f' ({number})'
                    new_name=name[:64-len(suffix)].rstrip()+suffix
                    if new_name.casefold() not in reserved:break
                    number+=1
            occupied.add(new_name.casefold())
            reserved.add(new_name.casefold())
            self.db.execute('UPDATE reading_shelf SET owner_id=?,name=? WHERE id=?',(target,new_name,shelf))

    def merge(self,principal,*,target_id,source_ids,evidence='owner-confirmed'):
        if not principal.is_admin:raise PermissionError('Administrator access required')
        if type(target_id) is not int or not source_ids or any(type(i) is not int for i in source_ids):raise ValueError('Choose the accounts to combine')
        source_ids=list(dict.fromkeys(source_ids))
        if 1 in source_ids:raise ValueError('The owner account must remain the primary account')
        if target_id in source_ids:raise ValueError('Choose different accounts')
        from .content_policy import ContentPolicies
        content_policies=ContentPolicies(self.db)
        self.db.execute('BEGIN IMMEDIATE')
        try:
            actor=self.get(principal.id)
            if not actor or not actor['is_admin'] or actor['disabled']:
                raise PermissionError('Active administrator access required')
            target=self.get(target_id);sources=[self.get(i) for i in source_ids]
            if not target or any(u is None for u in sources):raise ValueError('An account is no longer available')
            if target['disabled'] or any(u['disabled'] for u in sources):
                raise DisabledAccountLink('Disabled profiles cannot be linked. Review sign-in access in Household.')
            content_policies.merge(target_id,source_ids)
            tables={r[0] for r in self.db.execute("SELECT name FROM sqlite_master WHERE type='table'")}
            if target['is_admin'] and 'local_identity' in tables and any(
                    self.db.execute('SELECT 1 FROM local_identity WHERE user_id=?',(source,)).fetchone() for source in source_ids):
                raise ValueError('Choose a non-administrator target when linking a local member sign-in.')
            if 'reader_account' in tables:self.merge_readers(target_id,source_ids,content_policies,tables)
            for source in sources:
                source_id=source['id']
                if 'request_budget' in tables:self.db.execute('UPDATE request_budget SET owner_id=? WHERE owner_id=?',(target_id,source_id))
                requests=self.db.execute('SELECT id,catalog_id FROM request WHERE owner_id=?',(source_id,)).fetchall() if 'request' in tables else []
                for row in requests:
                    variant,edition=self.db.execute('SELECT variant,edition FROM request WHERE id=?',(row['id'],)).fetchone()
                    existing=self.db.execute('SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant=? AND edition=?',(target_id,row['catalog_id'],variant,edition)).fetchone()
                    if not existing:self.db.execute('UPDATE request SET owner_id=? WHERE id=?',(target_id,row['id']));continue
                    if 'request_options' in tables:
                        from .request_options import RequestOptions
                        options=RequestOptions(self.db)
                        if options.fingerprint(existing['id'])!=options.fingerprint(row['id']):raise ValueError('Duplicate requests have different profiles or destinations. Review their request options before linking accounts.')
                    if 'request_chapter_scope' in tables:
                        from . import chapter_scope
                        a=chapter_scope.get(self.db,existing['id'])
                        b=chapter_scope.get(self.db,row['id'])
                        if a and b and a!=b:
                            if a['source']!=b['source']:
                                raise ValueError('The chapter requests use different reading sources. Review them before linking accounts.')
                            item=json.loads(self.db.execute('SELECT metadata FROM catalog WHERE id=?',(row['catalog_id'],)).fetchone()[0])
                            for first,last in b['ranges']:
                                chapter_scope.save(self.db,existing['id'],item,{'from':first,'through':last},existing=True)
                        elif a and not b:
                            self.db.execute('DELETE FROM request_chapter_scope WHERE request_id=?',(existing['id'],))
                    if 'request_tv_scope' in tables:
                        from .seasons import SeasonRequests
                        scopes=SeasonRequests(self.db);source_scope=scopes.get(row['id']);target_scope=scopes.get(existing['id'])
                        if source_scope or target_scope:scopes.merge(existing['id'],source_scope or {'mode':'all','includeSpecials':False},existing_whole=target_scope is None)
                    if 'job_subscription' in tables:
                        self.db.execute('INSERT INTO job_subscription SELECT ?,job_id FROM job_subscription WHERE request_id=? ON CONFLICT DO NOTHING',(existing['id'],row['id']))
                        self.db.execute('DELETE FROM job_subscription WHERE request_id=?',(row['id'],))
                        self.db.execute('UPDATE acquisition_job SET request_id=? WHERE request_id=?',(existing['id'],row['id']))
                    if 'request_state' in tables:self.db.execute('DELETE FROM request_state WHERE request_id=?',(row['id'],))
                    if 'history_import' in tables:self.db.execute('UPDATE history_import SET request_id=? WHERE request_id=?',(existing['id'],row['id']))
                    if 'reading_history_import' in tables:self.db.execute('UPDATE reading_history_import SET request_id=? WHERE request_id=?',(existing['id'],row['id']))
                    if 'collection_request_member' in tables:
                        self.db.execute('''INSERT INTO collection_request_member(group_id,request_id,created_for_group)
                            SELECT group_id,?,0 FROM collection_request_member WHERE request_id=?
                            ON CONFLICT(group_id,request_id) DO UPDATE SET created_for_group=0''',(existing['id'],row['id']))
                    self.db.execute('DELETE FROM request WHERE id=?',(row['id'],))
                if 'taste_feedback' in tables:
                    self.db.execute('INSERT INTO taste_feedback SELECT ?,catalog_id,value FROM taste_feedback WHERE user_id=? ON CONFLICT DO NOTHING',(target_id,source_id))
                    self.db.execute('DELETE FROM taste_feedback WHERE user_id=?',(source_id,))
                if 'watchlist' in tables:
                    self.db.execute('INSERT INTO watchlist SELECT ?,catalog_id,created_at FROM watchlist WHERE user_id=? ON CONFLICT DO NOTHING',(target_id,source_id))
                    self.db.execute('DELETE FROM watchlist WHERE user_id=?',(source_id,))
                if 'reading_shelf' in tables:
                    self.transfer_shelves(target_id,source_id)
                if 'media_issue' in tables:self.db.execute('UPDATE media_issue SET owner_id=? WHERE owner_id=?',(target_id,source_id))
                if 'issue_comment' in tables:self.db.execute('UPDATE issue_comment SET author_id=? WHERE author_id=?',(target_id,source_id))
                self.db.execute('INSERT INTO user_preferences SELECT ?,settings FROM user_preferences WHERE user_id=? ON CONFLICT DO NOTHING',(target_id,source_id))
                self.db.execute('DELETE FROM user_preferences WHERE user_id=?',(source_id,))
                self.db.execute('UPDATE media_identity SET user_id=? WHERE user_id=?',(target_id,source_id))
                if 'local_identity' in tables:
                    self.db.execute('UPDATE local_identity SET user_id=? WHERE user_id=?',(target_id,source_id))
                    self.db.execute('DELETE FROM local_session WHERE user_id=?',(source_id,))
                if 'collection_request' in tables:
                    from .library import merge_collection_groups
                    merge_collection_groups(self.db,target_id,source_id)
                if 'media_auth_session' in tables:self.db.execute('DELETE FROM media_auth_session WHERE user_id=?',(source_id,))
                self.db.execute('UPDATE gather_user SET merged_into=?,disabled=1 WHERE id=?',(target_id,source_id))
            # Existing target permissions remain authoritative; an imported server
            # administrator flag never grants Stories on Hand administrator access.
            self.audit(principal.id,'accounts-linked',{'targetId':target_id,'sourceIds':source_ids,'evidence':evidence})
            self.db.commit()
        except Exception:self.db.rollback();raise
        return self.get(target_id)

    def merge_readers(self,target,sources,policies,tables):
        """Keep native accounts and progress; never orphan their encrypted sign-ins."""
        import time
        if not {'reader_grant','reader_alternative','reader_work'}.issubset(tables):
            raise ValueError('Upgrade reader account settings before linking these profiles.')
        ids=[target,*sources];marks=','.join('?' for _ in ids)
        if self.db.execute(f'SELECT 1 FROM reader_work WHERE user_id IN ({marks}) AND expires>?',(*ids,time.time())).fetchone():
            raise ValueError('Reader account setup is running. Wait for it to finish before linking profiles.')
        fingerprint=policies.fingerprint(policies.get(target))
        rows=self.db.execute(f'''SELECT r.state,g.policy_key FROM reader_account r LEFT JOIN reader_grant g
            USING(user_id,provider,server_key) WHERE r.user_id IN ({marks})''',ids).fetchall()
        rows+=self.db.execute(f'SELECT state,policy_key FROM reader_alternative WHERE user_id IN ({marks})',ids).fetchall()
        if any(row['state']!='ready' for row in rows):raise ValueError('Finish or review pending reader accounts before linking profiles.')
        if any(row['policy_key']!=fingerprint for row in rows):
            raise ValueError('Review reader libraries with matching content limits on these profiles before linking them.')
        for source in sources:
            for row in self.db.execute('''SELECT r.*,g.libraries,g.policy_key FROM reader_account r JOIN reader_grant g
                    USING(user_id,provider,server_key) WHERE r.user_id=?''',(source,)).fetchall():
                existing=self.db.execute('SELECT 1 FROM reader_account WHERE user_id=? AND provider=? AND server_key=?',(target,row['provider'],row['server_key'])).fetchone()
                if existing:
                    self.db.execute('''INSERT INTO reader_alternative(user_id,provider,server_key,username,remote_id,state,secret,message,updated,libraries,policy_key)
                        VALUES(?,?,?,?,?,?,?,?,?,?,?)''',(target,row['provider'],row['server_key'],row['username'],row['remote_id'],row['state'],row['secret'],row['message'],row['updated'],row['libraries'],row['policy_key']))
                    self.db.execute('DELETE FROM reader_account WHERE user_id=? AND provider=? AND server_key=?',(source,row['provider'],row['server_key']))
                else:self.db.execute('UPDATE reader_account SET user_id=? WHERE user_id=? AND provider=? AND server_key=?',(target,source,row['provider'],row['server_key']))
            self.db.execute('UPDATE reader_alternative SET user_id=? WHERE user_id=?',(target,source))
            self.db.execute('INSERT INTO reader_grant SELECT ?,provider,server_key,libraries,policy_key FROM reader_grant WHERE user_id=? ON CONFLICT DO NOTHING',(target,source))
            self.db.execute('DELETE FROM reader_grant WHERE user_id=?',(source,))
            self.db.execute('DELETE FROM reader_work WHERE user_id=?',(source,))

    def directory(self):
        result=[]
        for row in self.db.execute('SELECT * FROM gather_user WHERE merged_into IS NULL ORDER BY is_admin DESC,lower(display_name),id'):
            user={key:row[key] for key in ('id','username','display_name','is_admin','can_request','disabled')}
            user['accounts']=[dict(item) for item in self.db.execute('''SELECT i.provider,i.server_id,i.remote_id,
                coalesce(m.display_name,'') AS name,coalesce(m.email,'') AS email,coalesce(m.active,1) AS active,m.last_seen
                FROM media_identity i LEFT JOIN media_membership m USING(provider,server_id,remote_id) WHERE i.user_id=? ORDER BY i.provider''',(row['id'],))]
            result.append(user)
        return result

    def preferences(self,user_id):
        row=self.db.execute('SELECT settings FROM user_preferences WHERE user_id=?',(user_id,)).fetchone()
        return json.loads(row[0]) if row else {'recommendationsEnabled':True,'hideRequested':True}


class AuthSessions:
    def __init__(self,connection,secret):
        import base64,hashlib
        from cryptography.fernet import Fernet
        self.db=connection
        self.cipher=Fernet(base64.urlsafe_b64encode(hashlib.sha256(b'gather-media-session-v1\0'+secret.encode()).digest()))
        self.db.execute('CREATE TABLE IF NOT EXISTS media_auth_session(id TEXT PRIMARY KEY,user_id INTEGER NOT NULL,payload BLOB NOT NULL,checked REAL NOT NULL,expires REAL NOT NULL)')

    def create(self,user_id,identity):
        import secrets,time
        identifier=secrets.token_urlsafe(32)
        with self.db:
            self.db.execute('DELETE FROM media_auth_session WHERE expires<?',(time.time(),))
            self.db.execute('INSERT INTO media_auth_session VALUES(?,?,?,?,?)',
                            (identifier,user_id,self.cipher.encrypt(json.dumps(identity).encode()),time.time(),time.time()+7*86400))
        return identifier

    def get(self,identifier,user_id):
        import time
        from cryptography.fernet import InvalidToken
        row=self.db.execute('SELECT * FROM media_auth_session WHERE id=? AND user_id=? AND expires>?',
                            (identifier,user_id,time.time())).fetchone()
        if not row:return None
        try:return {'identity':json.loads(self.cipher.decrypt(row['payload'],ttl=7*86400)), 'checked':row['checked']}
        except (InvalidToken,ValueError):return None

    def checked(self,identifier):
        import time
        with self.db:self.db.execute('UPDATE media_auth_session SET checked=? WHERE id=?',(time.time(),identifier))

    def delete(self,identifier):
        with self.db:self.db.execute('DELETE FROM media_auth_session WHERE id=?',(identifier,))
