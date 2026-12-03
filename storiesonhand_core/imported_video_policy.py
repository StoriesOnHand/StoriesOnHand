"""Conservative mapping from Seerr's public permission and quota contracts."""
import json
import math
import time
from datetime import datetime


def rolling_events(rows, media_type, used, days, observed):
    """Reconcile dated request units with the authoritative source quota total."""
    if rows is None or type(observed) not in (int,float) or not math.isfinite(observed):
        return None
    cutoff=observed-days*86400
    totals={}
    for row in rows:
        if row.get('type')!=media_type:continue
        status=row.get('status')
        if (type(status) is int and status==3) or row.get('ignoreQuota') is True:continue
        try:
            if not isinstance(row.get('createdAt'),str) or len(row['createdAt'])>64:return None
            created=datetime.fromisoformat(row['createdAt'].replace('Z','+00:00'))
            if created.tzinfo is None:return None
            stamp=created.timestamp()
        except (ValueError,OSError,OverflowError):
            return None
        if stamp<=cutoff:continue
        if stamp>observed or type(status) is not int or status not in (1,2,4,5) or row.get('ignoreQuota') is not False:
            return None
        units=1
        if media_type=='tv':
            seasons=row.get('seasons')
            if (not isinstance(seasons,list) or len(seasons)>1000 or
                    any(type(n) is not int or not 0<=n<=10000 for n in seasons) or len(set(seasons))!=len(seasons)):
                return None
            units=len(seasons)
        if units:totals[stamp]=totals.get(stamp,0)+units
        if len(totals)>1000:return None
    return sorted(totals.items()) if sum(totals.values())==used else None


def carried_usage(quota,stamp):
    days=quota['days']
    if not days:return quota.get('sourceUsed',0)
    cutoff=stamp-days*86400
    return sum(units for created,units in quota.get('sourceEvents',()) if cutoff<created<=stamp)


def summary(policy,stamp=None):
    """Administrative preview shows counts, not private source timestamps."""
    stamp=time.time() if stamp is None else stamp
    if policy is None:return None
    quotas={}
    for kind,quota in policy['quotas'].items():
        value={k:v for k,v in quota.items() if k!='sourceEvents'}
        if 'sourceEvents' in quota:value['sourceRollingUsed']=carried_usage(quota,stamp)
        quotas[kind]=value
    return dict(policy,quotas=quotas)


# Wire values, not roles in Stories on Hand. TV also includes anime here.
def source_policy(permissions, settings, *, effective=False, history=None, observed=None):
    if type(permissions) is not int or not 0 <= permissions < 2**31:
        return None
    if permissions & (2 | 8) or not isinstance(settings, dict):
        return None
    quotas = {}
    for kind, prefix in (('movie', 'Movie'), ('series', 'Tv')):
        if effective:
            group=settings.get(prefix.lower())
            if (not isinstance(group,dict) or type(group.get('used')) is not int
                    or group['used']<0 or type(group.get('restricted')) is not bool):
                return None
            # A real Seerr unlimited quota omits both limit and period.
            limit,days=group.get('limit',0),group.get('days',0)
        else:
            names = (prefix.lower() + 'QuotaLimit', prefix.lower() + 'QuotaDays')
            limit, days = (settings.get(name) for name in names)
            if limit is None:
                if days is not None:
                    return None
                limit, days = (settings.get('global' + prefix + 'Quota' + field) for field in ('Limit', 'Days'))
        if type(limit) is not int or not 0 <= limit <= 10000:
            return None
        if limit and (type(days) is not int or not 0 <= days <= 365):
            return None
        quotas[kind] = {'limit': limit, 'days': days if limit else 0}
        if effective and limit and group['used']:
            if days==0:
                quotas[kind]['sourceUsed']=min(limit,group['used'])
            elif history is not None:
                events=rolling_events(history,'movie' if kind=='movie' else 'tv',group['used'],days,observed)
                if events is None:quotas[kind]['sourceUnverified']=True
                else:quotas[kind]['sourceEvents']=events
    modes = {}
    for kind, request, approve, request4k, approve4k in (
            ('movie', 262144, 256, 2048, 65536), ('series', 524288, 512, 4096, 131072)):
        modes[kind] = {
            'standard': (('auto' if permissions & (128 | approve) else 'review')
                         if permissions & (32 | request) else 'blocked'),
            '4k': (('auto' if permissions & (32768 | approve4k) else 'review')
                   if permissions & (1024 | request4k) else 'blocked'),
        }
    return {'modes': modes, 'quotas': quotas}


