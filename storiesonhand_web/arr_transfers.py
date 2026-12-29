"""Import existing client receipts without acquiring or deleting media."""
from collections import defaultdict
from contextlib import closing
import re
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import time

from .services import ServiceError

PREFIX = 'arr-transfer:'


def history(root):
    matches = defaultdict(dict)
    missing = []
    for source, table, column in [('sonarr','Series','SeriesId'),('radarr','Movies','MovieId')]:
        path = root / source / (source+'.db')
        if not path.is_file() or path.resolve()!=path:
            missing.append(source)
            continue
        try:
            with closing(sqlite3.connect(path.as_uri()+'?mode=ro',uri=True,timeout=2)) as con:
                con.execute('PRAGMA query_only=ON')
                con.execute('PRAGMA trusted_schema=OFF')
                join = 'JOIN '+table+' t ON t.Id=h.'+column
                if source=='radarr' and 'MovieMetadataId' in {r[1] for r in con.execute('PRAGMA table_info(Movies)')}:
                    join='JOIN Movies m ON m.Id=h.MovieId JOIN MovieMetadata t ON t.Id=m.MovieMetadataId'
                rows = con.execute("""SELECT h.DownloadId,t.Title,min(CASE WHEN h.EventType=1 THEN h.Date END),
                    max(CASE WHEN h.EventType=3 THEN h.Date END),t.Id
                    FROM History h """+join+""" WHERE h.DownloadId IS NOT NULL AND h.EventType IN (1,3)
                    GROUP BY h.DownloadId,t.Id,t.Title""")
                for receipt,title,started,imported,identity in rows:
                    if receipt and started:
                        matches[str(receipt).lower()][(source,identity)]=dict(source=source,title=title,
                            started=started,imported=imported)
        except sqlite3.Error:
            missing.append(source)
    return matches,missing


def review(root, services, clients, minutes, *, set_limits=False):
    matches,missing=history(root)
    result=[]
    unknown=0
    def add(client, identifier, progress, seeded=0, completed=0):
        nonlocal unknown
        receipt=str(identifier or '').lower()
        entries=matches.get(receipt,{})
        if not receipt or len(entries)!=1:
            unknown+=1
            return
        evidence=next(iter(entries.values()))
        key=hashlib.sha256((client+':'+receipt).encode()).hexdigest()
        remaining=max(0,minutes*60-int(seeded or 0)) if client=='qbittorrent' else None
        result.append(dict(evidence,key=key,client=client,progress=round(float(progress),1),
                           completed=completed or None,seedSeconds=seeded,remainingSeconds=remaining))
    if 'qbittorrent' in clients:
        session,base=services.qb()
        with session:
            for row in services.qb_submission_lookup(session,base,{}):
                if row.get('category')!='gather':
                    digest=str(row.get('hash') or '').lower()
                    if (set_limits and len(matches.get(digest,{}))==1 and re.fullmatch('[0-9a-f]{40}|[0-9a-f]{64}',digest)
                            and row.get('state') in ('uploading','stalledUP','downloading','stalledDL','queuedDL','queuedUP')
                            and 0<=row.get('seeding_time',-1)<minutes*60
                            and 0<row.get('ratio_limit',-1) and row.get('seeding_time_limit')==-2
                            and row.get('inactive_seeding_time_limit')==-2):
                        # Preserve the original ratio and require both limits. Never resume, remove or retag.
                        response=session.post(base+'/api/v2/torrents/setShareLimits',data={
                            'hashes':digest,'ratioLimit':row['ratio_limit'],'seedingTimeLimit':minutes,
                            'inactiveSeedingTimeLimit':-1,'shareLimitsMode':'MatchAll','shareLimitAction':'Stop'
                        },timeout=10,allow_redirects=False)
                        if response.status_code!=200:
                            raise ServiceError('The client could not apply the seeding goal. Refresh before continuing.')
                    add('qbittorrent',row.get('hash'),100*row.get('progress',0),
                        row.get('seeding_time',0),row.get('completion_on',0))
    if 'sabnzbd' in clients:
        for row in services.sab('queue',limit=1000)['queue']['slots']:
            if row.get('cat')!='gather':
                add('sabnzbd',row.get('nzo_id'),str(row.get('percentage',0)).strip('%'))
    return result,missing,unknown


def transfer(db,config,services,body):
    source=os.environ.get('SOH_LEGACY_CONFIG_ROOT')
    if not source or not Path(source).is_absolute():
        raise ValueError('Mount the old app configuration folders read-only first.')
    if (not isinstance(body,dict) or 'apply' not in body or set(body)-{'apply','seedGoals'}
            or any(type(v) is not bool for v in body.values())):
        raise ValueError('Choose preview or import.')
    if body.get('seedGoals') and not (body['apply'] and config.get('_managed_seeds')):
        raise ValueError('Enable managed seeding before applying goals.')
    items,missing,unknown=review(Path(source),services,config.get('download_clients',{}),
                                 config.get('_seed_minutes') or 43200,set_limits=body.get('seedGoals',False))
    if len(missing)==2:
        raise ServiceError('No readable Sonarr or Radarr history. Check the read-only mounts.')
    previous={key[len(PREFIX):]:json.loads(value) for key,value in db.execute(
        "SELECT key,value FROM engine_setting WHERE key LIKE 'arr-transfer:%'")}
    if body['apply']:
        with db:
            for item in items:
                key=item['key']
                item['savedAt']=previous.get(key,{}).get('savedAt',int(time.time()))
                db.execute('INSERT OR REPLACE INTO engine_setting(key,value) VALUES(?,?)',
                           (PREFIX+key,json.dumps(item)))
    for item in items:
        item['tracked']=body['apply'] or item['key'] in previous
    return dict(items=items,missing=missing,unmatched=unknown,
                message=f"{len(items)} matched transfers "+('saved.' if body['apply'] else 'found.'))
