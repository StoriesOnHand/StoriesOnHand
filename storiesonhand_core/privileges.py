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
    live=db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(actor.id,)).fetchone()
    if not live or not live[0] or live[1] or live[2] is not None:raise PermissionError('Only active administrators can delegate access.')
    if type(user_id) is not int or user_id < 1:
        raise ValueError('Choose an existing member.')
    if not isinstance(body, dict) or set(body) != set(CAPABILITIES) or any(type(v) is not bool for v in body.values()):
        raise ValueError('Choose on or off for each delegated permission.')
    user = db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?', (user_id,)).fetchone()
    if not user or user[0] or user[1] or user[2] is not None:
        raise ValueError('Choose an active member. Administrators retain their own access.')
    chosen = {key for key, value in body.items() if value}
    if chosen & {'requests.approve', 'requests.manage'}:
        chosen.add('requests.view')
    if chosen & {'issues.reply', 'issues.resolve'}:
        chosen.add('issues.view')
    with db:
        db.execute('BEGIN IMMEDIATE')
        live=db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(actor.id,)).fetchone()
        if not live or not live[0] or live[1] or live[2] is not None:raise PermissionError('Only active administrators can delegate access.')
        user=db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(user_id,)).fetchone()
        if not user or user[0] or user[1] or user[2] is not None:raise ValueError('Choose an active member.')
        db.execute('DELETE FROM user_privilege WHERE user_id=?', (user_id,))
        db.executemany('INSERT INTO user_privilege VALUES(?,?)', [(user_id, key) for key in sorted(chosen)])
        db.execute('INSERT INTO account_audit(actor_id,event,details,created_at) VALUES(?,?,?,?)',
            (actor.id, 'delegated-access-updated', json.dumps({'userId': user_id, 'capabilities': sorted(chosen)}),
             datetime.now(timezone.utc).isoformat()))
    return {key: key in chosen for key in CAPABILITIES}
