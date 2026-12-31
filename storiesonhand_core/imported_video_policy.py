"""Conservative mapping from Seerr's public permission and quota contracts."""
from datetime import datetime
import json
import time


# Wire values, not roles in Stories on Hand. TV also includes anime here.
def source_policy(permissions, settings, *, effective=False):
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
        # Rolling windows require a separate, timestamped history reconciliation.
        if effective and limit and days==0 and group['used']:
            quotas[kind]['sourceUsed']=min(limit,group['used'])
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


def reconcile_usage(policy, effective, rows, now):
    """Carry only windows whose exact, dated request counts match the source."""
    for group, kind in (('movie','movie'), ('series','tv')):
        quota = policy['quotas'][group]
        if not quota['days'] or not quota['limit']:
            continue
        used = effective[kind]['used']
        if not used:
            continue
        window = quota['days'] * 86400
        entries = []
        seen = set()
        for row in rows:
            if row.get('type') != kind or row.get('status') == 3 or row.get('ignoreQuota') is True:
                continue
            try:
                date = datetime.fromisoformat(row['createdAt'].replace('Z','+00:00'))
                if date.tzinfo is None:
                    break
                stamp = date.timestamp()
            except (ValueError, OverflowError, AttributeError, KeyError, OSError):
                break
            if stamp <= now-window:
                continue
            identity = row.get('id')
            if (stamp > now or type(identity) is not int or identity <= 0 or identity in seen
                    or type(row.get('status')) is not int or row['status'] not in (1,2)
                    or row.get('ignoreQuota',False) is not False):
                break
            seen.add(identity)
            count = 1
            if kind == 'tv':
                numbers = [s.get('seasonNumber') for s in row.get('seasons',[])]
                if (not numbers or any(type(n) is not int or n<0 for n in numbers)
                        or len(set(numbers))!=len(numbers)):
                    break
                count = len(numbers)
            entries.append([stamp+window, count])
        else:
            if sum(n for _,n in entries)==used:
                quota['expirations']=sorted(entries)
                continue
        yield group


def source_usage(quota, now):
    if not quota['days']:
        return quota.get('sourceUsed',0)
    return sum(count for expiry,count in quota.get('expirations',[]) if expiry>now)


def preview(policy):
    if not policy:
        return None
    result = {}
    now = time.time()
    for group,quota in policy['quotas'].items():
        summary = {k:v for k,v in quota.items() if k!='expirations'}
        if quota.get('expirations'):
            active = [(expiry,count) for expiry,count in quota['expirations'] if expiry>now]
            summary['sourceUsed']=sum(count for _,count in active)
            if active:
                buckets = {}
                for expiry, count in active:
                    buckets[expiry] = buckets.get(expiry, 0) + count
                dates = sorted(buckets)
                summary['nextExpiry'] = dates[0]
                summary['expiringUnits'] = buckets[dates[0]]
                # Bound large household previews and omit request identities.
                summary['laterExpirations'] = [
                    {'at': expiry, 'units': buckets[expiry]} for expiry in dates[1:6]
                ]
                summary['moreExpirations'] = max(0, len(dates) - 6)
        result[group]=summary
    return dict(policy,quotas=result)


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
        used+=source_usage(policy['quotas'][group],stamp)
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
    used+=source_usage(quota,stamp)
    if used+count>limit:
        window=f'{days}-day' if days else 'lifetime'
        raise ValueError(f'This request exceeds your imported {window} series limit of {limit} seasons.')
    db.execute('INSERT INTO imported_series_budget VALUES(?,?,?)',(owner_id,stamp,count))
