"""Administrator-only, read-only Seerr connector and resumable history import."""
from concurrent.futures import ThreadPoolExecutor, as_completed
from contextlib import closing
from collections import Counter
from pathlib import Path
from urllib.parse import urlsplit
import base64,hashlib,json,secrets,sqlite3,threading,time
import requests
import ipaddress
from cryptography.fernet import Fernet

from storiesonhand_core.history import SCHEMA,import_record,match_account
from storiesonhand_core.library import Library
from storiesonhand_core import seerr_migration as reviewed
from storiesonhand_core import imported_video_policy
from storiesonhand_core.reading_history import SCHEMA as READING_SCHEMA
from .catalog import CatalogUnavailable
from .connections import valid_url
from .services import ServiceError


def event_drafts(response):
    # Seerr NotificationAgentKey and Notification values. Never retain destinations.
    types=response.get('notificationTypes') if isinstance(response,dict) else None
    if not isinstance(types,dict):return {}
    result={}
    for channel in ('email','pushbullet','pushover','telegram'):
        flags=types.get(channel)
        if type(flags) is not int or not 0<=flags<8192 or flags&1:continue
        # Seerr 3.5.2 fills missing email choices with all events. The API
        # cannot distinguish that default from a deliberate all-events choice.
        if channel=='email' and flags==8190:continue
        events=[name for name,mask in [('request',2|4096),('approval',4|64|128),
                ('ready',8),('problem',16),('issue',256|512|1024|2048)] if flags&mask]
        if events:result[channel]=events
    return result


def helper_suggestions(flags):
    # https://github.com/seerr-team/seerr/blob/develop/server/lib/permissions.ts
    # Show explicit review suggestions only. Never translate a privileged role.
    # Bits 0 and 29 have no defined meaning in the verified Seerr 3.5.2 mask.
    if type(flags) is not int or not 0<=flags<2**31 or flags & (1|2|4|8|(1<<29)):
        return []
    return [key for key,mask in (
        ('requests.view',16384|16),('requests.approve',16),('requests.manage',16),
        ('issues.view',2097152|1048576),('issues.reply',1048576),('issues.resolve',1048576),
    ) if flags & mask]


