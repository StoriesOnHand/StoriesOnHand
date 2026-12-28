"""Per-protocol waiting periods for automatic indexer downloads."""
from datetime import datetime, timezone
import json
import math
import time


def validate(delays):
    if not isinstance(delays, dict) or set(delays) != {'usenet', 'torrent'}:
        raise ValueError('Choose a waiting period for both download routes.')
    if any(type(minutes) is not int or not 0 <= minutes <= 10080 for minutes in delays.values()):
        raise ValueError('Use whole minutes from 0 to 10080 (one week).')
    return delays


def read(db):
    row = db.execute("SELECT value FROM engine_setting WHERE key='release-delays'").fetchone()
    return validate(json.loads(row[0])) if row else {'usenet': 0, 'torrent': 0}


def save(db, delays):
    value = validate(delays)
    with db:
        db.execute('BEGIN IMMEDIATE')
        if value == read(db):
            return
        db.execute("INSERT INTO engine_setting VALUES('release-delays', ?) "
                   "ON CONFLICT(key) DO UPDATE SET value=excluded.value", (json.dumps(value),))
        wake_waiters(db,reason='age')


def hold(jobs, job_id, message, reason, due=None):
    """Call in the worker's transaction after verifying the policy is current."""
    jobs.update_in_transaction(job_id,state='waiting',message=message)
    jobs.db.execute(
        'INSERT OR REPLACE INTO acquisition_timing_wait(job_id,reason,due,job_updated) '
        'SELECT id,?,?,updated FROM acquisition_job WHERE id=?',(reason,due,job_id))


def wake_waiters(db, *, reason=None, now=None):
    clause, value = ('reason=?', reason) if reason is not None else ('due<=?', now)
    # The saved timestamp binds this timer to the original wait. An intervening
    # admin or worker action may have changed the reason this job is waiting.
    db.execute(f"""UPDATE acquisition_job SET state='retrying'
        WHERE state='waiting' AND detached=0 AND id IN
        (SELECT t.job_id FROM acquisition_timing_wait t JOIN acquisition_job j
         ON j.id=t.job_id AND j.updated=t.job_updated WHERE t.{clause})""",(value,))
    db.execute(f'DELETE FROM acquisition_timing_wait WHERE {clause}',(value,))


def published_at(value):
    if not isinstance(value, str) or len(value) > 64:
        return None
    try:
        date = datetime.fromisoformat(value)
        return date.timestamp() if date.tzinfo else None
    except (ValueError, OSError, OverflowError):
        return None


def evaluate(release, delays, now=None):
    minutes = delays.get(release.get('protocol'), 0)
    if not minutes:
        return None, None
    published = release.get('published')
    now = time.time() if now is None else now
    if type(published) not in (int, float) or not math.isfinite(published) or not 0 < published <= now + 86400:
        return 'Release age is unknown; automatic selection needs a publication date', None
    ready = published + minutes * 60
    if now < ready:
        return 'Waiting for release age until ' + datetime.fromtimestamp(ready, timezone.utc).strftime('%Y-%m-%d %H:%M UTC'), ready
    return None, None
