"""Transactional request budgets and approval decisions, independent of downloads."""
import json
import time
from . import imported_video_policy

KINDS=('movie','tv','anime','book','audiobook','manga','manhwa','comic','webtoon')
DEFAULT={'approvalRequired':False,'approve4k':False,'pendingLimit':0,'weeklyLimits':{kind:0 for kind in KINDS},'periodDays':{kind:7 for kind in KINDS}}
SCHEMA='''
CREATE TABLE IF NOT EXISTS request_policy(scope INTEGER PRIMARY KEY,settings TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS request_budget(id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,
 kind TEXT NOT NULL,catalog_id INTEGER NOT NULL,created REAL NOT NULL);
CREATE INDEX IF NOT EXISTS request_budget_owner_date ON request_budget(owner_id,created);
CREATE INDEX IF NOT EXISTS request_budget_owner_kind_date ON request_budget(owner_id,kind,created);
CREATE TABLE IF NOT EXISTS request_approval(request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,
 state TEXT NOT NULL CHECK(state IN ('pending','approved','declined')),decided_by INTEGER,decided_at REAL);
CREATE TABLE IF NOT EXISTS free_request_rights(request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,
 source_id TEXT NOT NULL,rights_url TEXT NOT NULL,confirmed_at REAL NOT NULL);
'''


def settings(db,owner_id=0):
    row=db.execute('SELECT settings FROM request_policy WHERE scope=?',(owner_id,)).fetchone()
    if not row and owner_id:row=db.execute('SELECT settings FROM request_policy WHERE scope=0').fetchone()
    value=json.loads(json.dumps(DEFAULT))
    if row:
        value.update(json.loads(row[0]))
    return value


def check_scope(db, owner_id):
    if type(owner_id) is not int or not 0 <= owner_id < 2**63:
        raise ValueError('Choose a request policy scope.')
    if owner_id and not db.execute('SELECT 1 FROM gather_user WHERE id=?', (owner_id,)).fetchone():
        raise ValueError('Choose an existing account.')


def save(db,principal,owner_id,value):
    if not principal.is_admin:raise PermissionError('Only administrators can change request policies.')
    check_scope(db,owner_id)
    if not isinstance(value,dict) or not {'approvalRequired','weeklyLimits'} <= set(value) <= set(DEFAULT) or type(value['approvalRequired']) is not bool:
        raise ValueError('Choose approval requirements and request limits.')
    # Older clients post only the original fields. Preserve newer controls.
    value=dict(settings(db,owner_id), **value)
    if type(value['approve4k']) is not bool or type(value['pendingLimit']) is not int or not 0<=value['pendingLimit']<=10000:
        raise ValueError('Choose a pending limit from 0 to 10,000 and a 4K approval setting.')
    periods=value['periodDays']
    if (not isinstance(periods,dict) or set(periods)!=set(KINDS)
            or any(type(days) is not int or not 1<=days<=365 for days in periods.values())):
        raise ValueError('Choose a period of 1 to 365 whole days for every category.')
    limits=value['weeklyLimits']
    if not isinstance(limits,dict) or set(limits)!=set(KINDS) or any(type(v) is not int or not 0<=v<=10000 for v in limits.values()):
        raise ValueError('Request limits must be whole numbers from 0 to 10,000; 0 means unlimited.')
    with db:db.execute('INSERT INTO request_policy VALUES(?,?) ON CONFLICT(scope) DO UPDATE SET settings=excluded.settings',(owner_id,json.dumps(value)))
    return settings(db,owner_id)


def reserve(db,principal,catalog_ids,*,variant='standard',edition='any',scoped_series=False):
    """Caller holds BEGIN IMMEDIATE. Count every new collection member once.

    The rolling ledger survives deletion; imported old history is not charged.
    An administrator requesting for themselves is exempt, not a member bypass.
    """
    identities=list(dict.fromkeys(catalog_ids));pending=[];counts={};stamp=time.time()
    overlay=imported_video_policy.read(db,principal.id) if not principal.is_admin else None
    kinds=set()
    for identity in identities:
        existing=db.execute('SELECT 1 FROM request WHERE owner_id=? AND catalog_id=? AND variant=? AND edition=?',(principal.id,identity,variant,edition)).fetchone()
        if existing and not overlay:continue
        row=db.execute('SELECT kind FROM catalog WHERE id=?',(identity,)).fetchone()
        if not row:raise ValueError('Choose cataloged titles before requesting.')
        kinds.add(row[0])
        if existing:continue
        pending.append((identity,row[0]));counts[row[0]]=counts.get(row[0],0)+1
    policy=settings(db,principal.id)
    approval = not principal.is_admin and (policy['approvalRequired'] or (variant=='4k' and policy['approve4k']))
    if overlay:
        approval=imported_video_policy.check(db,principal.id,overlay,kinds,counts,variant,stamp,scoped_series) or approval
    if approval and pending and policy['pendingLimit']:
        outstanding=db.execute("""SELECT count(*) FROM request_approval a JOIN request r ON r.id=a.request_id
            WHERE r.owner_id=? AND a.state='pending'""",(principal.id,)).fetchone()[0]
        if outstanding+len(pending)>policy['pendingLimit']:
            raise ValueError('This would exceed your limit for requests awaiting approval.')
    if not principal.is_admin:
        for kind,count in counts.items():
            maximum=policy['weeklyLimits'][kind]
            if not maximum:continue
            days=policy['periodDays'][kind]
            used=db.execute('SELECT count(*) FROM request_budget WHERE owner_id=? AND kind=? AND created>?',(principal.id,kind,stamp-days*86400)).fetchone()[0]
            if used+count>maximum:raise ValueError(f'This request exceeds your {days}-day {kind} limit. A collection counts each title separately.')
    db.executemany('INSERT INTO request_budget(owner_id,kind,catalog_id,created) VALUES(?,?,?,?)',[(principal.id,kind,identity,stamp) for identity,kind in pending])
    return approval


