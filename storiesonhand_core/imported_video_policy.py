"""Conservative mapping from Seerr's public permission and quota contracts."""
import json


# Wire values, not roles in Stories on Hand. TV also includes anime here.
def source_policy(permissions, settings):
    if type(permissions) is not int or not 0 <= permissions < 2**31:
        return None
    if permissions & (2 | 8) or not isinstance(settings, dict):
        return None
    quotas = {}
    for kind, prefix in (('movie', 'Movie'), ('series', 'Tv')):
        names = (prefix.lower() + 'QuotaLimit', prefix.lower() + 'QuotaDays')
        limit, days = (settings.get(name) for name in names)
        if limit is None:
            if days is not None:
                return None
            limit, days = (settings.get('global' + prefix + 'Quota' + field) for field in ('Limit', 'Days'))
        if type(limit) is not int or not 0 <= limit <= 10000:
            return None
        if limit and (type(days) is not int or not 1 <= days <= 365):
            return None
        quotas[kind] = {'limit': limit, 'days': days if limit else 0}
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


def check(db, owner_id, policy, catalog_kinds, counts, variant, stamp):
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
        options = ','.join('?' for _ in kinds)
        used = db.execute(f'SELECT count(*) FROM request_budget WHERE owner_id=? AND kind IN ({options}) AND created>?',
                          (owner_id, *sorted(kinds), stamp-days*86400)).fetchone()[0]
        if used+count > limit:
            raise ValueError(f'This request exceeds your imported {days}-day {group} limit.')
    return requires_review
