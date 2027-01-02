"""Persistent video release and retry limits, including manual actions."""
from datetime import date, datetime
import json
import math
import os
import time
from zoneinfo import ZoneInfo
from storiesonhand_core import movie_availability
from .services import ServiceError


def removed(db, job):
    # Both lists share a job. A library refresh may change its state while held.
    if db.execute("SELECT 1 FROM engine_setting WHERE key IN (?,?)",
                  tuple(f"wanted-removed:{tab}:{job['id']}" for tab in ('missing','cutoff'))).fetchone():
        return True
    if not str(dict(job).get('unit_key','')).startswith('season-pack:'):
        return False
    # Never acquire a held episode indirectly through a season pack.
    return bool(db.execute('''SELECT 1 FROM acquisition_job j, json_each(?, '$._pack') e
        WHERE j.catalog_id=? AND j.language_key=? AND j.scope_key=? AND j.detached=0
        AND json_extract(j.unit,'$.episode')=json_extract(e.value,'$.episode')
        AND json_extract(j.unit,'$.season')=json_extract(e.value,'$.season')
        AND EXISTS(SELECT 1 FROM engine_setting WHERE key IN
          ('wanted-removed:missing:'||j.id,'wanted-removed:cutoff:'||j.id)) LIMIT 1''',
        (job['unit'],job['catalog_id'],job['language_key'],job['scope_key'])).fetchone())


def minutes(db):
    row = db.execute("SELECT value FROM engine_setting WHERE key='video-retry-minutes'").fetchone()
    return int(row[0]) if row else 360


def today():
    return datetime.now(ZoneInfo(os.getenv('TZ') or 'UTC')).date()


def waiting(db, item, unit):
    day = today()
    if item['kind'] == 'movie':
        return movie_availability.waiting(item, dict(movie_availability.policy(db), window='home'), day)
    if item['kind'] in ('tv', 'anime'):
        episodes = unit.get('_pack', [unit])
        try:
            if episodes and all(date.fromisoformat(ep['airDate']) <= day for ep in episodes):
                return None
        except (ValueError, KeyError, TypeError):
            pass
        return 'Waiting for a confirmed air date for every requested episode.'


def key(job, action):
    return f"video-attempt:{job['catalog_id']}:{job['unit_key']}:{action}"


def mark(db, job, action):
    db.execute("INSERT OR REPLACE INTO engine_setting(key,value) VALUES(?,?)",
               (key(job, action), str(time.time())))


def manual_target(db, job, item, actor):
    admin = db.execute('SELECT 1 FROM gather_user WHERE id=? AND is_admin=1 AND disabled=0 AND merged_into IS NULL',
                       (actor,)).fetchone()
    if not admin or item['kind'] not in ('movie','tv','anime'):
        raise ServiceError('Only a video administrator can override the retry timer.')
    if job['state'] not in ('waiting','manual','queued','retrying','blocked','failed') or job['client_id']:
        raise ServiceError('Check the current transfer before choosing another copy.')
    unit = json.loads(job['unit'])
    if unit.get('_submissionReviewHold') or unit.get('_retryImport') or unit.get('_upgrade'):
        raise ServiceError('Review the previous submission or retry its import first.')
    if item['kind'] != 'movie' and job['unit_key'] == 'title':
        raise ServiceError('Choose a specific episode first.')
    # A season pack and its child episodes are distinct jobs but cover the same files.
    def keys(key, value):
        if '_pack' not in value:
            return {key}
        return {'s%02de%02d' % (ep.get('season',value.get('season')),ep['episode']) for ep in value['_pack']}
    wanted = keys(job['unit_key'], unit)
    for other_key, other_unit in db.execute('''SELECT unit_key,unit FROM acquisition_job j
            WHERE catalog_id=? AND id<>? AND detached=0 AND language_key=? AND scope_key=?
              AND (state IN ('submitting','uncertain','downloading','importing','available') OR
                   EXISTS(SELECT 1 FROM release_selection s WHERE s.job_id=j.id))''',
            (job['catalog_id'],job['id'],job['language_key'],job['scope_key'])):
        if wanted & keys(other_key, json.loads(other_unit)):
            raise ServiceError('Another copy is already selected, active or in the library.')
    reason = waiting(db, item, unit)
    if reason:
        raise ServiceError(reason)


