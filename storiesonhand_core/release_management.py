"""Exact release blocks and bounded acquisition history."""
import hashlib
import json
import time
import unicodedata

HISTORY_LIMIT = 5000
HISTORY_DAYS = 90
BLOCK_LIMIT = 2000
EVENTS = ('grabbed', 'imported', 'failed')


def fingerprint(release):
    return hashlib.sha256((release['provider']+'\0'+release['guid']).encode()).hexdigest()


def installed(db):
    return db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='release_block'").fetchone() is not None


def is_blocked(db, key):
    return installed(db) and db.execute('SELECT 1 FROM release_block WHERE fingerprint=?',(key,)).fetchone() is not None


def blocked_release(db, job_id, release_id):
    """For dispatch and manual replacement checks, not title-level blocking."""
    if not installed(db):
        return False
    return db.execute("""SELECT 1 FROM acquisition_release r JOIN release_block b USING(fingerprint)
                         WHERE r.job_id=? AND r.id=?""",(job_id,release_id)).fetchone() is not None


def blocked_fingerprints(db):
    return {r[0] for r in db.execute('SELECT fingerprint FROM release_block')} if installed(db) else set()


def _display(value, limit):
    if not isinstance(value,str) or '://' in value:
        return ''
    return ' '.join(''.join(c for c in value[:limit*2] if unicodedata.category(c) not in ('Cc','Cf')).split())[:limit]


def prune(db, stamp):
    if installed(db):
        db.execute('DELETE FROM release_history WHERE created_at<?',(int(stamp)-HISTORY_DAYS*86400,))


def record(db, job_id, release_id, event):
    if release_id is None or not installed(db):
        return
    row=db.execute("""SELECT j.catalog_id,r.fingerprint,r.payload FROM acquisition_release r
                     JOIN acquisition_job j ON j.id=r.job_id WHERE j.id=? AND r.id=?""",
                   (job_id,release_id)).fetchone()
    if not row:
        return
    release=json.loads(row[2])
    if release.get('baselineOnly'):
        return
    now=int(time.time())
    history_id=db.execute("""INSERT INTO release_history(catalog_id,job_id,fingerprint,title,provider,protocol,event,created_at)
                            VALUES(?,?,?,?,?,?,?,?) RETURNING id""",
                          (row[0],job_id,row[1],_display(release.get('title'),240) or 'Unnamed release',
                           _display(release.get('provider'),100),_display(release.get('protocol'),20),event,now)).fetchone()[0]
    db.execute('DELETE FROM release_history WHERE id<=?',(history_id-HISTORY_LIMIT,))
    prune(db,now)


def review_block(db, source, expected, actor_allowed):
    if source[0]=='history':
        row=db.execute("""SELECT fingerprint,catalog_id,title,provider,protocol FROM release_history
                          WHERE id=? AND created_at>=?""",(source[1],int(time.time())-HISTORY_DAYS*86400)).fetchone()
    else:
        candidate=db.execute("""SELECT r.fingerprint,j.catalog_id,r.payload FROM acquisition_release r
                                JOIN acquisition_job j ON j.id=r.job_id WHERE r.job_id=? AND r.id=? AND j.detached=0""",source[1:]).fetchone()
        row=None
        if candidate:
            release=json.loads(candidate[2]);fetched=release.get('fetched')
            if type(fetched) in (int,float) and fetched>=time.time()-3600 and not release.get('baselineOnly'):
                row=(candidate[0],candidate[1],_display(release.get('title'),240) or 'Unnamed release',
                     _display(release.get('provider'),100),_display(release.get('protocol'),20))
    if not row or not actor_allowed(row[1]):
        raise ValueError('Choose a recent visible release.')
    if expected is not None:
        if expected!=row[0]:
            raise ValueError('This release changed. Review it again.')
        if not is_blocked(db,row[0]) and db.execute('SELECT count(*) FROM release_block').fetchone()[0]>=BLOCK_LIMIT:
            raise ValueError('The release blocklist is full. Remove unused blocks first.')
        db.execute('INSERT OR IGNORE INTO release_block VALUES(?,?,?,?,?,?)',(*row,int(time.time())))
    return {'fingerprint':row[0],'title':row[2],'provider':row[3]}
