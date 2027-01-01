"""Verified media rosters, pre-provisioning and explicitly approved account links."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from datetime import datetime,timezone
from pathlib import Path
import sqlite3
import threading
import requests
from defusedxml import ElementTree

from storiesonhand_core.accounts import Accounts,DisabledAccountLink
from storiesonhand_core.library import Principal
from .media_auth import MediaAuth

class DirectoryError(Exception):pass

class UserDirectory:
    def __init__(self,config):
        self.config=config;self.sources=config.get('user_directory',{})
        self.database=Path(config.get('data_dir','/data'))/'gather.sqlite3'
        self.lock=threading.Lock();self.trigger=threading.Event()
        self.started=False

    def read(self,url,headers):
        try:
            r=requests.get(url,headers=headers,timeout=(3,10),allow_redirects=False)
            if r.status_code!=200 or len(r.content)>4_000_000:raise DirectoryError()
            return r
        except requests.RequestException:raise DirectoryError() from None

    def fetch(self,provider):
        source=self.sources[provider];server_id=self.config['media_providers'][provider]['server_id']
        if provider=='plex':
            headers={'X-Plex-Token':source['token'],'Accept':'application/json'}
            owner=self.read('https://plex.tv/api/v2/user',headers).json()
            expected=[b['remote_id'] for b in self.config.get('owner_bindings',[]) if b['provider']=='plex' and b['server_id']==server_id]
            if expected and str(owner.get('id')) not in expected:raise DirectoryError()
            shared=ElementTree.fromstring(self.read('https://plex.tv/api/servers/'+server_id+'/shared_servers',headers).content)
            home=ElementTree.fromstring(self.read('https://plex.tv/api/home/users',headers).content)
            rows={str(owner['id']):{'name':owner.get('username') or owner.get('title'),'email':owner.get('email',''),'active':True,'admin':True}}
            for node in shared:
                identity=node.get('userID')
                if identity:rows[identity]={'name':node.get('username') or node.get('email') or 'Plex member','email':node.get('email',''),'active':True,'admin':False}
            for node in home:
                identity=node.get('id')
                if identity in rows:rows[identity]['name']=node.get('title') or rows[identity]['name']
                elif identity and not node.get('username') and not node.get('email'):
                    rows[identity]={'name':node.get('title') or 'Plex Home member','email':'','active':True,'admin':False}
            return [dict(row,provider=provider,server_id=server_id,remote_id=identity) for identity,row in rows.items()]
        base=self.config['media_providers'][provider]['url'].rstrip('/')
        identity=self.read(base+'/System/Info/Public',{}).json()
        if identity.get('Id')!=server_id:raise DirectoryError()
        headers=MediaAuth(self.config).header('gather-user-directory',source['api_key'])
        users=self.read(base+'/Users',headers).json()
        if not isinstance(users,list):raise DirectoryError()
        return [{'provider':provider,'server_id':server_id,'remote_id':str(user['Id']),
                 'name':str(user['Name']),'email':user.get('ConnectUserName','') if '@' in (user.get('ConnectUserName') or '') else '',
                 'active':not user.get('Policy',{}).get('IsDisabled',False) and user.get('Policy',{}).get('EnableRemoteAccess',True),
                 'admin':bool(user.get('Policy',{}).get('IsAdministrator'))} for user in users]

    def sync(self):
        if not self.lock.acquire(blocking=False):return False
        try:
            def fetch(provider):
                try:return provider,self.fetch(provider),True
                except Exception:return provider,[],False
            with ThreadPoolExecutor(max_workers=3) as pool:snapshots=list(pool.map(fetch,self.sources))
            with closing(sqlite3.connect(self.database,timeout=20)) as db:
                db.row_factory=sqlite3.Row;accounts=Accounts(db,self.config['owner'])
                for provider,rows,ok in snapshots:
                    if ok:
                        server=self.config['media_providers'][provider]['server_id'];seen=set()
                        for entry in rows:accounts.provision(entry);seen.add(entry['remote_id'])
                        with db:
                            for row in db.execute('SELECT remote_id FROM media_membership WHERE provider=? AND server_id=?',(provider,server)).fetchall():
                                if row[0] not in seen:db.execute('UPDATE media_membership SET active=0 WHERE provider=? AND server_id=? AND remote_id=?',(provider,server,row[0]))
                    with db:db.execute('''INSERT INTO directory_status VALUES(?,?,?,?,?) ON CONFLICT(provider) DO UPDATE SET
                        ok=excluded.ok,message=excluded.message,checked_at=excluded.checked_at,user_count=excluded.user_count''',
                        (provider,int(ok),'Synced from the server.' if ok else 'Sync unavailable; existing accounts were kept.',datetime.now(timezone.utc).isoformat(),
                         len(rows) if ok else db.execute('SELECT count(*) FROM media_membership WHERE provider=? AND active=1',(provider,)).fetchone()[0]))
                # Only exact IDs in owner-approved groups may be combined. Neither
                # username nor email is an automatic ownership/privilege proof.
                for group in self.config.get('verified_account_groups',[]):
                    def lookup(entry):
                        row=db.execute('SELECT user_id FROM media_identity WHERE provider=? AND server_id=? AND remote_id=?',
                                       (entry['provider'],entry['server_id'],entry['remote_id'])).fetchone()
                        return accounts.canonical(row[0]) if row else None
                    target=lookup(group['primary'])
                    if not target:continue
                    sources={lookup(entry) for entry in group['accounts']}-{None,target}
                    if sources:
                        try:
                            accounts.merge(Principal(1,is_admin=True),target_id=target,source_ids=sorted(sources),evidence='owner-confirmed-server-roster')
                        except DisabledAccountLink:
                            # Leave the entire group separate. Continue syncing other groups.
                            continue
            return True
        finally:self.lock.release()

    def start(self):
        if not self.sources or self.started:return
        self.started=True
        def run():
            while True:
                try:self.sync()
                except Exception:pass # Never log private API response/credential values.
                self.trigger.wait(3600);self.trigger.clear()
        threading.Thread(target=run,name='gather-user-directory',daemon=True).start()

    def refresh(self):self.trigger.set()