def feed_waiting(db, job, item, unit, *, after_search=False):
    """A feed wakeup must not count as an attempt or reset any retry timer."""
    if removed(db,job) or waiting(db,item,unit):
        return True
    last=db.execute("SELECT max(CAST(value AS REAL)) FROM engine_setting WHERE key IN (?,?,?)",
                    (None if after_search else key(job,'search'),key(job,'submit'),key(job,'failure'))).fetchone()[0]
    return last is not None and time.time() < last + minutes(db)*60


def reserve(db, job, item, action, *, override=False):
    """Caller holds an immediate transaction until the attempt is persisted."""
    if removed(db, job):
        raise ServiceError('Removed from Wanted. Restore it before searching or submitting a release.')
    reason = waiting(db, item, json.loads(job['unit']))
    if reason:
        raise ServiceError(reason)
    last = db.execute("SELECT max(cast(value as real)) FROM engine_setting WHERE key IN (?,?)",
                      (key(job, action), key(job, 'failure'))).fetchone()[0]
    delay = minutes(db)
    if not override and last is not None and time.time() < last + delay * 60:
        raise ServiceError(f'This request is cooling down. Attempts are spaced at least {delay} minutes apart.')
    mark(db, job, action)


def search(engine, db, job, item, *, actor=None):
    if engine.config.get('_video_only'):
        with db:
            db.execute('BEGIN IMMEDIATE')
            if actor is not None:
                manual_target(db, job, item, actor)
                if not engine.current_job(db, job, states=(job['state'],)):
                    raise ValueError('Refresh the request before searching.')
            reserve(db, job, item, 'search', override=actor is not None and job['state']!='blocked')


def retry_details(db, request_id):
    delay = minutes(db) * 60
    details = []
    for _, unit, message, last in retry_rows(db, request_id):
        if last is None:
            continue
        reason = next((label for prefix,label in (
            ('This request is cooling down.', 'Retry cooldown'),
            ('SABnzbd could not complete', 'Incomplete Usenet copy'),
            ('This copy does not provide the requested audio or subtitle language.', 'Audio or subtitle language mismatch'),
            ('Full subtitles in the requested language', 'Full subtitles missing or unverified'),
            ('The requested audio track was missing.', 'Requested audio track missing'),
            ('The audio language could not be verified.', 'Unverified audio language'),
            ('The downloaded file did not match or failed validation.', 'File validation failed'),
        ) if message.startswith(prefix)), 'Copy failed')
        details.append(dict(unit=unit.upper(), reason=reason, retryAt=math.ceil(last + delay)))
    return details


def retry_rows(db, request_id=None):
    # The guard persists per title and unit even if the subscription changes.
    scope = '' if request_id is None else '''
        AND EXISTS (SELECT 1 FROM job_subscription s WHERE s.job_id=j.id AND s.request_id=?)'''
    return db.execute('''SELECT j.id, j.unit_key, j.message,
        (SELECT max(CAST(value AS REAL)) FROM engine_setting WHERE key IN (
            'video-attempt:'||j.catalog_id||':'||j.unit_key||':failure',
            'video-attempt:'||j.catalog_id||':'||j.unit_key||':search',
            'video-attempt:'||j.catalog_id||':'||j.unit_key||':submit'))
        FROM acquisition_job j
        LEFT JOIN acquisition_release r ON r.id=j.selected_release AND r.job_id=j.id
        WHERE j.detached=0 AND j.state='waiting'
          AND (j.message LIKE 'This request is cooling down.%' OR r.rejected=1)
        ''' + scope + ' ORDER BY j.unit_key', () if request_id is None else (request_id,)).fetchall()


def wake_waiters(db, cutoff):
    # A blocked attempt is not a new attempt. Never restart the timer on it.
    threshold = time.time() - minutes(db) * 60
    db.execute('''UPDATE acquisition_job SET state='queued'
        WHERE state='waiting' AND updated<? AND detached=0
          AND coalesce(message,'') NOT LIKE 'This request is cooling down.%' ''', (cutoff,))
    for job_id, _, message, last in retry_rows(db):
        if message.startswith('This request is cooling down.') and (last is None or last <= threshold):
            db.execute("UPDATE acquisition_job SET state='queued' WHERE id=? AND state='waiting' AND detached=0",
                       (job_id,))