def register(db,request_id,pending):
    inserted=db.execute('INSERT OR IGNORE INTO request_approval(request_id,state) VALUES(?,?)',(request_id,'pending' if pending else 'approved')).rowcount
    if inserted:
        from .notifications import request_event
        request_event(db,request_id,'approval' if pending else 'request','Waiting for administrator approval.' if pending else 'Your request was saved.',key='request:'+str(request_id),administrators=pending)


def state(db,request_id):
    row=db.execute('SELECT state FROM request_approval WHERE request_id=?',(request_id,)).fetchone()
    return row[0] if row else 'approved'


def allowed(db,request_id):return state(db,request_id)=='approved'


def fresh_rating(item):
    checked=item.get('usRatingCheckedAt')
    return item.get('usRatingChecked') is True and type(checked) in (int,float) and time.time()-3600 <= checked <= time.time()+60


def check_delegated_title(db,catalog_id,actor,recipient,checked):
    """Commit only an eligible, freshly reviewed title for both actors."""
    from .content_policy import ContentPolicies
    row=db.execute('SELECT kind,provider,provider_id,metadata FROM catalog WHERE id=?',(catalog_id,)).fetchone()
    if not row:raise ValueError('This catalog title no longer exists.')
    item=json.loads(row[3])
    reference=f'{row[1]}:{row[0]}:{row[2]}'
    if row[1]=='free-source':raise ValueError('The member must confirm the publisher terms for this edition.')
    if db.execute('SELECT 1 FROM blocked_title WHERE ref=? OR catalog_id=?',(reference,catalog_id)).fetchone():
        raise PermissionError('This title has been blocked.')
    alternate=f"{row[1]}:{'tv' if row[0]=='anime' else 'anime'}:{row[2]}" if row[0] in ('tv','anime') else reference
    if db.execute('SELECT 1 FROM media_retirement WHERE ref IN (?,?)',(reference,alternate)).fetchone():
        raise ValueError('Resume this title before creating a request for a member.')
    policies=ContentPolicies(db)
    if not any(policies.needs_rating(policies.get(person.id),item) for person in (actor,recipient)):return
    if fresh_rating(item):return
    if not checked or checked.get('ref')!=reference or not fresh_rating(checked):
        raise ValueError('A current US rating is required for this request. Try again after the catalog is available.')
    item['usRatings']=checked.get('usRatings',[])
    item['certification']=checked.get('certification','')
    item['usRatingChecked']=True
    item['usRatingCheckedAt']=checked['usRatingCheckedAt']
    db.execute('UPDATE catalog SET metadata=? WHERE id=?',(json.dumps(item),catalog_id))


def check_actor_content(db,principal,catalog_ids):
    """Recheck the existing content grant inside a management transaction."""
    from .content_policy import ContentPolicies
    policies=ContentPolicies(db);policy=policies.get(principal.id)
    for identity in catalog_ids:
        row=db.execute('SELECT kind,provider,provider_id,metadata FROM catalog WHERE id=?',(identity,)).fetchone()
        if not row:raise ValueError('This catalog title no longer exists.')
        item=dict(json.loads(row[3]),kind=row[0]);item.setdefault('ref',f'{row[1]}:{row[0]}:{row[2]}')
        if not policies.permits(policy,item):raise PermissionError('Current content settings prevent managing this request.')


def decide(db,principal,request_id,decision):
    from .privileges import allows
    if not allows(db,principal,'requests.approve'):raise PermissionError('Request approval permission is required.')
    if decision not in ('approved','declined'):raise ValueError('Choose approve or decline.')
    if not db.execute('SELECT 1 FROM request WHERE id=?',(request_id,)).fetchone():raise ValueError('This request no longer exists.')
    with db:
        db.execute('BEGIN IMMEDIATE')
        if not allows(db,principal,'requests.approve'):raise PermissionError('Request approval permission is required.')
        current=db.execute('SELECT catalog_id FROM request WHERE id=?',(request_id,)).fetchone()
        if not current:raise ValueError('This request no longer exists.')
        check_actor_content(db,principal,[current[0]])
        if state(db,request_id)!='pending':raise ValueError('This request has already been reviewed.')
        db.execute('UPDATE request_approval SET state=?,decided_by=?,decided_at=? WHERE request_id=? AND state=\'pending\'',(decision,principal.id,time.time(),request_id))
        from .notifications import request_event
        request_event(db,request_id,'approval','Your request was '+decision+'.',key='decision:'+str(request_id)+':'+decision)


def usage(db,owner_id):
    policy=settings(db,owner_id)
    stamp=time.time()
    periods=policy['periodDays']
    # Each lookup uses the covering owner/category/date index.
    used={kind:db.execute('SELECT count(*) FROM request_budget WHERE owner_id=? AND kind=? AND created>?',
                          (owner_id,kind,stamp-periods[kind]*86400)).fetchone()[0] for kind in KINDS}
    windows=set(periods.values())
    return {'settings':policy,'used':used,'windowDays':next(iter(windows)) if len(windows)==1 else None,
            'windowDaysByKind':periods}