class SeerrSource:
    def __init__(self,url,key):
        if isinstance(url,str):
            url=url.strip()
            bare='://' not in url
            if bare:url='http://'+url
            parsed=urlsplit(url)
            try:ipaddress.ip_address(parsed.hostname)
            except ValueError:pass
            else:
                if bare and parsed.port is None and parsed.path in ('','/'):url=url.rstrip('/')+':5055'
        self.url=valid_url(url)
        if urlsplit(self.url).query:raise ValueError('Use only the old Seerr address, without a query.')
        if not isinstance(key,str) or not 12<=len(key)<=4096 or any(c in key for c in '\r\n\0'):raise ValueError('Enter the Seerr API key from Settings → General.')
        self.key=key

    def get(self,path,**params):
        try:
            response=requests.get(self.url+'/api/v1/'+path,params=params,headers={'X-Api-Key':self.key,'Accept':'application/json'},allow_redirects=False,timeout=(3,15))
            if response.status_code!=200 or len(response.content)>8_000_000:raise ServiceError()
            return response.json()
        except (requests.RequestException,ValueError,ServiceError):raise ServiceError('Could not read old Seerr. Check its address, administrator API key and network access.') from None

    def pages(self,path):
        for attempt in range(2):
            rows={};offset=0
            while offset<20000:
                data=self.get(path,take=100,skip=offset,sort='created' if path=='user' else 'added',sortDirection='asc')
                if not isinstance(data,dict) or not isinstance(data.get('results'),list):raise ServiceError('The old server returned an unsupported Seerr response.')
                page=data['results'];total=int(data.get('pageInfo',{}).get('results',len(page)))
                for row in page:
                    if not isinstance(row,dict) or type(row.get('id')) is not int or row['id']<=0:raise ServiceError('Old Seerr returned an invalid record identity.')
                    rows[row['id']]=row
                offset+=len(page)
                if offset>=total or not page:break
            if len(rows)==total:return list(rows.values())
        raise ServiceError('Seerr changed while reading its history. Preview again; no data was imported.')

    @staticmethod
    def list_entry(row,owner=None):
        if not isinstance(row,dict):return None
        kind=row.get('mediaType') or row.get('type')
        identity=row.get('tmdbId')
        if type(identity) not in (str,int) or len(str(identity))>10:return None
        entry={'type':kind,'tmdbId':str(identity),'userId':owner,'createdAt':row.get('createdAt')}
        key=reviewed.catalog_key(entry)
        if not key:return None
        from storiesonhand_core.history import timestamp
        try:entry['createdAt']=timestamp(entry['createdAt'])
        except (TypeError,ValueError):entry['createdAt']=None
        entry['tmdbId']=key[1]
        return entry

    def tag_preview(self):
        # A single bounded read. Never pass tag matches into the manual import.
        try:
            data=self.get('blocklist',take=20,skip=0,filter='blocklistedTags')
            total=data.get('pageInfo',{}).get('results')
            page=data.get('results')
            if (type(total) is not int or not 0<=total<=2**31-1 or
                    not isinstance(page,list) or len(page)!=min(20,total)):
                return None
            sample=[]
            for row in page:
                entry=self.list_entry(row)
                if not entry or not isinstance(row.get('blocklistedTags'),str) or not row['blocklistedTags'].strip():
                    return None
                sample.append({'kind':entry['type'],'tmdbId':entry['tmdbId']})
            return {'total':total,'sample':sample}
        except (ServiceError,AttributeError,ValueError):
            return None

    def optional_lists(self,users):
        # An unavailable optional endpoint is not an empty, successful list.
        deadline=time.monotonic()+45;warnings=[];watchlists=[];blocks=[]
        def get(path,**params):
            if time.monotonic()>=deadline:raise ServiceError('List preview time limit reached.')
            return self.get(path,**params)
        try:
            expected=None;rows=[];offset=0
            while True:
                data=get('blocklist',take=100,skip=offset,filter='manual')
                if not isinstance(data,dict):raise ValueError()
                total=data.get('pageInfo',{}).get('results');page=data.get('results')
                if type(total) is not int or not 0<=total<=5000 or not isinstance(page,list) or len(page)>100:raise ValueError()
                if expected is not None and total!=expected:raise ValueError()
                expected=total;offset+=len(page)
                if offset>total or not page and offset!=total:raise ValueError()
                rows.extend(page)
                if offset==total:break
            if any(isinstance(row,dict) and row.get('blocklistedTags') is not None for row in rows):
                raise ValueError('Mixed tag and manual results.')
            candidates=[entry for row in rows if (entry:=self.list_entry(row))]
            if len({(entry['type'],entry['tmdbId']) for entry in candidates})!=len(candidates):
                raise ValueError('Repeated manual blocks across pages.')
            blocks=candidates
            if len(blocks)!=len(rows):warnings.append('Some blocklist rows lacked a supported TMDB identity.')
        except (ServiceError,ValueError,AttributeError):warnings.append('Seerr did not return a complete manual blocklist.')
        unavailable=invalid=0
        for user in users:
            if not user['identities']:continue
            try:
                rows=[];expected=None
                for n in range(1,51):
                    data=get('user/'+str(user['id'])+'/watchlist',page=n)
                    if not isinstance(data,dict):raise ValueError()
                    count=data.get('totalResults');pages=data.get('totalPages');page=data.get('results')
                    if (type(count) is not int or not 0<=count<=1000 or type(pages) is not int or not 0<=pages<=50
                        or data.get('page')!=n or not isinstance(page,list) or len(page)>20 or (expected is not None and expected!=count)):
                        raise ValueError()
                    expected=count;rows.extend(page)
                    if n>=pages:
                        if len(rows)!=count:raise ValueError()
                        break
                items=[entry for row in rows if (entry:=self.list_entry(row,user['id']))]
                if len(watchlists)+len(items)>5000:raise ValueError()
                unique={(entry['type'],entry['tmdbId']):entry for entry in items}
                if len(unique)!=len(items):raise ValueError()
                watchlists.extend(items);invalid+=len(rows)-len(items)
            except (ServiceError,ValueError,AttributeError):unavailable+=1
        if unavailable:warnings.append(f'{unavailable} watchlists could not be read completely and were skipped.')
        if invalid:warnings.append(f'{invalid} watchlist rows lacked a supported TMDB identity.')
        return {'watchlist':watchlists,'blocklist':blocks,'warnings':warnings}

    def snapshot(self):
        self.get('status');actor=self.get('auth/me')
        if not int(actor.get('permissions',0))&2:raise ServiceError('Use an administrator API key so all request owners are included.')
        servers={}
        tags=None
        try:
            settings=self.get('settings/main')
            server_type=settings.get('mediaServerType')
            value=settings.get('blocklistedTags')
            if isinstance(value,str):tags=bool(value.strip())
        except (ServiceError,AttributeError):server_type=None
        for provider,key in (('plex','machineId'),('jellyfin','serverId')):
            try:setting=self.get('settings/'+provider)
            except ServiceError:continue
            if isinstance(setting,dict):
                candidates={str(setting[name]) for name in ((key,'serverID') if provider=='jellyfin' else (key,)) if setting.get(name)}
                if len(candidates)==1:
                    servers['emby' if provider=='jellyfin' and server_type==3 else provider]=candidates.pop()
        users=[];permission_candidates=[]
        for row in self.pages('user'):
            identities=[]
            for provider,field in (('plex','plexId'),('jellyfin','jellyfinUserId'),('emby','jellyfinUserId')):
                if provider=='emby' and row.get('userType')!=4 or provider=='jellyfin' and row.get('userType')==4:continue
                if row.get(field) and provider in servers:
                    identities.append({'provider':provider,'server_id':servers[provider],'remote_id':str(row[field])})
            users.append({'id':row['id'],'name':str(row.get('displayName') or row.get('username') or row.get('plexUsername') or row.get('jellyfinUsername') or 'Seerr member')[:150],'identities':identities})
            flags=row.get('permissions')
            helpers=helper_suggestions(flags)
            if identities and helpers:users[-1]['helpers']=helpers
            if identities and type(flags) is int and 0<=flags<2**31 and not flags&10:
                permission_candidates.append((users[-1],flags))
        rows=[]
        usage={}
        for row in self.pages('request'):
            media=row.get('media') or {};owner=row.get('requestedBy') or {}
            if not isinstance(media,dict):
                raise ServiceError('Seerr returned invalid title data. Check the request history and preview again.')
            owner_id=owner.get('id') if isinstance(owner,dict) else None
            if type(owner_id) is not int or owner_id<=0:
                owner_id=None
            seasons=row.get('seasons')
            if seasons is None:
                seasons=[]
            if not isinstance(seasons,list) or any(not isinstance(s,dict) for s in seasons):
                raise ServiceError('Seerr returned invalid season data. Check the request history and preview again.')
            rows.append({'id':row['id'],'userId':owner_id,'type':row.get('type'),'tmdbId':str(media.get('tmdbId') or ''),
                'status':row.get('status',0),'mediaStatus':media.get('status4k' if row.get('is4k') else 'status',1),'createdAt':row.get('createdAt') or '','updatedAt':row.get('updatedAt') or row.get('createdAt') or '',
                'is4k':bool(row.get('is4k')),'seasons':[{k:s[k] for k in ('seasonNumber','status') if k in s} for s in seasons]})
            if owner_id is not None:
                usage.setdefault(owner_id,[]).append(dict(rows[-1],ignoreQuota=row.get('ignoreQuota',False)))
        # No password, media token, API key, session or source settings survive.
        # A one-way instance fingerprint survives using a different hostname
        # for the same server. The API credential itself is never persisted.
        lists=self.optional_lists(users)
        if tags is not None:
            matches=self.tag_preview()
            lists['tagReview']={'configured':tags,'matches':matches}
            if matches:
                tagged={(entry['kind'],entry['tmdbId']) for entry in matches['sample']}
                if any((entry['type'],entry['tmdbId']) in tagged for entry in lists['blocklist']):
                    lists['blocklist']=[]
                    lists['warnings'].append('Seerr returned the same title as manual and tag-based. Manual blocks were skipped. Refresh the preview.')
        deadline=time.monotonic()+25
        skipped=0
        for user,flags in permission_candidates:
            if time.monotonic()<deadline:
                try:
                    effective=self.get(f"user/{user['id']}/quota")
                    policy=imported_video_policy.source_policy(flags,effective,effective=True)
                    if policy:
                        for group in imported_video_policy.reconcile_usage(policy,effective,usage.get(user['id'],[]),time.time()):
                            lists['warnings'].append(f"Member {user['id']} has unverified rolling {group} usage. Only the limit and period will transfer.")
                except ServiceError:
                    policy=None
                    if time.monotonic()<deadline:
                        try:policy=imported_video_policy.source_policy(flags,self.get(f"user/{user['id']}/settings/main"))
                        except ServiceError:pass
                if policy is not None:
                    user['videoPolicy']=policy
                    continue
            skipped+=1
        if skipped:
            lists['warnings'].append(f'{skipped} member video policies could not be read or mapped completely. No policy will be imported for those accounts.')
        return {'source':'seerr:'+hashlib.sha256(self.key.encode()).hexdigest(),'users':users,'rows':sorted(rows,key=lambda row:(row['createdAt'],row['id'])),**lists}


