"""Distinguish a lost tracker row from an outage or a brief queue transition."""
import time

from .acquisition import now

ABSENCE_WINDOW = 12
MAX_SAMPLE_GAP = 300
CHECKING = 'The client did not list this download. Checking again before changing its status.'
MISSING = 'The client still does not list this download. Check its queue and history. Nothing was submitted again.'
OUTAGE = 'Could not read the download client. Last known progress is kept. Stories on Hand will check again.'


def observe(db, job, kind, *, stamp=None):
    """Record the observation only if it belongs to the still-tracked submission."""
    if kind not in ('missing', 'unreachable') or not job['client_id']:
        return
    stamp = time.time() if stamp is None else stamp
    with db:
        db.execute('BEGIN IMMEDIATE')
        current = db.execute('SELECT * FROM acquisition_job WHERE id=?', (job['id'],)).fetchone()
        if (not current or current['detached'] or current['state'] not in ('downloading', 'importing')
                or any(current[k] != job[k] for k in ('client_id', 'selected_release', 'unit', 'scope_key', 'language_key'))):
            return
        previous = db.execute('SELECT * FROM acquisition_client_observation WHERE job_id=?',
                              (job['id'],)).fetchone()
        consecutive = (previous and previous['client_id'] == job['client_id']
                       and previous['kind'] == kind and 0 <= stamp - previous['first_seen']
                       and (kind != 'missing' or stamp - previous['first_seen'] <= MAX_SAMPLE_GAP))
        first = previous['first_seen'] if consecutive else stamp
        if not consecutive:
            db.execute('''INSERT INTO acquisition_client_observation VALUES(?,?,?,?)
                ON CONFLICT(job_id) DO UPDATE SET client_id=excluded.client_id,
                kind=excluded.kind,first_seen=excluded.first_seen''',
                (job['id'], job['client_id'], kind, first))
        confirmed = kind == 'missing' and stamp - first >= ABSENCE_WINDOW
        message = MISSING if confirmed else CHECKING if kind == 'missing' else OUTAGE
        if current['message'] != message or confirmed:
            db.execute('UPDATE acquisition_job SET state=?,message=?,updated=? WHERE id=?',
                       ('blocked' if confirmed else current['state'], message, now(), job['id']))
        db.execute('DELETE FROM acquisition_transfer_estimate WHERE job_id=? AND client_id=?',
                   (job['id'], job['client_id']))
        if confirmed:
            from .notifications import job_event
            job_event(db, job['id'], 'blocked')


def clear(db, job):
    keys = (job['id'], job['client_id'])
    if db.execute('SELECT 1 FROM acquisition_client_observation WHERE job_id=? AND client_id=?', keys).fetchone():
        with db:
            db.execute('DELETE FROM acquisition_client_observation WHERE job_id=? AND client_id=?', keys)