def read(db, owner_id):
    if not owner_id or not db.execute("SELECT 1 FROM sqlite_master WHERE name='imported_video_policy'").fetchone():
        return None
    row = db.execute('SELECT settings FROM imported_video_policy WHERE owner_id=?', (owner_id,)).fetchone()
    return json.loads(row[0]) if row else None


def add(db, owner_id, policy):
    # Called inside the reviewed import transaction. Never overwrite an
    # administrator's existing overlay or impose constraints on local admins.
    if not db.execute('SELECT 1 FROM gather_user WHERE id=? AND is_admin=0 AND disabled=0 AND merged_into IS NULL',
                      (owner_id,)).fetchone():
        return False
    return bool(db.execute('INSERT OR IGNORE INTO imported_video_policy VALUES(?,?)',
                           (owner_id, json.dumps(policy, sort_keys=True))).rowcount)


def check(db, owner_id, policy, catalog_kinds, counts, variant, stamp, scoped_series):
    requires_review = False
    for group, kinds in (('movie', {'movie'}), ('series', {'tv', 'anime'})):
        if not kinds.intersection(catalog_kinds):
            continue
        mode = policy['modes'][group][variant]
        if mode == 'blocked':
            raise PermissionError('Your imported video policy does not allow this request type.')
        count = sum(counts.get(kind, 0) for kind in kinds)
        if not count:
            continue
        requires_review |= mode == 'review'
        limit, days = (policy['quotas'][group][key] for key in ('limit', 'days'))
        if not limit:
            continue
        if group == 'series':
            if not scoped_series:
                raise ValueError('Choose specific seasons or episodes for your imported series limit.')
            continue
        used = db.execute("SELECT count(*) FROM request_budget WHERE owner_id=? AND kind='movie' AND created>?",
                          (owner_id, stamp-days*86400 if days else 0)).fetchone()[0]
        used+=carried_usage(policy['quotas'][group],stamp)
        if used+count > limit:
            window=f'{days}-day' if days else 'lifetime'
            raise ValueError(f'This request exceeds your imported {window} {group} limit.')
    return requires_review


def reserve_seasons(db, owner_id, quota, previous, selection, *, existing_whole):
    """Count newly selected seasons, including a season with only one episode."""
    limit, days = quota['limit'], quota['days']
    if not limit:
        return
    if selection['mode'] != 'selected' or selection.get('futureSeasons'):
        raise ValueError('Choose specific seasons or episodes without future monitoring for your imported series limit.')
    from .seasons import includes
    selected = set(selection['seasons']) | {int(s) for s in selection.get('episodes', {})}
    if existing_whole:
        previous = {'mode': 'all', 'includeSpecials': False}
    count = sum(previous is None or not includes(previous, number) for number in selected)
    if not count:
        return
    stamp = time.time()
    used = db.execute('SELECT coalesce(sum(seasons),0) FROM imported_series_budget WHERE owner_id=? AND created>?',
                      (owner_id,stamp-days*86400 if days else 0)).fetchone()[0]
    used+=carried_usage(quota,stamp)
    if used+count>limit:
        window=f'{days}-day' if days else 'lifetime'
        raise ValueError(f'This request exceeds your imported {window} series limit of {limit} seasons.')
    db.execute('INSERT INTO imported_series_budget VALUES(?,?,?)',(owner_id,stamp,count))
