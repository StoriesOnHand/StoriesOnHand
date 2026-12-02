"""Append-only request provenance. Importing history never creates download jobs."""
from datetime import datetime, timezone
import json

SCHEMA='''CREATE TABLE IF NOT EXISTS history_import(
 source TEXT NOT NULL,source_request_id TEXT NOT NULL,request_id INTEGER REFERENCES request(id) ON DELETE SET NULL,
 source_status INTEGER NOT NULL,media_status INTEGER NOT NULL,created_at TEXT NOT NULL,updated_at TEXT NOT NULL,
 seasons TEXT NOT NULL,season_counts TEXT NOT NULL,is4k INTEGER NOT NULL,PRIMARY KEY(source,source_request_id));
 CREATE INDEX IF NOT EXISTS history_request ON history_import(request_id);'''


def timestamp(value):
    parsed=datetime.fromisoformat(str(value).replace('Z','+00:00'))
    return parsed.replace(tzinfo=timezone.utc).isoformat() if parsed.tzinfo is None else parsed.astimezone(timezone.utc).isoformat()


def match_account(db, identities):
    matches=set()
    for identity in identities:
        if identity.get('provider') not in ('plex','emby','jellyfin'):continue
        row=db.execute('SELECT user_id FROM media_identity WHERE provider=? AND server_id=? AND remote_id=?',
            (identity['provider'],str(identity.get('server_id','')),str(identity.get('remote_id','')))).fetchone()
        if not row:continue
        user=row[0];seen=set()
        while user not in seen:
            seen.add(user);target=db.execute('SELECT merged_into,disabled FROM gather_user WHERE id=?',(user,)).fetchone()
            if target is None:break
            if target[0] is None:
                if not target[1]:matches.add(user)
                break
            user=target[0]
    return next(iter(matches)) if len(matches)==1 else None


def import_record(library, source, row, item, owner):
    """Caller owns one transaction. Re-runs preserve existing requests and deletions."""
    db=library.db
    if not source or not isinstance(source,str) or len(source)>200:raise ValueError('Invalid history source')
    if row.get('type') not in ('movie','tv') or row.get('status') not in (1,2,3,4,5):raise ValueError('Invalid source request')
    if item.get('provider')!='tmdb' or str(item.get('providerId'))!=str(row['tmdbId']):raise ValueError('Metadata identity mismatch')
    if item.get('kind') not in (('movie',) if row['type']=='movie' else ('tv','anime')):raise ValueError('Metadata media type mismatch')
    if not db.execute('SELECT 1 FROM gather_user WHERE id=? AND merged_into IS NULL AND disabled=0',(owner,)).fetchone():raise ValueError('Account match is no longer valid')
    previous=db.execute('SELECT request_id FROM history_import WHERE source=? AND source_request_id=?',(source,str(row['id']))).fetchone()
    if previous is not None:return {'newRequest':False,'imported':False,'deletedPreviously':previous[0] is None}
    existing=db.execute('''SELECT r.id,r.catalog_id FROM request r JOIN catalog c ON c.id=r.catalog_id
        WHERE r.owner_id=? AND c.provider='tmdb' AND c.provider_id=? AND
        (c.kind=? OR (?='tv' AND c.kind IN ('tv','anime'))) ORDER BY (c.kind=?) DESC,r.id LIMIT 1''',
        (owner,str(item['providerId']),item['kind'],row['type'],item['kind'])).fetchone()
    identity=existing[1] if existing else library.catalog(kind=item['kind'],provider='tmdb',provider_id=str(item['providerId']),title=item['title'],metadata=item,commit=False)
    created=timestamp(row['createdAt']);updated=timestamp(row.get('updatedAt') or row['createdAt'])
    if existing:request_id=existing[0]
    else:
        request_id=db.execute('INSERT INTO request(owner_id,catalog_id,created_at) VALUES(?,?,?)',(owner,identity,created)).lastrowid
        db.execute("INSERT INTO request_state VALUES(?,'imported','seerr-history')",(request_id,))
    if existing and db.execute("SELECT 1 FROM request_state WHERE request_id=? AND origin='seerr-history'",(request_id,)).fetchone() and not db.execute('SELECT 1 FROM job_subscription WHERE request_id=?',(request_id,)).fetchone():
        db.execute('UPDATE request SET created_at=min(created_at,?) WHERE id=?',(created,request_id))
    seasons=sorted({int(s['seasonNumber']) for s in row.get('seasons',[]) if type(s.get('seasonNumber')) is int and 0<=s['seasonNumber']<=1000})
    counts={str(s):int(item.get('seasonCounts',{}).get(str(s),0)) for s in seasons}
    db.execute('INSERT INTO history_import VALUES(?,?,?,?,?,?,?,?,?,?)',
        (source,str(row['id']),request_id,int(row['status']),int(row.get('mediaStatus',1)),created,updated,json.dumps(row.get('seasons',[])),json.dumps(counts),int(bool(row.get('is4k')))))
    return {'newRequest':existing is None,'imported':True,'deletedPreviously':False}


def imported_summary(db, request_id, item, inventory):
    if not db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='history_import'").fetchone():return None
    rows=db.execute('SELECT source_status,seasons,season_counts FROM history_import WHERE request_id=?',(request_id,)).fetchall()
    if not rows:return None
    message='Imported from Seerr. No new download started.'
    if inventory is None:return {'state':'imported','progress':0,'message':message,'total':0,'ready':0,'importedHistory':True}
    if item['kind']=='movie':total=1;ready=int(bool(inventory.matches(item)))
    else:
        counts={}
        for row in rows:
            for season,count in json.loads(row[2]).items():counts[season]=max(counts.get(season,0),min(int(count),5000))
        total=sum(counts.values());ready=0
        for season,count in counts.items():
            for episode in range(1,count+1):ready+=bool(inventory.matches(item,{'season':int(season),'episode':episode}))
    found=bool(ready) or bool(inventory.matches(item))
    state='available' if total and ready==total else 'partial' if found else 'imported'
    if state=='available':message='In your library · imported from Seerr'
    elif found:message=(f'{ready} of {total} requested episodes in your library' if total else 'Partly in your library')+' · imported from Seerr'
    elif all(row[0]==3 for row in rows):message='Declined in Seerr · imported history only'
    elif any(row[0]==4 for row in rows):message='Seerr reported a failed request · imported history only'
    return {'state':state,'progress':round(100*ready/total,1) if total else 0,'message':message,'total':total,'ready':ready,'importedHistory':True}