class HistoryMigration:
    def __init__(self,config,catalog):
        self.config=config;self.catalog=catalog;self.database=Path(config.get('data_dir','/data'))/'gather.sqlite3';self.lock=threading.Lock()
        self.cipher=Fernet(base64.urlsafe_b64encode(hashlib.sha256((config['session_secret']+'\0history-preview-v1').encode()).digest()))
        with closing(self.connect()) as db:
            db.executescript(SCHEMA+READING_SCHEMA+'''CREATE TABLE IF NOT EXISTS history_plan(id TEXT PRIMARY KEY,actor INTEGER NOT NULL,payload BLOB NOT NULL,
                status TEXT NOT NULL,expires REAL NOT NULL,progress INTEGER NOT NULL DEFAULT 0,total INTEGER NOT NULL DEFAULT 0,result TEXT NOT NULL DEFAULT '{}');''')
            with db:db.execute("UPDATE history_plan SET status='interrupted' WHERE status='running'")

    def connect(self):
        db=sqlite3.connect(self.database,timeout=20);db.row_factory=sqlite3.Row;return db

    def preview(self,actor,url,key,notifications=False):
        source=SeerrSource(url,key)
        data=source.snapshot()
        if notifications:
            deadline=time.monotonic()+20
            skipped=0
            with closing(self.connect()) as db:
                linked={u['id']:match_account(db,u['identities']) for u in data['users']}
                counts=Counter(linked.values())
                matched_ids={uid for uid,target in linked.items() if target and counts[target]==1}
                if any(target and count>1 for target,count in counts.items()):
                    data.setdefault('warnings',[]).append('Notification preferences were skipped for shared account matches.')
            for member in data['users']:
                if member['id'] not in matched_ids:continue
                if time.monotonic()>=deadline:
                    skipped+=1
                    continue
                try:
                    member['eventDrafts']=event_drafts(source.get(f"user/{member['id']}/settings/notifications"))
                except ServiceError:skipped+=1
            if skipped:data.setdefault('warnings',[]).append(f'Notification settings unavailable for {skipped} accounts.')
        plan=secrets.token_urlsafe(24);users=[];matched=0
        requires_review='watchlist' in data
        requests=Counter(row['userId'] for row in data['rows'])
        movies=Counter(row['userId'] for row in data['rows'] if row.get('type')=='movie')
        series=Counter(row['userId'] for row in data['rows'] if row.get('type')=='tv')
        uhd=Counter(row['userId'] for row in data['rows'] if row.get('is4k') is True)
        watches=Counter(row['userId'] for row in data.get('watchlist',[]))
        with closing(self.connect()) as db:
            mappings={};eligible_policies=[]
            # Count even linked accounts that have no history to show in the preview.
            targets=[match_account(db,u['identities']) for u in data['users']]
            counts=Counter(targets)
            hidden_helpers=False
            for source_user,target in zip(data['users'],targets):
                source_id=source_user['id']
                count=requests[source_id];watch_count=watches[source_id]
                policy=source_user.get('videoPolicy')
                if not count and not watch_count and policy is None and not source_user.get('helpers') and not source_user.get('eventDrafts'):continue
                name=db.execute('SELECT display_name,is_admin FROM gather_user WHERE id=?',(target,)).fetchone() if target else None
                users.append({'sourceId':source_id,'sourceName':source_user['name'],'matched':bool(target),
                              'targetName':name[0] if name else None,'requests':count,'watchlist':watch_count,
                              'breakdown':dict(movies=movies[source_id],series=series[source_id],uhd=uhd[source_id],
                                               other=count-movies[source_id]-series[source_id]),
                              'videoPolicy':imported_video_policy.preview(policy) if name and not name[1] and not imported_video_policy.read(db,target) else None})
                if target and source_user.get('eventDrafts'):users[-1]['hasEvents']=True
                if name and not name[1] and target!=1 and source_user.get('helpers'):
                    if counts[target]==1:
                        users[-1]['helperReview']={'targetId':target,'suggestions':source_user['helpers']}
                    else:
                        hidden_helpers=True
                if users[-1]['videoPolicy'] is not None:eligible_policies.append(source_id)
                if target:mappings[str(source_id)]=target;matched+=count
            if hidden_helpers:
                data.setdefault('warnings',[]).append('Multiple Seerr accounts match one member. Helper suggestions are hidden for shared matches. Review permissions manually.')
            if requires_review:data.update(suggestions=mappings,eligiblePolicies=eligible_policies)
            with db:
                db.execute("DELETE FROM history_plan WHERE status<>'running' AND expires<?",(time.time(),))
                total=len(data['rows'])+len(data.get('watchlist',[]))+len(data.get('blocklist',[]))
                db.execute('INSERT INTO history_plan(id,actor,payload,status,expires,total) VALUES(?,?,?,?,?,?)',
                    (plan,actor,self.cipher.encrypt(json.dumps(data).encode()),'ready',time.time()+1800,total))
        return {'planId':plan,'requests':len(data['rows']),'matchedRequests':matched,'unmatchedRequests':len(data['rows'])-matched,'accounts':users,'tagReview':data.get('tagReview'),
                'watchlist':sum(watches.values()),'blocklist':len(data.get('blocklist',[])),'warnings':data.get('warnings',[]),
                'message':'Only reviewed matches and selected data will import. No downloads will start. Optional video policies can restrict future requests but cannot grant roles or wider access.'}

    def save_helper(self,db,actor,plan,body):
        from storiesonhand_core.privileges import save_many
        if (not isinstance(body,dict) or set(body)!={'sourceId','targetId','changes'}
                or type(body['sourceId']) is not int or len(plan)!=32):
            raise ValueError('Review one Seerr helper at a time.')
        source,target=body['sourceId'],body['targetId']

        def verify_match():
            # Check the encrypted preview under the same write lock as the grant.
            row=db.execute("SELECT payload FROM history_plan WHERE id=? AND actor=? AND status='ready' AND expires>?",
                           (plan,actor.id,time.time())).fetchone()
            if not row:raise ValueError('Preview Seerr again before changing helper permissions.')
            data=json.loads(self.cipher.decrypt(row[0]))
            matches=[u for u in data['users'] if match_account(db,u['identities'])==target]
            if (target==1 or data.get('suggestions',{}).get(str(source))!=target or len(matches)!=1
                    or matches[0]['id']!=source or not matches[0].get('helpers')):
                raise ValueError('Account match changed. Preview Seerr again.')

        return save_many(db,actor,[target],body['changes'],before_save=verify_match)

    def status(self,actor,plan):
        with closing(self.connect()) as db:row=db.execute('SELECT * FROM history_plan WHERE id=? AND actor=?',(plan,actor)).fetchone()
        if not row:raise ValueError('This import preview is not available for your account.')
        return {'status':row['status'],'progress':row['progress'],'total':row['total'],'result':json.loads(row['result'])}

    def start(self,actor,plan,review=None):
        if not self.config.get('tmdb_key') and not self.config.get('_shared_catalog'):raise ValueError('Connect TMDB in Settings → Connections before importing titles.')
        with closing(self.connect()) as db:
            db.execute('BEGIN IMMEDIATE')
            if not reviewed.is_admin(db,actor):raise PermissionError()
            row=db.execute('SELECT * FROM history_plan WHERE id=? AND actor=?',(plan,actor)).fetchone()
            if not row or row['expires']<time.time():raise ValueError('The preview expired. Connect to Seerr again.')
            if row['status']=='running':return self.status(actor,plan)
            if row['status']=='completed':return self.status(actor,plan)
            if db.execute("SELECT 1 FROM history_plan WHERE status='running'").fetchone():raise ValueError('Another history import is running. Wait for it to finish.')
            data=json.loads(self.cipher.decrypt(row['payload']))
            if 'suggestions' in data and row['status']=='ready':
                required={'sourceAccounts','watchlist','blocklist'}
                if not isinstance(review,dict) or not required <= set(review) <= required|{'permissions','notifications'}:raise ValueError('Review the Seerr account matches and lists before starting.')
                ids=review['sourceAccounts']
                if (not isinstance(ids,list) or len(ids)>len(data['suggestions']) or
                    any(type(v) is not int or str(v) not in data['suggestions'] for v in ids) or
                    any(type(review[key]) is not bool for key in set(review)-{'sourceAccounts'})):
                    raise ValueError('Review the verified account matches before importing.')
                data['review']={'owners':{str(v):data['suggestions'][str(v)] for v in ids},
                                'watchlist':review['watchlist'],'blocklist':review['blocklist'],'permissions':review.get('permissions',False),'notifications':review.get('notifications',False)}
                if not ids and (not review['blocklist'] or not data['blocklist']):
                    raise ValueError('Choose a verified account or the reviewed title blocklist.')
            with db:db.execute("UPDATE history_plan SET status='running',progress=0,payload=? WHERE id=?",
                               (self.cipher.encrypt(json.dumps(data).encode()),plan))
        threading.Thread(target=self.run,args=(plan,),daemon=True,name='seerr-history-import').start()
        return self.status(actor,plan)

    def metadata(self,entry):
        kind,identity=entry
        checked = time.time()
        data=self.catalog.tmdb(kind+'/'+identity,append_to_response='release_dates,content_ratings')
        if str(data.get('id'))!=identity:raise CatalogUnavailable()
        item=self.catalog.video(dict(data,genre_ids=[g['id'] for g in data.get('genres',[])]),kind)
        if not item:raise CatalogUnavailable()
        self.catalog.cached(('details',item['ref']),lambda:dict(data, _releaseCheckedAt=checked))
        item=self.catalog.details(item)
        if kind=='tv':item['seasonCounts']={str(s['season_number']):s['episode_count'] for s in data.get('seasons',[]) if type(s.get('episode_count')) is int and type(s.get('season_number')) is int}
        return item

    def run(self,plan):
        result={'importedRecords':0,'newRequests':0,'alreadyImported':0,'unmatchedRecords':0,'metadataUnavailable':0,'invalidRecords':0,'downloadsStarted':0,'watchlistAdded':0,'blocksAdded':0,'listSkipped':0,'policiesAdded':0,'policiesSkipped':0}
        try:
            with closing(self.connect()) as db:
                stored=db.execute('SELECT payload,actor FROM history_plan WHERE id=?',(plan,)).fetchone()
                actor=stored['actor'];data=json.loads(self.cipher.decrypt(stored['payload']))
                if not reviewed.is_admin(db,actor):raise ValueError('Administrator access changed.')
                review=data.get('review')
                if 'suggestions' in data and not review:raise ValueError('Review this migration before applying it.')
                by_id={u['id']:u for u in data['users']}
                def owner_for(source_id):
                    identity=by_id.get(source_id)
                    if not identity:return None
                    if review is None:return match_account(db,identity['identities'])
                    return reviewed.eligible_owner(db,identity,review['owners'].get(str(source_id)))
                owners={source_id:owner_for(source_id) for source_id in by_id}
                lists=[]
                if review:
                    if review['blocklist']:lists.extend(('blocklist',r) for r in data.get('blocklist',[]))
                    if review['watchlist']:
                        chosen=[r for r in data.get('watchlist',[]) if owners.get(r['userId'])]
                        lists.extend(('watchlist',r) for r in chosen)
                        result['listSkipped']=len(data.get('watchlist',[]))-len(chosen)
                rows=[r for r in data['rows'] if owners.get(r['userId'])];result['unmatchedRecords']=len(data['rows'])-len(rows)
                valid=[r for r in rows if reviewed.catalog_key(r) and r.get('status') in (1,2,3,4,5)]
                result['invalidRecords']=len(rows)-len(valid);rows=valid
                imported={row[0] for row in db.execute('SELECT source_request_id FROM history_import WHERE source=?',(data['source'],))}
                pending=[r for r in rows if str(r['id']) not in imported];result['alreadyImported']=len(rows)-len(pending)
                keys=list(dict.fromkeys(key for r in [*pending,*(r for _,r in lists)] if (key:=reviewed.catalog_key(r))));metadata={};done=0
                with ThreadPoolExecutor(max_workers=3) as pool:
                    futures={pool.submit(self.metadata,key):key for key in keys}
                    for future in as_completed(futures):
                        try:metadata[futures[future]]=future.result()
                        except Exception:pass
                        done+=1
                        with db:db.execute('UPDATE history_plan SET progress=? WHERE id=?',(int(done/max(1,len(keys))*70),plan))
                library=Library(db)
                for number,row in enumerate(pending):
                    item=metadata.get(reviewed.catalog_key(row))
                    if not item:result['metadataUnavailable']+=1;continue
                    try:
                        with db:
                            db.execute('BEGIN IMMEDIATE')
                            if not reviewed.is_admin(db,actor):raise PermissionError()
                            owner=owner_for(row['userId'])
                            if owner is None:result['unmatchedRecords']+=1;continue
                            imported_row=import_record(library,data['source'],row,item,owner)
                    except (ValueError,TypeError,KeyError):result['invalidRecords']+=1;continue
                    result['importedRecords']+=int(imported_row['imported']);result['newRequests']+=int(imported_row['newRequest'])
                    with db:db.execute('UPDATE history_plan SET progress=?,result=? WHERE id=?',(70+int((number+1)/max(1,len(pending))*30),json.dumps(result),plan))
                for list_kind,row in lists:
                    item=metadata.get(reviewed.catalog_key(row))
                    if not item:result['metadataUnavailable']+=1;continue
                    with db:
                        db.execute('BEGIN IMMEDIATE')
                        if not reviewed.is_admin(db,actor):raise PermissionError()
                        owner=owner_for(row['userId']) if list_kind=='watchlist' else None
                        if (list_kind=='blocklist' or owner) and reviewed.import_list(library,data['source'],list_kind,row,item,owner,actor):
                            result['watchlistAdded' if owner else 'blocksAdded']+=1
                        else:result['listSkipped']+=1
                with db:
                    db.execute('BEGIN IMMEDIATE')
                    if not reviewed.is_admin(db,actor):raise PermissionError()
                    if review and review.get('notifications'):
                        # Include unselected accounts and recheck links inside the transaction.
                        targets=Counter(match_account(db,u['identities']) for u in data['users'])
                        result['notificationDraftsAdded']=0
                        for src,target in review['owners'].items():
                            draft=by_id[int(src)].get('eventDrafts')
                            if not draft or targets[target]!=1 or owner_for(int(src))!=target:continue
                            row=db.execute('SELECT settings FROM user_preferences WHERE user_id=?',(target,)).fetchone()
                            prefs=json.loads(row[0]) if row else {}
                            if 'seerrEventDrafts' in prefs:continue
                            prefs['seerrEventDrafts']=draft
                            db.execute('INSERT OR REPLACE INTO user_preferences(user_id,settings) VALUES(?,?)',
                                       (target,json.dumps(prefs)))
                            result['notificationDraftsAdded']+=1
                    if review and review.get('permissions'):
                        # Multiple old accounts can map to the same local user.
                        # Skip ambiguity instead of choosing by iteration order.
                        targets=Counter(review['owners'].values())
                        eligible=set(data.get('eligiblePolicies',[]))
                        for source_id,target in review['owners'].items():
                            policy=by_id[int(source_id)].get('videoPolicy')
                            if (int(source_id) in eligible and policy and targets[target]==1
                                    and owner_for(int(source_id))==target and imported_video_policy.add(db,target,policy)):
                                result['policiesAdded']+=1
                            else:result['policiesSkipped']+=1
                    db.execute("UPDATE history_plan SET status='completed',progress=100,result=?,payload=? WHERE id=?",(json.dumps(result),self.cipher.encrypt(b'{}'),plan))
        except Exception:
            with closing(self.connect()) as db,db:db.execute("UPDATE history_plan SET status='interrupted',result=? WHERE id=?",(json.dumps(dict(result,message='Import stopped safely. Retry this preview; completed records will be skipped.')),plan))
