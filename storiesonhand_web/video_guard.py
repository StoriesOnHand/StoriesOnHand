"""Persistent video release and retry limits, including manual actions."""
from datetime import date, datetime
import json
import os
import time
from zoneinfo import ZoneInfo
from storiesonhand_core import movie_availability
from .services import ServiceError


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


def reserve(db, job, item, action):
    """Caller holds an immediate transaction until the attempt is persisted."""
    reason = waiting(db, item, json.loads(job['unit']))
    if reason:
        raise ServiceError(reason)
    last = db.execute("SELECT max(cast(value as real)) FROM engine_setting WHERE key IN (?,?)",
                      (key(job, action), key(job, 'failure'))).fetchone()[0]
    delay = minutes(db)
    if last is not None and time.time() < last + delay * 60:
        raise ServiceError(f'This request is cooling down. Attempts are spaced at least {delay} minutes apart.')
    mark(db, job, action)


def search(engine, db, job, item):
    if engine.config.get('_video_only'):
        with db:
            db.execute('BEGIN IMMEDIATE')
            reserve(db, job, item, 'search')


def retry_details(db, request_id):
    # Return only failed copies for this request. Provider responses can include secrets.
    rows = db.execute('''SELECT DISTINCT j.unit_key, j.message, f.value
        FROM acquisition_job j JOIN job_subscription s ON j.id=s.job_id
        JOIN acquisition_release r ON r.id=j.selected_release AND r.job_id=j.id
        JOIN engine_setting f ON f.key='video-attempt:'||j.catalog_id||':'||j.unit_key||':failure'
        WHERE s.request_id=? AND j.detached=0 AND j.state='waiting' AND r.rejected=1
        ORDER BY j.unit_key''',(request_id,)).fetchall()
    delay=minutes(db)*60
    return [dict(unit=unit.upper(),reason='Incomplete Usenet copy' if message.startswith('SABnzbd could not complete') else 'Copy failed',
                 retryAt=int(float(value)+delay)) for unit,message,value in rows]
