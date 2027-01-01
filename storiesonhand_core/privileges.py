"""Explicit delegated privileges. Administrators alone grant access and see owners."""
import json
from datetime import datetime, timezone

CAPABILITIES = {
    'requests.view': 'View the request queue',
    'requests.approve': 'Approve or decline requests',
    'requests.manage': 'Retry requests and choose versions',
    'issues.view': 'View reported issues',
    'issues.reply': 'Reply to reported issues',
    'issues.resolve': 'Resolve or reopen issues',
}
SCHEMA = '''CREATE TABLE IF NOT EXISTS user_privilege(
 user_id INTEGER NOT NULL REFERENCES gather_user(id),capability TEXT NOT NULL,
 PRIMARY KEY(user_id,capability));'''


def initialize(db):
    db.executescript(SCHEMA)


def active(db,principal):
    if not db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone():return True
    user=db.execute('SELECT disabled,merged_into FROM gather_user WHERE id=?',(principal.id,)).fetchone()
    return bool(user and not user[0] and user[1] is None)


def allows(db, principal, capability):
    if capability not in CAPABILITIES:
        return False
    # Principals are request snapshots. Role revocation while waiting for a
    # worker/file lock must win over an earlier administrator flag.
    if not db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone():
        return bool(principal.is_admin)  # Pure domain callers supply a trusted principal.
    user=db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(principal.id,)).fetchone()
    if not user or user[1] or user[2] is not None:return False
    if user[0]:return True
    if not db.execute("SELECT 1 FROM sqlite_master WHERE name='user_privilege'").fetchone():
        return False
    return bool(db.execute('''SELECT 1 FROM user_privilege p JOIN gather_user u ON u.id=p.user_id
        WHERE p.user_id=? AND p.capability=? AND u.disabled=0 AND u.merged_into IS NULL''',
        (principal.id, capability)).fetchone())


def capabilities(db, principal):
    return {key: allows(db, principal, key) for key in CAPABILITIES}


allowed = allows


def save(db, actor, user_id, body):
    if not isinstance(body,dict) or set(body)!=set(CAPABILITIES):
        raise ValueError('Choose on or off for each delegated permission.')
    return save_many(db,actor,[user_id],body)[user_id]


def save_many(db,actor,users,changes,*,before_save=None):
    if (not isinstance(users,list) or not 1<=len(users)<=50 or
            any(type(identity) is not int or not 0<identity<2**63 for identity in users) or
            len(set(users))!=len(users)):
        raise ValueError('Choose up to 50 distinct members.')
    if (not isinstance(changes,dict) or not changes or set(changes)-CAPABILITIES.keys() or
            any(type(value) is not bool for value in changes.values())):
        raise ValueError('Choose a valid change for at least one permission.')
    results={}
    with db:
        db.execute('BEGIN IMMEDIATE')
        live=db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(actor.id,)).fetchone()
        if not live or not live[0] or live[1] or live[2] is not None:
            raise PermissionError('Only active administrators can delegate access.')
        if before_save is not None:before_save()
        for identity in users:
            user=db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(identity,)).fetchone()
            if not user or user[0] or user[1] or user[2] is not None:
                raise ValueError('Choose active members. Administrators retain their own access.')
            chosen={row[0] for row in db.execute('SELECT capability FROM user_privilege WHERE user_id=?',(identity,))}
            for key,value in changes.items():
                if value:chosen.add(key)
                else:chosen.discard(key)
            for view,dependent in (
                ('requests.view',{'requests.approve','requests.manage'}),
                ('issues.view',{'issues.reply','issues.resolve'}),
            ):
                if changes.get(view) is False and not any(changes.get(key) is True for key in dependent):
                    chosen.difference_update(dependent)
                if chosen & dependent:chosen.add(view)
            db.execute('DELETE FROM user_privilege WHERE user_id=?',(identity,))
            db.executemany('INSERT INTO user_privilege VALUES(?,?)',[(identity,key) for key in sorted(chosen)])
            db.execute('INSERT INTO account_audit(actor_id,event,details,created_at) VALUES(?,?,?,?)',
                (actor.id,'delegated-access-updated',json.dumps({'userId':identity,'capabilities':sorted(chosen)}),
                 datetime.now(timezone.utc).isoformat()))
            results[identity]={key:key in chosen for key in CAPABILITIES}
    return results
