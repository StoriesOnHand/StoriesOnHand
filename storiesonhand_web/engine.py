"""Bounded native worker with isolated or explicitly enabled shared-library delivery."""
from contextlib import closing,contextmanager,nullcontext
from datetime import datetime,timezone
from pathlib import Path,PurePosixPath
from zipfile import ZipFile,BadZipFile
import json
import hashlib
from storiesonhand_core import release_management
import errno
import logging
import traceback
import os
import re
import shutil
import sqlite3
import subprocess
import threading
import time
import uuid
import requests

from storiesonhand_core.acquisition import Jobs,now
from storiesonhand_core import client_observation
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.languages import policy_key,language,verify_streams
from storiesonhand_core import chapter_scope
from storiesonhand_core.seasons import SeasonRequests,includes,includes_unit,fingerprint
from . import video_guard
from .services import Services,ServiceError,SubmissionUncertain,InvalidDownload,DownloadLanguageMismatch,DownloadClientUnavailable,DownloadNotPresent
from .library_delivery import LibraryDelivery

class ProfileUnavailable(ServiceError):pass
class RequestsPaused(ServiceError):pass
class JobChanged(ServiceError):pass

DEFERRED_SCHEMA='''CREATE TABLE IF NOT EXISTS saved_request_start(
 request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,
 manual INTEGER NOT NULL CHECK(manual IN (0,1)),pending INTEGER NOT NULL DEFAULT 1 CHECK(pending IN (0,1)));'''

def deferred_schema(db):
    db.execute(DEFERRED_SCHEMA)
    if 'pending' not in {row[1] for row in db.execute('PRAGMA table_info(saved_request_start)')}:
        with db:
            db.execute('BEGIN IMMEDIATE')
            if 'pending' not in {row[1] for row in db.execute('PRAGMA table_info(saved_request_start)')}:db.execute('ALTER TABLE saved_request_start ADD COLUMN pending INTEGER NOT NULL DEFAULT 1 CHECK(pending IN (0,1))')

def copy_verified(source, temporary, expected, *, on_created=None):
    """Hash the source as it is read, then verify the bytes written to disk."""
    def identity(stat):
        return stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns, stat.st_ctime_ns

    digest = hashlib.sha256()
    with source.open('rb') as reader, temporary.open('xb') as writer:
        if on_created is not None:
            on_created(os.fstat(writer.fileno()))
        opened = identity(os.fstat(reader.fileno()))
        # Windows path and handle ctime can describe different timestamps.
        if opened[:4] != identity(expected)[:4] or (os.name != 'nt' and opened != identity(expected)):
            raise ServiceError('The download changed before it could be copied.')

        class HashingWriter:
            count = 0

            def write(self, chunk):
                self.count += len(chunk)
                if self.count > expected.st_size:
                    raise ServiceError('The download grew while it was being copied.')
                writer.write(chunk)
                digest.update(chunk)

        shutil.copyfileobj(reader, HashingWriter(), 1024 * 1024)
        writer.flush()
        os.fsync(writer.fileno())
        if identity(os.fstat(reader.fileno())) != opened:
            raise ServiceError('The download changed while it was being copied.')
    staged = temporary.lstat()
    if staged.st_size != expected.st_size:
        raise ServiceError('The verified copy has an unexpected size.')
    with temporary.open('rb') as written:
        if not os.path.samestat(os.fstat(written.fileno()), staged):
            raise ServiceError('The staged copy changed before verification.')
        if hashlib.file_digest(written, 'sha256').digest() != digest.digest():
            raise ServiceError('The verified copy did not match its source.')
    if identity(temporary.lstat()) != identity(staged):
        raise ServiceError('The staged copy changed during verification.')
    if identity(source.stat()) != identity(expected):
        raise ServiceError('The source changed during copy verification.')
    return staged


def movie_blockers(choices):
    from collections import Counter
    counts=Counter()
    for row in choices:
        assessment=row['assessment']
        reasons=assessment.get('reasons') or []
        if not assessment['identityMatches']:
            if reasons and reasons[0]=='Movie year is missing or different':
                counts['Year missing or different']+=1
            continue
        for reason in dict.fromkeys(reasons):
            counts[reason]+=1
    if not counts:return ''
    # Report nonexclusive checks, including year misses on otherwise matching titles.
    labels=sorted(counts,key=lambda r:(not r.startswith('Year missing'),-counts[r],r))
    return 'Checks failed · '+' · '.join(f'{label} ({counts[label]})' for label in labels[:4])[:230]+'. '


class Engine:
    def __init__(self,config,catalog,inventory=None):
        self.config=config;self.catalog=catalog;self.services=Services(config)
        self.inventory=inventory;self.saved_request_cursor=0
        self.database=Path(config.get('data_dir','/data'))/'gather.sqlite3'
        from .diagnostics import Diagnostics
        self.events=Diagnostics(self.database)
        self.lock=threading.RLock();self.worker_lock=threading.RLock();self.video_library_lock=threading.RLock();self.stop=threading.Event();self.wake=threading.Event()
        from .release_feed import ReleaseFeed
        self.release_feed=ReleaseFeed(self)
        from .public_imports import PublicImports
        self.public_imports=PublicImports(self)
        from .native_chapters import NativeChapters
        self.native_chapters=NativeChapters(self)

    def connection(self):
        db=sqlite3.connect(self.database,timeout=20);db.row_factory=sqlite3.Row;Jobs(db);deferred_schema(db);return db

    @staticmethod
    def video_operation_busy(db,catalog_id,*,include_plans=True):
        if db.execute("SELECT 1 FROM sqlite_master WHERE name='video_operation'").fetchone() and db.execute("SELECT 1 FROM video_operation WHERE catalog_id=? AND state IN ('queued','running')",(catalog_id,)).fetchone():return True
        return bool(include_plans and db.execute("SELECT 1 FROM sqlite_master WHERE name='video_file_plan'").fetchone() and db.execute("SELECT 1 FROM video_file_plan WHERE catalog_id=? AND state IN ('executing','complete')",(catalog_id,)).fetchone())

    @staticmethod
    def video_held_catalogs(db):
        held=set()
        for table,states in (('video_operation',"'queued','running'"),('video_file_plan',"'executing','complete'")):
            if db.execute('SELECT 1 FROM sqlite_master WHERE name=?',(table,)).fetchone():held.update(row[0] for row in db.execute('SELECT DISTINCT catalog_id FROM '+table+' WHERE state IN ('+states+')'))
        return held

    def start(self):
        if (self.config.get('disable_background') and not self.config.get('_video_worker')) or not self.config.get('engine',{}).get('configured'):return
        thread=threading.Thread(target=self.run,name='gather-acquisition',daemon=True);thread.start()

    def _wait_worker_lock(self,guard):
        import fcntl
        delay=.25
        while not self.stop.is_set():
            try:fcntl.flock(guard,fcntl.LOCK_EX|fcntl.LOCK_NB);return True
            except BlockingIOError:
                # A graceful restart briefly overlaps old/new processes. Keep
                # the replacement worker alive, with a bounded, interruptible
                # backoff rather than permanently losing its acquisition loop.
                self.stop.wait(delay);delay=min(2,delay*2)
        return False

    def run(self):
        with (self.database.parent/'native-worker.lock').open('a') as guard:
            if not self._wait_worker_lock(guard):return
            if self.stop.is_set():return
            self._run_locked()

    def _run_locked(self):
        self.events.prune();next_diagnostic_prune=time.monotonic()+3600
        try:self.native_chapters.recover_staging()
        except OSError:pass # An unreadable orphan must not disable the acquisition loop.
        with closing(self.connection()) as recovery:
            from .video_library_actions import VideoLibraryActions
            VideoLibraryActions(self,recovery).recover()
        # The process lock proves no previous worker is still dispatching.
        with closing(self.connection()) as db,db:
            db.execute("DELETE FROM engine_setting WHERE key='worker-lease'")
            db.execute("UPDATE acquisition_job SET state='queued' WHERE state IN ('searching','expanding') AND detached=0")
            db.execute("UPDATE acquisition_job SET state='uncertain',message='The server restarted during submission. Check the client before retrying.' WHERE state='submitting' AND detached=0")
            db.execute("UPDATE acquisition_job SET state='queued',client_id=NULL WHERE client_id LIKE 'public:%' AND state IN ('downloading','importing') AND detached=0")
            db.execute("UPDATE acquisition_job SET state='queued',client_id=NULL WHERE client_id LIKE 'native-chapter:%' AND state IN ('downloading','importing') AND detached=0")
        self.release_feed.start()
        next_seed_check=0
        next_recycle_cleanup=0
        while not self.stop.is_set():
            if time.monotonic()>=next_diagnostic_prune:
                self.events.prune();next_diagnostic_prune=time.monotonic()+3600
            if (not self.config.get('disable_background') or self.config.get('_video_worker')) and time.monotonic()>=next_recycle_cleanup:
                next_recycle_cleanup=time.monotonic()+60
                acquired=self.video_library_lock.acquire(blocking=False)
                try:
                    if acquired:
                        with closing(self.connection()) as cleanup:
                            from .video_library_actions import VideoLibraryActions
                            from .recycle_bin import RecycleBin
                            actions=VideoLibraryActions(self,cleanup)
                            with actions._exclusive():RecycleBin(actions.guard).cleanup_expired()
                except BlockingIOError:pass
                except Exception as error:self.events.record('recycle.failed',error,component='engine')
                finally:
                    if acquired:self.video_library_lock.release()
            if (self.config.get('_managed_seeds') and time.monotonic()>=next_seed_check
                    and (not self.config.get('disable_background') or self.config.get('_video_worker'))):
                next_seed_check=time.monotonic()+600
                try:
                    from .seeding import finish_seeds
                    with closing(self.connection()) as seeds:
                        finish_seeds(self,seeds)
                except Exception as error:
                    self.events.record('seeding.failed',error,component='engine')
            try:
                self.tick()
                self.wait_for_work()
            except Exception as error:
                self.events.record('engine.failed',error,component='engine')
                self.wake.wait(15)
            self.wake.clear()

    def wait_for_work(self):
        # Keep the normal maintenance cadence. Only poll existing transfers
        # between full passes. A new request may wake us at any time.
        if not self.config.get('_video_only'):
            self.wake.wait(15)
            return
        deadline = time.monotonic() + 15
        while not self.stop.is_set():
            with closing(self.connection()) as db:
                count = db.execute("SELECT count(*) FROM acquisition_job WHERE detached=0 AND state IN ('downloading','importing')").fetchone()[0]
                queued = db.execute("SELECT 1 FROM acquisition_job WHERE detached=0 AND state='queued' AND NOT EXISTS(SELECT 1 FROM engine_setting WHERE key IN ('wanted-removed:missing:'||acquisition_job.id,'wanted-removed:cutoff:'||acquisition_job.id)) LIMIT 1").fetchone()
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return
            hurry = queued and count < 2 and getattr(self, '_processed_queue', False)
            if not count and not hurry:
                self.wake.wait(remaining)
                return
            if self.wake.wait(min(remaining, 2)) or hurry or self.stop.is_set() or time.monotonic() >= deadline:
                return
            self.tick(transfers_only=True)
            if getattr(self, '_freed_slot', False):
                return

    def poll_active(self, db):
        # A restored backlog may exceed the two simultaneous submission slots.
        # Rotate a bounded batch so a stuck transfer cannot starve later ones.
        cursor = getattr(self, '_transfer_cursor', 0)
        active = db.execute("""SELECT * FROM acquisition_job WHERE detached=0
            AND state IN ('downloading','importing')
            ORDER BY (id<=?), id LIMIT 4""", (cursor,)).fetchall()
        self._freed_slot = False
        for job in active:
            self._transfer_cursor = job['id']
            if self.video_operation_busy(db,job['catalog_id']):
                continue
            current = db.execute("SELECT * FROM acquisition_job WHERE id=? AND detached=0 AND state IN ('downloading','importing')",(job['id'],)).fetchone()
            if not current:
                continue
            self.poll(db,current)
            if not db.execute("SELECT 1 FROM acquisition_job WHERE id=? AND detached=0 AND state IN ('downloading','importing')",(job['id'],)).fetchone():
                self._freed_slot = True


    @staticmethod
    def remember_start_mode(db,request_id,manual,*,pending=True):
        deferred_schema(db)
        with db:db.execute('INSERT INTO saved_request_start(request_id,manual,pending) VALUES(?,?,?) ON CONFLICT(request_id) DO UPDATE SET manual=excluded.manual,pending=excluded.pending',(request_id,int(manual),int(pending)))

    @staticmethod
    def hold_saved_request(db,request_id):
        deferred_schema(db)
        with db:db.execute('INSERT INTO saved_request_start(request_id,manual,pending) VALUES(?,0,0) ON CONFLICT(request_id) DO UPDATE SET pending=0',(request_id,))

    @staticmethod
    def _restore_episode_receipts(db, request_id, catalog_id, language, options, scope):
        # A final unsubscribe preserves the client transfer. Reuse its evidence
        # before expansion can schedule another grab, never an old search/choice.
        rows=db.execute("""SELECT j.id,j.unit_key,j.unit FROM acquisition_job j
            JOIN acquisition_release r ON r.id=j.selected_release AND r.job_id=j.id
            WHERE j.catalog_id=? AND j.language_key=? AND j.scope_key=? AND j.detached=1
              AND j.state IN ('downloading','importing','available','blocked')
              AND (j.client_id GLOB 'sabnzbd:?*' OR j.client_id GLOB 'qbittorrent:?*')
              AND NOT EXISTS(SELECT 1 FROM release_selection WHERE job_id=j.id)
              AND NOT EXISTS(SELECT 1 FROM acquisition_job a WHERE a.catalog_id=j.catalog_id
                  AND a.unit_key=j.unit_key AND a.language_key=j.language_key
                  AND a.scope_key=j.scope_key AND a.detached=0)
            ORDER BY j.id DESC""",(catalog_id,language,options)).fetchall()
        restored=set()
        for row in rows:
            unit=json.loads(row['unit'])
            season,episode=unit.get('season'),unit.get('episode')
            if type(season) is not int or type(episode) is not int or '_pack' in unit:continue
            key=f's{season:02}e{episode:02}'
            if key!=row['unit_key'] or key in restored or not includes_unit(scope,unit):continue
            db.execute('UPDATE acquisition_job SET detached=0,request_id=? WHERE id=?',(request_id,row['id']))
            restored.add(key)

    def enqueue(self,request_id,item,manual=None):
        with closing(self.connection()) as db:
            if manual is None:
                saved=db.execute('SELECT manual FROM saved_request_start WHERE request_id=?',(request_id,)).fetchone()
                manual=bool(saved and saved[0])
            from storiesonhand_core.reading_identity import EditionRequests
            from storiesonhand_core.request_options import RequestOptions
            jobs=Jobs(db);key=policy_key(jobs.language_policy(request_id));scope=SeasonRequests(db).get(request_id)
            chapters=chapter_scope.get(db,request_id)
            options=RequestOptions(db);scope_key=options.scope(request_id,EditionRequests(db).scope(request_id) or fingerprint(scope or chapters))
            previous=db.execute("SELECT id FROM acquisition_job WHERE catalog_id=? AND unit_key='title' AND language_key=? AND scope_key=? AND detached=0",(item['catalogId'],key,scope_key)).fetchone()
            identity=jobs.enqueue(request_id,item['catalogId'],{'manual':manual})
            with db:db.execute('INSERT INTO saved_request_start(request_id,manual,pending) VALUES(?,?,0) ON CONFLICT(request_id) DO UPDATE SET pending=0',(request_id,int(manual)))
            selected=db.execute('SELECT language_key,state FROM acquisition_job WHERE id=?',(identity,)).fetchone();key=selected['language_key']
            if manual and previous is None and selected['state']=='queued' and item['kind'] not in ('tv','anime','manga','manhwa','webtoon'):
                Jobs(db).update(identity,state='manual',message='Waiting for an administrator to choose a version.')
            with db:
                db.execute('BEGIN IMMEDIATE')
                if item['kind'] in ('tv','anime') and SeasonRequests(db).get(request_id)!=scope:
                    raise ValueError('Episode choices changed during scheduling. The saved choices will be checked again.')
                # Replace only this member's expansion subscription. Shared episode
                # jobs, active downloads and other members' selections stay intact.
                db.execute("DELETE FROM job_subscription WHERE request_id=? AND job_id IN (SELECT id FROM acquisition_job WHERE unit_key='title' AND id<>?)",(request_id,identity))
                db.execute('UPDATE acquisition_job SET detached=1 WHERE NOT EXISTS(SELECT 1 FROM job_subscription WHERE job_id=acquisition_job.id)')
                if item['kind'] in ('tv','anime'):
                    if not db.execute('SELECT 1 FROM job_subscription WHERE request_id=? AND job_id=?',
                                      (request_id,identity)).fetchone():
                        raise ValueError('Request changed during scheduling.')
                    self._restore_episode_receipts(db,request_id,item['catalogId'],key,options.scope(request_id),scope)
                children=db.execute("SELECT id,unit FROM acquisition_job WHERE catalog_id=? AND language_key=? AND scope_key=? AND unit_key<>'title' AND detached=0",(item['catalogId'],key,options.scope(request_id))).fetchall()
                for child in children:
                    unit=json.loads(child['unit'])
                    if not chapter_scope.includes(chapters,unit):continue
                    if item['kind'] not in ('tv','anime') or type(unit.get('season')) is int and includes_unit(scope,unit):
                        db.execute('INSERT INTO job_subscription VALUES(?,?) ON CONFLICT DO NOTHING',(request_id,child['id']))
                if scope:
                    db.execute('DELETE FROM request_tv_refresh WHERE request_id=? AND revision=?',(request_id,fingerprint(scope)))
        self.wake.set();return identity

    def child(self,db,subscriptions,item,unit,manual,*,parent=None):
        unit=dict(unit,manual=manual)
        if item['kind'] in ('tv','anime'):
            scopes=SeasonRequests(db)
            subscriptions=[identity for identity in subscriptions if includes_unit(scopes.get(identity),unit)]
            if not subscriptions:return
            from storiesonhand_core.episode_numbering import apply
            unit=apply(db,item['catalogId'],unit)
        key=policy_key(Jobs(db).language_policy(subscriptions[0]))
        from storiesonhand_core.request_options import RequestOptions
        scope=RequestOptions(db).scope(subscriptions[0])
        previous=db.execute('SELECT id FROM acquisition_job WHERE catalog_id=? AND unit_key=? AND language_key=? AND scope_key=? AND detached=0',(item['catalogId'],unit['key'],key,scope)).fetchone()
        for request_id in subscriptions:identity=Jobs(db).enqueue(request_id,item['catalogId'],unit,expected_parent=parent)
        if manual and previous is None:Jobs(db).update(identity,state='manual',message='Waiting for an administrator to choose a version.')

    def tick(self, *, transfers_only=False):
        if not self.worker_lock.acquire(blocking=False):return
        try:
            with closing(self.connection()) as db:
                jobs=Jobs(db)
                # One gunicorn worker is configured. A DB lease also prevents an
                # overlapping old process from dispatching during a graceful restart.
                stamp=time.time()
                db.execute('BEGIN IMMEDIATE')
                try:
                    row=db.execute("SELECT value FROM engine_setting WHERE key='worker-lease'").fetchone()
                    if row and float(row[0])>stamp:db.rollback();return
                    db.execute("INSERT INTO engine_setting VALUES('worker-lease',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",(str(stamp+300),))
                    prune=stamp>=getattr(self,'release_prune_after',0)
                    if prune:release_management.prune(db,stamp)
                    db.commit()
                    if prune:self.release_prune_after=stamp+86400
                except Exception:db.rollback();raise
                try:
                    if transfers_only:
                        self.poll_active(db)
                        return
                    self._processed_queue = False
                    # Claim the lease before any remote selection work; never
                    # hold the database writer lock over a client/provider call.
                    if jobs.enabled():
                        active=db.execute("SELECT count(*) FROM acquisition_job WHERE detached=0 AND state IN ('downloading','importing','submitting','uncertain')").fetchone()[0]
                        # Skip held titles, but still consume at most one choice per tick.
                        for selection in db.execute('SELECT * FROM release_selection ORDER BY rowid').fetchall():
                            job=db.execute('SELECT * FROM acquisition_job WHERE id=? AND detached=0',(selection['job_id'],)).fetchone()
                            if not job:
                                with db:
                                    db.execute('DELETE FROM engine_setting WHERE key=?',(f"video-force:{selection['job_id']}:{selection['release_id']}",))
                                    db.execute('DELETE FROM release_selection WHERE job_id=?',(selection['job_id'],))
                                continue
                            if active>=2 and job['state'] not in ('downloading','importing'):continue
                            if self.video_operation_busy(db,job['catalog_id']):continue
                            try:self.perform_selection(db,job,selection['release_id'],bool(selection['replace_active']))
                            except Exception:
                                # An expired manual choice must not fall through to
                                # automatic acquisition on this or a later tick.
                                with db:
                                    db.execute("""UPDATE acquisition_job SET message=?,updated=?,
                                        state=CASE WHEN state IN ('queued','retrying','searching','waiting') THEN 'manual' ELSE state END
                                        WHERE id=? AND detached=0""",
                                        ('The chosen version needs attention. Refresh versions or check the download client.',now(),job['id']))
                            with db:
                                db.execute('DELETE FROM engine_setting WHERE key=?',(f"video-force:{selection['job_id']}:{selection['release_id']}",))
                                db.execute('DELETE FROM release_selection WHERE job_id=? AND release_id=?',(selection['job_id'],selection['release_id']))
                            break
                    self.poll_active(db)
                    if not jobs.enabled():return
                    refresh=db.execute("""SELECT r.id,r.catalog_id,c.metadata FROM request_tv_refresh f
                        JOIN request r ON r.id=f.request_id JOIN catalog c ON c.id=r.catalog_id
                        WHERE NOT EXISTS(SELECT 1 FROM request_approval a WHERE a.request_id=r.id AND a.state<>'approved')
                        ORDER BY f.request_id LIMIT 1""").fetchone()
                    if refresh:
                        from storiesonhand_core.request_policy import allowed
                        from .library_removal import retired
                        metadata=json.loads(refresh['metadata'])
                        if allowed(db,refresh['id']) and not retired(db,metadata.get('ref','')):
                            self.enqueue(refresh['id'],dict(metadata,catalogId=refresh['catalog_id']))
                        else:
                            with db:db.execute('DELETE FROM request_tv_refresh WHERE request_id=?',(refresh['id'],))
                    self.enqueue_saved_requests(db)
                    if self.config.get('hardcover_key'):
                        from .reading_monitor import ReadingMonitor
                        ReadingMonitor(self.config,self.catalog).refresh_one(db)
                    self.enqueue_collections(db)
                    from .upgrades import UpgradeMonitor
                    try:UpgradeMonitor(self).refresh_one(db)
                    except Exception:pass
                    from datetime import timedelta
                    cutoff=(datetime.now(timezone.utc)-timedelta(hours=6)).isoformat()
                    with db:
                        for row in db.execute("SELECT id,unit FROM acquisition_job WHERE state='monitoring' AND unit_key='title' AND updated<? AND detached=0",(cutoff,)).fetchall():
                            previous=json.loads(row['unit']);unit={key:previous[key] for key in ('manual','illustratedMangaId','_language','_tvScope','_chapterScope','_requestOptions') if key in previous}
                            db.execute("UPDATE acquisition_job SET state='queued',unit=? WHERE id=?",(json.dumps(unit),row['id']))
                    with db:
                        from storiesonhand_core.release_timing import wake_waiters
                        wake_waiters(db,now=stamp)
                    retry_cutoff=(datetime.now(timezone.utc)-timedelta(minutes=video_guard.minutes(db))).isoformat() if self.config.get('_video_only') else cutoff
                    with db:
                        if self.config.get('_video_only'):
                            video_guard.wake_waiters(db,retry_cutoff)
                        else:
                            db.execute("UPDATE acquisition_job SET state='queued' WHERE state='waiting' AND updated<? AND detached=0",(retry_cutoff,))
                    count=db.execute("SELECT count(*) FROM acquisition_job WHERE detached=0 AND state IN ('downloading','importing','submitting','uncertain')").fetchone()[0]
                    held=tuple(sorted(self.video_held_catalogs(db)));placeholders=','.join('?' for _ in held) or '-1'
                    # A manual TV parent only discovers episodes. It never
                    # submits media, so busy download slots need not delay it.
                    # Rotate eligible video requests before sorting their individual units.
                    # Keep the cursor across ticks and restarts under the worker lease.
                    video_queue = self.config.get('_video_only')
                    cursor = db.execute("SELECT value FROM engine_setting WHERE key='video-last-request'").fetchone() if video_queue else None
                    previous = int(cursor[0]) if cursor and str(cursor[0]).isdigit() else 0
                    pending=db.execute("""WITH active_requests AS (
                        SELECT request_id, count(*) AS slots FROM acquisition_job
                        WHERE detached=0 AND state IN ('downloading','importing','submitting') GROUP BY request_id
                    )
                    SELECT j.* FROM acquisition_job j LEFT JOIN active_requests a ON a.request_id=j.request_id WHERE j.detached=0 AND j.state IN ('queued','retrying')
                        AND NOT EXISTS(SELECT 1 FROM engine_setting WHERE key IN
                            ('wanted-removed:missing:'||j.id,'wanted-removed:cutoff:'||j.id))
                        AND (?<2 OR (j.unit_key='title' AND json_extract(j.unit,'$.manual')=1
                            AND j.catalog_id IN (SELECT id FROM catalog WHERE kind IN ('tv','anime'))))
                        AND NOT EXISTS(SELECT 1 FROM release_selection s WHERE s.job_id=j.id)
                        AND j.catalog_id NOT IN ("""+placeholders+""")
                        AND (json_extract(j.unit,'$.episode') IS NULL OR NOT EXISTS(SELECT 1 FROM acquisition_job p
                            WHERE p.catalog_id=j.catalog_id AND p.language_key=j.language_key AND p.scope_key=j.scope_key AND p.detached=0
                            AND p.unit_key LIKE 'season-pack:%' AND EXISTS(SELECT 1 FROM json_each(p.unit,'$._pack') e
                                WHERE coalesce(json_extract(e.value,'$.season'),json_extract(p.unit,'$.season'))=json_extract(j.unit,'$.season')
                                AND json_extract(e.value,'$.episode')=json_extract(j.unit,'$.episode'))
                            AND (p.state IN ('queued','retrying','searching','submitting','uncertain','downloading','importing')
                                OR (p.state='manual' AND json_extract(p.unit,'$._submissionReviewHold')=1))))
                        ORDER BY CASE WHEN j.unit_key='title' AND json_extract(j.unit,'$.manual')=1 THEN 0 ELSE 1 END,
                        CASE WHEN ? THEN coalesce(a.slots,0) END,
                        CASE WHEN ? THEN j.request_id<=? END,
                        CASE WHEN ? THEN j.request_id END,
                        CASE WHEN j.unit_key='title' AND json_extract(j.unit,'$.manual')=1 THEN -2
                        WHEN j.unit_key='title' AND json_array_length(j.unit,'$.seasons')>0 THEN -1 WHEN j.unit_key LIKE 'season-pack:%' THEN 0 ELSE 1 END,
                        CASE WHEN j.unit_key LIKE 'season-pack:%' THEN json_array_length(j.unit,'$._pack') ELSE 0 END DESC,
                        coalesce(a.slots,0),
                        CASE WHEN ? THEN julianday(j.updated) END, j.id LIMIT 20""",
                        (count,*held,video_queue,video_queue,previous,video_queue,video_queue)).fetchall()
                    job=next((candidate for candidate in pending if not self.video_operation_busy(db,candidate['catalog_id'])),None)
                    if job:
                        if video_queue:
                            with db:
                                db.execute("INSERT OR REPLACE INTO engine_setting(key,value) VALUES('video-last-request',?)",
                                           (str(job['request_id']),))
                        self.process(db,job)
                        self._processed_queue = True
                finally:
                    with db:db.execute("DELETE FROM engine_setting WHERE key='worker-lease'")
        finally:self.worker_lock.release()

    def item(self,db,job):
        row=db.execute('SELECT metadata FROM catalog WHERE id=?',(job['catalog_id'],)).fetchone()
        item=dict(json.loads(row[0]),catalogId=job['catalog_id'])
        if item.get('provider')=='tmdb' and item.get('kind') in ('movie','tv','anime') and item.get('destination') in ('Asian Movies','Asian TV'):
            from storiesonhand_core.catalog_tags import video_destination
            item['destination']=video_destination(item)
        policy=json.loads(job['unit']).get('_language')
        if policy:item['_language']=policy
        edition=json.loads(job['unit']).get('_edition')
        if edition:item['wantedEdition']=edition
        options=json.loads(job['unit']).get('_requestOptions')
        if options:item['_requestOptions']=options;item['_variant']=options['variant']
        return item

    def route_metadata(self,db,job,item):
        from storiesonhand_core.profiles import has_routing_rules
        checked=item.get('routingCheckedAt')
        fresh=bool(item.get('routingMetadataVerified') and isinstance(checked,(int,float)) and 0<=time.time()-checked<30*86400)
        if (item.get('provider')!='tmdb' or item.get('kind') not in ('movie','tv','anime') or fresh or
                item.get('_requestOptions',{}).get('folderId')):return item
        legacy=item['kind']=='movie' and item.get('language') in ('ko','cn','zh','ja') and db.execute(
            "SELECT 1 FROM sqlite_master WHERE name='library_folder'").fetchone() and db.execute(
            "SELECT 1 FROM library_folder WHERE kind='movie' AND name='Asian Movies' LIMIT 1").fetchone()
        if not legacy and not has_routing_rules(db,item['kind']):return item
        if not self.catalog:raise ServiceError('TMDB metadata is required to match this library’s routing tags.')
        from .catalog import CatalogUnavailable
        try:fresh=self.catalog.details(dict(item))
        except CatalogUnavailable:raise ServiceError('TMDB metadata is temporarily unavailable. Tag-based imports need a verified match.') from None
        if not fresh.get('routingMetadataVerified'):raise ServiceError('The title’s routing metadata could not be verified.')
        keys=('language','originCountries','productionCountries','spokenLanguages','keywordIds','keywordNames','routingMetadataVerified','routingCheckedAt','genres','genreIds',
              'certification','usRatings','usRatingChecked','usRatingCheckedAt','destination')
        with db:db.execute('UPDATE catalog SET metadata=json_patch(metadata,?) WHERE id=?',
                           (json.dumps({k:fresh[k] for k in keys if k in fresh}),job['catalog_id']))
        return self.item(db,job)

    def enqueue_collections(self,db):
        if not Jobs(db).enabled():return
        if not db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='collection_request_member'").fetchone():return
        pending=db.execute('''SELECT DISTINCT r.id,r.catalog_id FROM collection_request_member m
            JOIN request r ON r.id=m.request_id LEFT JOIN job_subscription s ON s.request_id=r.id
            WHERE s.job_id IS NULL
            AND r.id>=coalesce((select cast(value as integer) from engine_setting where key='video-first-id'),0)
            AND NOT EXISTS(SELECT 1 FROM request_approval a WHERE a.request_id=r.id AND a.state<>'approved') ORDER BY r.id LIMIT 20''').fetchall()
        for row in pending:Jobs(db).enqueue(row['id'],row['catalog_id'])

    def enqueue_saved_requests(self,db):
        """Backfill saved requests in small worker batches, never in an HTTP loop."""
        jobs=Jobs(db)
        if not jobs.enabled():return 0
        if not db.execute("SELECT 1 FROM sqlite_master WHERE name='request_state'").fetchone():return 0
        deferred_schema(db)
        pending=db.execute('''SELECT r.id,r.owner_id,r.catalog_id,c.metadata,coalesce(m.manual,0) AS manual
            FROM request r JOIN request_state s ON s.request_id=r.id JOIN catalog c ON c.id=r.catalog_id
            LEFT JOIN saved_request_start m ON m.request_id=r.id
            WHERE s.state='saved' AND s.origin='gather-test' AND r.id>? AND r.id>=coalesce((select cast(value as integer) from engine_setting where key='video-first-id'),0) AND (?=0 OR c.kind IN ('movie','tv','anime'))
            AND (m.request_id IS NULL OR m.pending=1)
            AND NOT EXISTS(SELECT 1 FROM request_approval a WHERE a.request_id=r.id AND a.state<>'approved')
            AND NOT EXISTS(SELECT 1 FROM job_subscription j WHERE j.request_id=r.id)
            ORDER BY r.id LIMIT 20''',(self.saved_request_cursor,int(bool(self.config.get('_video_only'))))).fetchall()
        if not pending:self.saved_request_cursor=0;return 0
        from .library_removal import retired
        policies=ContentPolicies(db);started=0;deadline=time.monotonic()+.25
        has_accounts=bool(db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone())
        for row in pending:
            if self.stop.is_set() or time.monotonic()>=deadline or not jobs.enabled():break
            self.saved_request_cursor=row['id']
            # Only local metadata work runs under the short HTTP state lock.
            # Recheck after acquiring it: an options edit can deliberately hold
            # a request after the bounded candidate query was made.
            with self.lock:
                if self.stop.is_set() or not jobs.enabled():break
                current=db.execute('''SELECT r.owner_id,r.catalog_id,c.metadata,coalesce(m.manual,0) AS manual
                    FROM request r JOIN request_state s ON s.request_id=r.id JOIN catalog c ON c.id=r.catalog_id
                    LEFT JOIN saved_request_start m ON m.request_id=r.id
                    WHERE r.id=? AND s.state='saved' AND s.origin='gather-test'
                    AND (m.request_id IS NULL OR m.pending=1)
                    AND NOT EXISTS(SELECT 1 FROM request_approval a WHERE a.request_id=r.id AND a.state<>'approved')
                    AND NOT EXISTS(SELECT 1 FROM job_subscription j WHERE j.request_id=r.id)''',(row['id'],)).fetchone()
                if not current:continue
                item=json.loads(current['metadata'])
                if retired(db,item.get('ref','')) or not policies.permits(policies.get(current['owner_id']),item):continue
                if has_accounts:
                    owner=db.execute('SELECT disabled,merged_into,can_request,is_admin FROM gather_user WHERE id=?',(current['owner_id'],)).fetchone()
                    if not owner or owner[0] or owner[1] or not (owner[2] or owner[3]):continue
                try:self.enqueue(row['id'],dict(item,catalogId=current['catalog_id']),manual=bool(current['manual']));started+=1
                except (PermissionError,ValueError):continue # A concurrent delete/policy/options change is not revived.
        return started

    def permitted(self,db,job,item,*,allow_blocked=False,local_only=False):
        from storiesonhand_core.request_policy import allowed
        subscriptions=db.execute('SELECT request_id FROM job_subscription WHERE job_id=?',(job['id'],)).fetchall()
        if item.get('kind') in ('tv','anime'):
            unit=json.loads(job['unit'])
            if '_pack' in unit or type(unit.get('episode')) is int:
                scopes=SeasonRequests(db)
                subscriptions=[row for row in subscriptions if includes_unit(scopes.get(row[0]),unit)]
        if item.get('provider')=='free-source':
            subscriptions=[r for r in subscriptions if db.execute('SELECT 1 FROM free_request_rights WHERE request_id=? AND source_id=?',(r[0],item['providerId'])).fetchone()]
        if not any(allowed(db,row[0]) for row in subscriptions):return False
        from .library_removal import retired
        if retired(db,item['ref']):return False
        if not allow_blocked and db.execute("SELECT 1 FROM sqlite_master WHERE name='blocked_title'").fetchone() and db.execute('SELECT 1 FROM blocked_title WHERE ref=?',(item['ref'],)).fetchone():return False
        policies=ContentPolicies(db)
        owners=[row[0] for row in db.execute('SELECT r.owner_id FROM request r JOIN job_subscription s ON s.request_id=r.id WHERE s.job_id=?',(job['id'],))]
        for owner in owners:
            if not any(allowed(db,r[0]) and db.execute('SELECT 1 FROM request WHERE id=? AND owner_id=?',(r[0],owner)).fetchone() for r in subscriptions):continue
            if db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone():
                user=db.execute('SELECT disabled,can_request,is_admin,merged_into FROM gather_user WHERE id=?',(owner,)).fetchone()
                if not user or user['disabled'] or user['merged_into'] or not (user['can_request'] or user['is_admin']):continue
            policy=policies.get(owner)
            if not policies.categories_allowed(policy,item):continue
            checked=item
            if policies.needs_rating(policy,item) and (not item.get('usRatingChecked') or item.get('usRatingCheckedAt',0)<time.time()-3600):
                if not local_only:
                    try:checked=self.catalog.details(item)
                    except Exception:continue
            if policies.permits(policy,checked):return True
        return False

    def mature_access(self,db,job):
        policies=ContentPolicies(db)
        # Source grants belong to the people currently entitled to this job.
        # A disabled or declined subscriber cannot lend their grant to another.
        has_accounts=db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone()
        active_account=(" JOIN gather_user u ON u.id=r.owner_id AND u.disabled=0 AND u.merged_into IS NULL"
                        " AND (u.can_request=1 OR u.is_admin=1)") if has_accounts else ''
        owners=db.execute("""SELECT DISTINCT r.owner_id FROM job_subscription s
            JOIN request r ON r.id=s.request_id """+active_account+"""
            LEFT JOIN request_approval a ON a.request_id=r.id
            WHERE s.job_id=? AND (a.state='approved' OR a.state IS NULL)""",(job['id'],)).fetchall()
        return bool(owners) and all(policies.get(owner[0])['matureSources'] for owner in owners)

    def current_job(self,db,job,item=None,*,states=None,allow_blocked=False,require_enabled=True):
        current=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job['id'],)).fetchone()
        if not current or current['detached'] or states and current['state'] not in states:return None
        if any(current[key]!=job[key] for key in ('unit','unit_key','scope_key','language_key','client_id','selected_release')):return None
        signature=json.loads(current['unit']).get('_numberingSignature')
        if signature is not None:
            from storiesonhand_core.episode_numbering import revision
            if signature!=revision(db,current['catalog_id']):return None
        enabled=db.execute("SELECT value FROM engine_setting WHERE key='enabled'").fetchone()
        if require_enabled and (not enabled or enabled[0]!='true'):return None
        fresh=self.item(db,current)
        if item and any(fresh.get(key)!=item.get(key) for key in ('kind','ref','providerId','title')):return None
        if item and item.get('_profileSignature') and self.profile_signature(db,fresh)!=item['_profileSignature']:return None
        if not self.permitted(db,current,fresh,allow_blocked=allow_blocked,local_only=True):return None
        return current

    @contextmanager
    def publication_guard(self,db,job,item,*,states=None,allow_blocked=False,require_enabled=True):
        """A short local transaction around publication, never around media I/O."""
        with db:
            db.execute('BEGIN IMMEDIATE')
            if not self.current_job(db,job,item,states=states,allow_blocked=allow_blocked,require_enabled=require_enabled):raise JobChanged('This request or its permissions changed. The source was kept.')
            yield

    def with_profile(self,db,item,*,profile_reader=None):
        from storiesonhand_core.release_timing import read
        item = dict(item, _releaseDelays=read(db))
        if item['kind'] in ('book','audiobook'):
            from storiesonhand_core.reading_identity import ReadingProfiles
            preferred=item.get('_language',{}).get('language')
            titles=[edition['title'] for edition in item.get('editions',[]) if edition.get('language')==preferred and edition.get('title')]
            return dict(item,_readingProfile=ReadingProfiles(db).all()[item['kind']],_profileSignature=self.profile_signature(db,item),aliases=list(dict.fromkeys([*item.get('aliases',[]),*titles]))[:12])
        if item['kind'] not in ('movie','tv','anime'):return item
        from storiesonhand_core.profiles import Profiles,library_folder,has_routing_rules
        profiles=profile_reader or Profiles(db);selected=profiles.defaults()[item['kind']]
        options=item.get('_requestOptions',{})
        folder=library_folder(db,item)
        if not folder and self.config.get('engine',{}).get('import_mode')=='shared-library' and has_routing_rules(db,item['kind']):
            raise ServiceError('Library routing did not select one folder. Review matching tags or configure a default folder.')
        if folder and folder['profile_id'] is not None:selected=folder['profile_id']
        if options.get('profileId'):profiles.validate(item['kind'],options['profileId']);selected=options['profileId']
        profile=next(p for p in profiles.all() if p['id']==selected)
        if profile['definition'].get('source') and not (profile['definition'].get('acquisitionReady') is True and profile['definition'].get('implementationStatus')=='custom-formats-v1'):
            raise ProfileUnavailable('The selected imported profile is a draft. Review and activate its supported rules before downloading.')
        definition=dict(profile['definition'])
        if options and options.get('variant') and not definition.get('source'):
            definition['allowedResolutions']=[2160] if options['variant']=='4k' else [480,720,1080]
            definition['preferredResolution']=2160 if options['variant']=='4k' else min(1080,definition.get('preferredResolution',1080))
        return dict(item,_quality=definition,_profileSignature=self.profile_signature(db,item))

    @staticmethod
    def profile_signature(db,item):
        """Local-only profile/routing fingerprint for optimistic post-RPC checks."""
        from storiesonhand_core.profiles import library_folder
        folder=library_folder(db,item)
        if item['kind'] in ('book','audiobook'):
            from storiesonhand_core.reading_identity import ReadingProfiles
            definition=ReadingProfiles(db).all()[item['kind']]
            # Do not invalidate in-flight imports when the new opt-in is off.
            if definition.get('convertM4b') is False:definition.pop('convertM4b')
            return hashlib.sha256(json.dumps([definition,[folder['id'],folder['path']] if folder else None],sort_keys=True).encode()).hexdigest()
        options=item.get('_requestOptions',{});default=db.execute('SELECT profile_id FROM profile_default WHERE kind=?',(item['kind'],)).fetchone()
        selected=default[0] if default else None
        if folder and folder['profile_id'] is not None:selected=folder['profile_id']
        if options.get('profileId'):selected=options['profileId']
        row=db.execute('SELECT definition FROM quality_profile WHERE id=?',(selected,)).fetchone()
        return hashlib.sha256(json.dumps([selected,row[0] if row else None,[folder['id'],folder['path'],folder['profile_id']] if folder else None],sort_keys=True).encode()).hexdigest()

    def reassess(self,db,job,item):
        from storiesonhand_core.acquisition import assess
        rows=db.execute('SELECT id,payload FROM acquisition_release WHERE job_id=?',(job['id'],)).fetchall()
        with db:
            for row in rows:
                release=json.loads(row['payload'])
                release['assessment']=assess(release,item,json.loads(job['unit']))
                db.execute('UPDATE acquisition_release SET payload=? WHERE id=?',(json.dumps(release),row['id']))

    def ensure_runtime(self,db,job,item):
        from storiesonhand_core import movie_availability
        refresh_dates = (db is not None and item['kind'] == 'movie' and movie_availability.policy(db)['window'] != 'announced'
                         and time.time() - item.get('releaseDatesCheckedAt', 0) >= 21600)
        if self.catalog is not None and item['kind']=='movie' and item.get('provider')=='tmdb' and ('releaseYears' not in item or refresh_dates):
            from .catalog import CatalogUnavailable
            try:details=self.catalog.details(item)
            except CatalogUnavailable:details={} # Keep the strict existing identity during a catalog outage.
            identity={key:details[key] for key in ('originalYear','releaseYears','regionalReleaseDates','releaseDatesCheckedAt','imdbId') if key in details}
            if identity:
                with db:
                    if not db.in_transaction:
                        db.execute('BEGIN IMMEDIATE')
                    stored=json.loads(db.execute('SELECT metadata FROM catalog WHERE id=?',(job['catalog_id'],)).fetchone()[0])
                    movie_availability.reconcile_dates(identity, stored)
                    stored.update(identity)
                    db.execute('UPDATE catalog SET metadata=? WHERE id=?',(json.dumps(stored),job['catalog_id']))
                item=dict(item,**identity)
        if item['kind'] not in ('movie','tv','anime') or not item.get('_quality',{}).get('videoPolicy',{}).get('sizes'):return item
        unit=json.loads(job['unit'])
        if unit.get('_pack'):return item
        value=unit.get('runtime') if unit.get('episode') else item.get('runtime')
        if type(value) in (int,float) and 0<value<=1440:return item
        if item.get('provider')!='tmdb':return item
        if unit.get('episode'):
            details=self.catalog.cached(('episode-runtime',item['ref'],unit['season'],unit['episode']),
                lambda:self.catalog.tmdb(f"tv/{item['providerId']}/season/{unit['season']}/episode/{unit['episode']}"),ttl=86400)
            if details.get('season_number')!=unit['season'] or details.get('episode_number')!=unit['episode']:return item
            value=details.get('runtime')
            if type(value) in (int,float) and 0<value<=1440:
                unit['runtime']=value
                with db:db.execute('UPDATE acquisition_job SET unit=? WHERE id=?',(json.dumps(unit),job['id']))
        else:
            value=self.catalog.details(item).get('runtime')
            if type(value) in (int,float) and 0<value<=1440:
                stored=json.loads(db.execute('SELECT metadata FROM catalog WHERE id=?',(job['catalog_id'],)).fetchone()[0]);stored['runtime']=value
                with db:db.execute('UPDATE catalog SET metadata=? WHERE id=?',(json.dumps(stored),job['catalog_id']))
                item=dict(item,runtime=value)
        return item

    def retry_failure(self,db,job,message):
        jobs=Jobs(db);failures=jobs.reject(job['id'],job['selected_release'])
        unit=json.loads(job['unit'])
        manual=unit.get('manual') or unit.get('_pickedManually')
        state='manual' if manual else 'retrying' if failures<3 else 'waiting'
        suffix=' Choose another version.' if manual else ' Trying another matching copy automatically.' if failures<3 else ' Three copies failed; another search will run in six hours.'
        if self.config.get('_video_only'):
            with db:video_guard.mark(db,job,'failure')
            if not manual:
                state='waiting'
                suffix=f' Waiting {video_guard.minutes(db)} minutes before retrying.'
        jobs.update(job['id'],state=state,client_id=None,progress=0,message=message+suffix)

    def process(self,db,job):
        if video_guard.removed(db,job):
            if job['unit_key'].startswith('season-pack:'):
                with db:
                    db.execute("UPDATE acquisition_job SET state='expanded',message='A pack member was removed from Wanted.' WHERE id=? AND state IN ('queued','retrying')",(job['id'],))
            return
        if self.video_operation_busy(db,job['catalog_id']):return
        jobs=Jobs(db);item=self.item(db,job);unit=json.loads(job['unit'])
        expected_state=job['state']
        def superseded():
            live=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job['id'],)).fetchone()
            if not live or live['detached'] or live['state']!=expected_state or any(live[k]!=job[k] for k in ('unit','scope_key','language_key','selected_release','client_id')):return True
            if self.video_operation_busy(db,job['catalog_id']):
                with db:db.execute("UPDATE acquisition_job SET state='queued' WHERE id=? AND state='searching'",(job['id'],))
                return True
            return False
        try:
            from .library_removal import retired
            if retired(db,item['ref']):
                jobs.update(job['id'],state='removed',message='Removed from library by an administrator. Automatic acquisition is off.');return
            if not self.permitted(db,job,item):
                jobs.update(job['id'],state='blocked',message='Content restrictions prevent this request. An administrator can review the account settings.');return
            if item['kind'] in ('manga','manhwa','webtoon') and job['unit_key']=='title':
                selected_scope=unit.get('_chapterScope')
                binding=item.get('nativeSource') or {}
                if selected_scope and (binding.get('key')!=selected_scope['source']
                                       or binding.get('source') not in self.config.get('native_reading_sources',[])):
                    jobs.update(job['id'],state='waiting',message='Your selected chapters belong to a reading source that changed or was disabled.');return
                with db:
                    db.execute('BEGIN IMMEDIATE')
                    if superseded():return
                    jobs.update_in_transaction(job['id'],state='expanding',message='Checking your illustrated reading sources')
                expected_state='expanding'
                try:chapters=self.services.illustrated_chapters(dict(item,_sourceMangaId=unit.get('illustratedMangaId'),_nativePage=unit.get('nativePage',1)),allow_mature=self.mature_access(db,job)) if self.config.get('illustrated_sources') or item.get('nativeSource') else []
                except ServiceError:chapters=[]
                if superseded() or not self.permitted(db,job,self.item(db,job),local_only=True):return
                if chapters:
                    if chapters[0].get('_mangaId'):
                        unit['illustratedMangaId']=chapters[0]['_mangaId']
                        with db:db.execute('UPDATE acquisition_job SET unit=? WHERE id=?',(json.dumps(unit),job['id']))
                        job=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job['id'],)).fetchone()
                    subscriptions=[r[0] for r in db.execute('SELECT request_id FROM job_subscription WHERE job_id=?',(job['id'],))]
                    matched_count=0
                    migration=item.get('nativeMigration')
                    for chapter in chapters:
                        unit={'key':'chapter:'+str(chapter['id']),'chapterId':chapter['id'],'sourceMangaId':chapter['_mangaId'],'name':chapter['name'],'number':chapter['chapterNumber']}
                        if not chapter_scope.includes(selected_scope,unit):continue
                        if chapter.get('_native'):unit['_native']=chapter['_native']
                        if migration and not chapter_scope.cutover_allows(db,job['catalog_id'],migration,unit):continue
                        matched_count+=1
                        self.child(db,subscriptions,item,unit,json.loads(job['unit']).get('manual',False),parent=job)
                    if chapters[0].get('_nativeHasMore'):
                        parent=json.loads(db.execute('SELECT unit FROM acquisition_job WHERE id=?',(job['id'],)).fetchone()[0]);parent['nativePage']=parent.get('nativePage',1)+1
                        with db:db.execute('UPDATE acquisition_job SET unit=? WHERE id=?',(json.dumps(parent),job['id']))
                        jobs.update(job['id'],state='queued',message='Checking the next source chapter page.');return
                    complete=item.get('publicationStatus')=='FINISHED' and item.get('chapters') and len(chapters)>=item['chapters']
                    message=(f'{matched_count} chapters matched your selected ranges on this page.' if selected_scope else f'{matched_count} source chapters scheduled.')
                    jobs.update(job['id'],state='expanded' if complete and not selected_scope else 'monitoring',message=message);return
                jobs.update(job['id'],state='waiting',message='No accessible chapters found yet. Stories on Hand keeps checking; the series is not marked complete.');return
                # If no installed source matches, search the configured reading indexers.
            if unit.get('_native'):
                if self.native_chapters.existing(db,job,item):return
                self.native_chapters.start(db,job);return
            if unit.get('chapterId'):
                # Verify persisted IDs against their actual configured parent.
                chapter=self.services.illustrated_graphql('query($id:Int!){chapter(id:$id){id chapterNumber manga{id sourceId}}}',{'id':unit['chapterId']}).get('chapter') or {}
                if superseded() or not self.permitted(db,job,self.item(db,job),local_only=True):return
                manga=chapter.get('manga') or {};allowed={str(source['id']) for source in self.config.get('services',{}).get('suwayomi',{}).get('catalog_sources',[])}
                parents={b['mangaId'] for b in item.get('sourceBindings',[]) if str(b.get('sourceId')) in allowed}
                if item.get('provider')=='suwayomi' and str(item.get('providerId','')).isdigit():parents.add(int(item['providerId']))
                if unit.get('sourceMangaId'):parents.add(unit['sourceMangaId'])
                if chapter.get('id')!=unit['chapterId'] or manga.get('id') not in parents or str(manga.get('sourceId')) not in allowed or chapter.get('chapterNumber')!=unit.get('number'):raise ServiceError('The chapter no longer matches its reading source.')
                unit['sourceMangaId']=manga['id']
                with db:db.execute('UPDATE acquisition_job SET unit=? WHERE id=?',(json.dumps(unit),job['id']))
                release={'title':item['title']+' · '+unit['name'],'protocol':'chapters','chapterId':unit['chapterId'],'sourceMangaId':unit['sourceMangaId'],
                         'provider':'Suwayomi source','guid':str(unit['chapterId']),'size':0,'seeders':0,'fetched':time.time(),
                         'assessment':{'eligible':True,'identityMatches':True,'reasons':[],'score':100,'resolution':None,'size':0}}
                jobs.releases(job['id'],[release]);choice=jobs.choices(job['id'])[0]
                current=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job['id'],)).fetchone()
                self.dispatch(db,current,choice['id']);return
            if item['kind'] in ('tv','anime') and job['unit_key']=='title':
                jobs.update(job['id'],state='expanding',message='Checking aired episodes')
                expected_state='expanding'
                today=(video_guard.today() if self.config.get('_video_only') else datetime.now(timezone.utc).date()).isoformat();count=0
                schedule = None
                if item.get('provider') == 'cinemeta':
                    from .keyless import episode_schedule
                    schedule = episode_schedule(self.catalog, item['providerId'])
                if 'seasons' not in unit:
                    scope=unit.get('_tvScope')
                    if scope and scope.get('mode')=='selected' and not (scope['seasons'] or scope.get('episodes') or scope['futureSeasons']):
                        jobs.update(job['id'],state='expanded',message='Episode monitoring is off for this request.')
                        return
                    if schedule is None:
                        data=self.catalog.tmdb('tv/'+item['providerId'])
                    else:
                        data={'seasons':[dict(season_number=n,air_date=min(e['air_date'] for e in episodes))
                                         for n,episodes in schedule.items()]}
                    if superseded() or not self.permitted(db,job,self.item(db,job),local_only=True):return
                    unit['ongoing']=data.get('status') not in ('Ended','Canceled')
                    unit['seasons']=[s['season_number'] for s in data.get('seasons',[]) if type(s.get('season_number')) is int and includes(scope,s['season_number']) and s.get('air_date') and s['air_date']<=today]
                    unit['seasonCounts']={str(s['season_number']):s.get('episode_count') for s in data.get('seasons',[]) if type(s.get('season_number')) is int}
                    unit['packSeasons']={}
                remaining=list(unit['seasons'])
                subscriptions=[r[0] for r in db.execute('SELECT request_id FROM job_subscription WHERE job_id=?',(job['id'],))]
                for season_number in remaining[:1]:
                    details=({'episodes':schedule.get(season_number,[])} if schedule is not None else
                             self.catalog.tmdb('tv/'+item['providerId']+'/season/'+str(season_number)))
                    if superseded() or not self.permitted(db,job,self.item(db,job),local_only=True):return
                    subscriptions=[r[0] for r in db.execute('SELECT request_id FROM job_subscription WHERE job_id=?',(job['id'],))]
                    pack_episodes=[]
                    episode_rows=details.get('episodes',[])[:10000]
                    for episode in episode_rows:
                        if not episode.get('air_date') or episode['air_date']>today:continue
                        try:datetime.strptime(episode['air_date'],'%Y-%m-%d')
                        except (TypeError,ValueError):continue
                        if type(episode.get('episode_number')) is not int or not 1<=episode['episode_number']<=10000:continue
                        if not includes(unit.get('_tvScope'),season_number,episode['episode_number']):continue
                        child={'key':f"s{season_number:02}e{episode['episode_number']:02}",'season':season_number,
                              'episode':episode['episode_number'],'name':episode.get('name',''),'airDate':episode.get('air_date',''),
                              'runtime':episode.get('runtime')}
                        child['episodeId']=episode.get('id') if type(episode.get('id')) is int else None
                        # One season cannot prove uniqueness across other seasons or specials.
                        child['dateUnique']=False
                        from storiesonhand_core.episode_numbering import apply
                        child=apply(db,item['catalogId'],child)
                        self.child(db,subscriptions,item,child,unit.get('manual',False),parent=job)
                        pack_episodes.append(child)
                        count+=1
                    # A returning show can have fully aired earlier seasons. Both
                    # series counts and this season's exact episode list must agree.
                    expected=unit.get('seasonCounts',{}).get(str(season_number))
                    from storiesonhand_core.seasons import whole_season
                    selected_specials=season_number==0 and whole_season(unit.get('_tvScope'),0)
                    if ((season_number>0 or selected_specials) and type(expected) is int
                            and expected>=(1 if selected_specials else 2) and len(pack_episodes)==expected
                            and {e['episode'] for e in pack_episodes}==set(range(1,expected+1))
                            and len(details.get('episodes',[]))==expected):
                        from .season_packs import SeasonPacks
                        SeasonPacks(self).enqueue(db,subscriptions,item,season_number,pack_episodes,unit.get('manual',False),parent=job)
                        unit.setdefault('packSeasons',{})[str(season_number)]=pack_episodes
                unit['seasons']=remaining[1:]
                if not unit['seasons'] and len(unit.get('packSeasons',{}))>1:
                    from .season_packs import SeasonPacks
                    # Keep the regular-only fallback when specials are selected.
                    keys=sorted(unit['packSeasons'],key=int)
                    groups=[keys]
                    if '0' in keys and len(keys)>2:groups.append(keys[1:])
                    for group in groups:
                        complete=[e for season in group for e in unit['packSeasons'][season]]
                        if len(complete)<=300:SeasonPacks(self).enqueue(db,subscriptions,item,min(e['season'] for e in complete),complete,unit.get('manual',False),parent=job)
                unit['expanded']=unit.get('expanded',0)+count
                with db:db.execute('UPDATE acquisition_job SET unit=? WHERE id=?',(json.dumps(unit),job['id']))
                jobs.update(job['id'],state='queued' if unit['seasons'] else 'monitoring' if unit.get('ongoing') else 'expanded' if remaining else 'waiting',message='Checking the next season' if unit['seasons'] else 'Aired episodes scheduled; new episodes are checked every six hours.' if unit.get('ongoing') else 'Aired episodes scheduled' if remaining else 'No aired episodes yet')
                return
            # The staged inventory was read once during setup. No Arr runtime calls.
            inventory=self.config.get('existing_inventory',{})
            key=item['ref']+(':'+job['unit_key'] if unit.get('episode') else '')
            if unit.get('_pack'):
                from .season_packs import SeasonPacks
                if not SeasonPacks(self).ready(db,job,item):
                    jobs.update(job['id'],state='expanded',message='Using individual episode searches; existing or active copies are kept.');return
            requested=item.get('_requestOptions',{});folder_id=requested.get('folderId')
            destination=db.execute('SELECT path FROM library_folder WHERE id=? AND kind=?',(folder_id,item['kind'])).fetchone() if folder_id else None
            def matches_options(path):
                if item['kind']=='movie':
                    from storiesonhand_core.video_editions import matches as edition_matches
                    if not edition_matches(path.stem,item):return False
                if folder_id and (not destination or not path.resolve().is_relative_to(Path(destination[0]).resolve())):return False
                # A media server match establishes identity/resolution, never an
                # administrator's selected source/custom-format quality profile.
                return not requested.get('profileId')
            known=[] if unit.get('_upgrade') or unit.get('_pack') or requested.get('profileId') else inventory.get(key,[])
            if self.inventory and not unit.get('_upgrade') and not unit.get('_pack'):
                root=Path(self.config['engine'].get('existing_root','/existing')).resolve()
                library=Path(self.config['engine'].get('library_root','/library')).resolve()
                matched=[Path(value).resolve() for value in self.inventory.matches(item,unit)]
                for path in matched:
                    if path.is_relative_to(root) and matches_options(path):known=[*known,str(path.relative_to(root))]
                # Shared-library paths need their own root in the file response.
                shared=[path for path in matched if path.is_relative_to(library) and matches_options(path)]
                valid=[]
                for path in shared:
                    try:self.validate_file(path,item['kind'],item);valid.append(str(path.relative_to(library)))
                    except (ServiceError,ValueError):continue
                if valid:
                    if superseded() or not self.permitted(db,job,self.item(db,job),local_only=True):return
                    jobs.update(job['id'],state='available',progress=100,message='Already in your existing library',imported=json.dumps({'existing':False,'root':'library','files':valid}));return
            available=[]
            for p in known:
                path=self.existing_path(p)
                if not path.is_file() or not matches_options(path):continue
                if item.get('_language') or item.get('_variant'):
                    try:self.validate_file(path,item['kind'],item)
                    except (ServiceError,ValueError):continue
                available.append(p)
            if available:
                if superseded() or not self.permitted(db,job,self.item(db,job),local_only=True):return
                jobs.update(job['id'],state='available',progress=100,message='Already in your existing library',imported=json.dumps({'existing':True,'files':available}));return
            if item.get('provider')=='free-source':
                if unit.get('manual') or unit.get('_pickedManually'):
                    jobs.update(job['id'],state='manual',message='Public editions use their publisher source. Start the request to fetch the reviewed free edition.');return
                self.public_imports.start(db,job,item);return
            item=self.with_profile(db,self.route_metadata(db,job,item))
            item=self.ensure_runtime(db,job,item)
            if superseded():return
            job=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job['id'],)).fetchone();unit=json.loads(job['unit'])
            from storiesonhand_core import movie_availability, release_timing
            if item['kind']=='movie' and movie_availability.waiting(item,movie_availability.policy(db)):
                with db:
                    db.execute('BEGIN IMMEDIATE')
                    if superseded():return
                    window_message = movie_availability.waiting(item, movie_availability.policy(db))
                    if window_message:
                        release_timing.hold(jobs,job['id'],window_message,'window')
                        return
            self.reassess(db,job,item)
            # Reuse fresh alternatives after a confirmed failure before querying
            # providers again. Reassess against the current profile/identity.
            def routable(choices):
                protocols=self.services.download_protocols()
                return [r for r in choices if r['assessment']['eligible'] and r['protocol'] in protocols]
            eligible=routable(jobs.choices(job['id']))
            if job['state']=='retrying' and eligible:
                self.dispatch(db,job,eligible[0]['id']);return
            jobs.update(job['id'],state='searching',message='Checking indexers for matching releases')
            expected_state='searching'
            rejected={row[0] for row in db.execute('SELECT fingerprint FROM acquisition_release WHERE job_id=? AND rejected=1',(job['id'],))}
            rejected.update(jobs.previous_failures(job['id']))
            rejected.update(release_management.blocked_fingerprints(db))
            video_guard.search(self,db,job,item)
            try:
                releases,responded=self.services.search(item,unit,**({'rejected':rejected} if rejected else {}))
            except RuntimeError as error:
                if str(error) not in ('cannot schedule new futures after shutdown',
                                      'cannot schedule new futures after interpreter shutdown'):
                    raise
                raise ServiceError('Search interrupted during shutdown.') from error
            try:
                # Recheck ownership under the same write lock as the results.
                with db:
                    db.execute('BEGIN IMMEDIATE')
                    if superseded():return
                    jobs.releases(job['id'],releases)
            except sqlite3.OperationalError as error:
                if (getattr(error,'sqlite_errorcode',0) & 255) not in (sqlite3.SQLITE_BUSY,sqlite3.SQLITE_LOCKED):
                    raise
                raise ServiceError('The database was busy saving search results.') from error
            choices=jobs.choices(job['id'])
            eligible=routable(choices)
            if not eligible:
                if any(r['assessment']['eligible'] for r in choices):
                    jobs.update(job['id'],state='blocked',message='Matching releases need a different download client. Check Connections.')
                    return
                matches=[r for r in releases if r['assessment']['identityMatches']]
                reason='; '.join(dict.fromkeys(reason for r in matches for reason in r['assessment']['reasons']))[:240]
                message=('Matching copies found, but '+reason+'. ' if matches and reason else 'No matching copy found yet. ')
                if item['kind']=='movie':message=movie_blockers(choices) or message
                waits=[r['assessment'] for r in choices if r['assessment'].get('selectable') and r['assessment'].get('timingHeld')]
                if waits:
                    with db:
                        db.execute('BEGIN IMMEDIATE')
                        if superseded():return
                        if release_timing.read(db)!=item.get('_releaseDelays'):
                            jobs.update_in_transaction(job['id'],state='retrying',message='Release waiting periods changed. Checking again.')
                        else:
                            due=min((wait['eligibleAfter'] for wait in waits if 'eligibleAfter' in wait),default=None)
                            detail=next((r for w in waits if w.get('eligibleAfter')==due for r in w['reasons']),reason)
                            release_timing.hold(jobs,job['id'],detail+'. Stories on Hand checks again automatically.','age',due)
                    return
                jobs.update(job['id'],state='waiting',message=message+'Stories on Hand checks again automatically. An admin can choose another version.');return
            self.dispatch(db,job,eligible[0]['id'])
        except RequestsPaused:
            if superseded():return
            jobs.update(job['id'],state='paused',message='New downloads are paused. This request resumes automatically.')
        except ProfileUnavailable as error:
            if superseded():return
            jobs.update(job['id'],state='blocked',message=str(error))
        except ServiceError as error:
            if superseded():return
            self.events.record('engine.waiting',error,component='engine',action='search',job_id=job['id'],db=db)
            jobs.update(job['id'],state='waiting',message=str(error)+' Stories on Hand will retry automatically.')
        except Exception as error:
            if superseded():return
            self.events.record('engine.failed',error,component='engine',action='search',job_id=job['id'],db=db)
            # Record where it failed (never values) so "needs attention" is diagnosable.
            frame=traceback.extract_tb(error.__traceback__)[-1] if error.__traceback__ else None
            logging.getLogger('storiesonhand.engine').warning('Job %s blocked by %s at %s:%s',job['id'],type(error).__name__,Path(frame.filename).name if frame else '?',frame.lineno if frame else '?')
            jobs.update(job['id'],state='blocked',message='This request needs attention. Check Connections or choose a release.')

    def existing_path(self,path):
        root=Path(self.config['engine'].get('existing_root','/existing')).resolve()
        target=(root/path.lstrip('/')).resolve()
        if not target.is_relative_to(root):raise ServiceError('Existing library path is invalid.')
        return target

    def search(self,job_id,*,actor=None):
        with closing(self.connection()) as db:
            job=db.execute('SELECT * FROM acquisition_job WHERE id=? AND detached=0',(job_id,)).fetchone()
            if not job:raise ValueError('Request is no longer active.')
            if json.loads(job['unit']).get('_native'):raise ValueError('This chapter uses its verified public source directly. Choose another series source instead of an indexer release.')
            if self.item(db,job).get('provider')=='free-source':raise ValueError('This free edition comes directly from its publisher; it does not use indexer versions.')
            if job['state']=='expanded':raise ValueError('Choose an episode first.')
            item=self.ensure_runtime(db,job,self.with_profile(db,self.item(db,job)))
            job=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job_id,)).fetchone()
            self.reassess(db,job,item)
            video_guard.search(self,db,job,item,actor=actor)
            releases,responded=self.services.search(item,json.loads(job['unit']),broaden=True)
            Jobs(db).releases(job_id,releases)
            choices=Jobs(db).choices(job_id)
            return {'items':choices,'respondingProviders':responded,'matching':sum(r['assessment']['identityMatches'] for r in choices),
                    'recommended':sum(r['assessment']['eligible'] for r in choices),'downloadPreference':Jobs(db).preference()}

    def dispatch(self,db,job,release_id,manual=False,*,requested_by=None):
        if self.video_operation_busy(db,job['catalog_id']):raise ServiceError('Library files for this title are being reviewed. Retry after that operation finishes.')
        jobs=Jobs(db)
        if self.item(db,job).get('provider')=='free-source':raise ValueError('Free editions use their reviewed publisher download only.')
        if not jobs.enabled():raise RequestsPaused('Requests are paused.')
        if not self.permitted(db,job,self.item(db,job)):raise ValueError('Content restrictions prevent this download.')
        if job['unit_key']=='title' and self.item(db,job)['kind'] in ('manga','manhwa','webtoon'):
            raise ValueError('Choose a chapter source. One unverified archive cannot fulfill an entire illustrated series.')
        if job['state'] in ('downloading','importing','submitting','uncertain'):raise ValueError('A download is active. Stop it in the download client before choosing another copy.')
        row=db.execute('SELECT payload,rejected FROM acquisition_release WHERE id=? AND job_id=?',(release_id,job['id'])).fetchone()
        if not row:raise ValueError('Search again before selecting this release.')
        release=json.loads(row[0])
        if release.get('baselineOnly'):raise ValueError('This record describes an existing library copy. Search for a new version instead.')
        if row['rejected'] or release_management.fingerprint(release) in jobs.previous_failures(job['id']):
            raise ValueError('This version previously failed. Choose a different copy.')
        if release_management.blocked_release(db,job['id'],release_id):raise ValueError('This release is blocked. Choose a different copy.')
        if time.time()-release['fetched']>3600:raise ValueError('These results expired. Search again.')
        checked=self.with_profile(db,self.item(db,job))
        review=self.pending_year(db,job,release_id) if manual else None
        release['assessment']=self.reviewed_assessment(release,checked,job,review)
        if not release['assessment']['identityMatches']:raise ValueError('The title, author, year or episode does not match. This release cannot be sent automatically.')
        if not release['assessment'].get('selectable',True):raise ValueError('This version is unsafe or unsupported. Choose a different copy.')
        if not manual and not release['assessment']['eligible'] and not release['assessment'].get('timingHeld'):raise ValueError('This release does not meet the profile.')
        if json.loads(job['unit']).get('_upgrade'):
            from .upgrades import UpgradeMonitor
            if not UpgradeMonitor(self).eligible(db,job,release,self.with_profile(db,self.item(db,job))):
                raise ValueError('This version no longer improves the existing copy under the current upgrade policy.')
        if manual and not jobs.enabled():raise ValueError('Resume requests in Connections first.')
        active=db.execute("SELECT count(*) FROM acquisition_job WHERE detached=0 AND state IN ('downloading','importing','submitting','uncertain')").fetchone()[0]
        if active>=2:raise ValueError('Two downloads are already running. Try when a slot is free.')
        root=LibraryDelivery(self.config).folder(self.item(db,job))
        reserved=sum(3*int(json.loads(row[0]).get('size') or 0) for row in db.execute("SELECT r.payload FROM acquisition_job j JOIN acquisition_release r ON r.id=j.selected_release WHERE j.detached=0 AND j.state IN ('downloading','importing','submitting','uncertain')"))
        from .storage import require_free
        require_free(self.config,root,3*int(release['size'])+reserved,'this download and its verified copy')
        if json.loads(job['unit']).get('_upgrade'):
            from .upgrades import UpgradeMonitor
            UpgradeMonitor(self).prepare_dispatch(db,job,self.item(db,job))
        # Persist before the client call. An ambiguous timeout never resubmits.
        with db:
            db.execute('BEGIN IMMEDIATE')
            if self.video_operation_busy(db,job['catalog_id']):raise ServiceError('Library files for this title are being reviewed. Nothing was submitted.')
            live=self.current_job(db,job,checked)
            if not live or live['state'] in ('downloading','importing','submitting','uncertain'):raise JobChanged('The request changed before submission. No new download was started.')
            # A manager may have selected a different protocol during search.
            pending=db.execute('SELECT release_id FROM release_selection WHERE job_id=?',(job['id'],)).fetchone()
            if pending and (not manual or pending[0]!=release_id):return
            if requested_by is not None:
                from .upgrades import UpgradeMonitor
                if not UpgradeMonitor.check_actor(db,requested_by,self.item(db,live)):raise JobChanged('The account requesting this check no longer permits it. Nothing was submitted.')
            if not manual:
                from storiesonhand_core.release_timing import read, evaluate, hold
                from storiesonhand_core import movie_availability
                window_message = movie_availability.waiting(self.item(db, live), movie_availability.policy(db))
                if window_message:
                    hold(jobs,job['id'],window_message,'window')
                    return
                delay, due = evaluate(release, read(db))
                if delay:
                    hold(jobs,job['id'],delay+'. Stories on Hand checks again automatically.','age',due)
                    return
            if self.config.get('_video_only'):
                marker = db.execute('SELECT value FROM engine_setting WHERE key=?',
                                    (f"video-force:{job['id']}:{release_id}",)).fetchone() if manual and pending else None
                force = json.loads(marker[0]) if marker else None
                if review is not None and (not force or len(force)!=3 or force[2]!=review):
                    raise JobChanged('Year approval expired. Review this release again.')
                if force:
                    video_guard.manual_target(db,live,self.item(db,live),force[0])
                    if release_management.fingerprint(release)!=force[1]:
                        raise JobChanged('This release changed. Select it again.')
                video_guard.reserve(db,live,self.item(db,live),'submit',override=bool(force))
            if release_management.blocked_release(db,job['id'],release_id):raise JobChanged('This release was blocked before submission.')
            fresh_release=db.execute('SELECT payload,rejected FROM acquisition_release WHERE id=? AND job_id=?',(release_id,job['id'])).fetchone()
            if not fresh_release or fresh_release[1] or fresh_release[0]!=row[0]:raise JobChanged('The release changed. Search again before submitting.')
            if db.execute("SELECT count(*) FROM acquisition_job WHERE detached=0 AND state IN ('downloading','importing','submitting','uncertain')").fetchone()[0]>=2:raise ServiceError('Two downloads are already active.')
            unit=json.loads(job['unit']);unit.pop('_retryImport',None);unit.pop('_submissionReviewHold',None)
            if checked.get('_profileSignature'):unit['_profileAtSubmission']=checked['_profileSignature']
            unit.pop('_managedSeed',None)
            if self.config.get('_managed_seeds') and release.get('protocol')=='torrent':
                unit['_managedSeed']={'minutes':self.config['_seed_minutes'],'release':release_id}
            if manual:unit['_pickedManually']=True
            db.execute('UPDATE acquisition_job SET unit=? WHERE id=?',(json.dumps(unit),job['id']))
            # Consume the intent in the same commit as the crash marker. A
            # restart must never replay it after a client absence review.
            db.execute('DELETE FROM engine_setting WHERE key=?',(f"video-force:{job['id']}:{release_id}",))
            db.execute('DELETE FROM release_selection WHERE job_id=?',(job['id'],))
            jobs.update_in_transaction(job['id'],state='submitting',selected_release=release_id,message='Sending the selected release')
        try:
            client_id=self.services.submit(release,str(job['id'])+'-'+str(release_id))
        except SubmissionUncertain:
            jobs.update(job['id'],state='uncertain',message='The client did not confirm submission. Check it before retrying to avoid duplicates.');return
        except DownloadClientUnavailable:
            jobs.update(job['id'],state='blocked',
                        message='The download client could not verify the queue. Nothing was submitted. Check Connections, then retry the release.');return
        except ServiceError:
            current=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job['id'],)).fetchone()
            self.retry_failure(db,current,'The provider or client rejected this copy.');return
        except Exception:
            jobs.update(job['id'],state='uncertain',message='Submission needs an administrator to check the client before retrying.');return
        jobs.update(job['id'],state='downloading',client_id=client_id,progress=0,message='Downloading with '+client_id.split(':')[0])

    def reconnect_missing(self, job_id, release_id, actor_id):
        from storiesonhand_core.job_history import missing_transfer
        # A client read must never submit a release, stop another download or
        # hold a database write transaction while waiting on the network.
        with closing(self.connection()) as db:
            def eligible():
                actor=db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(actor_id,)).fetchone()
                if not actor or not actor[0] or actor[1] or actor[2] is not None:
                    raise PermissionError()
                row=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job_id,)).fetchone()
                if not row or not missing_transfer(row) or row['selected_release']!=release_id:
                    raise ValueError('Tracking changed. Refresh job history.')
                if self.video_operation_busy(db,row['catalog_id']) or not self.current_job(db,row,states=('blocked',)):
                    raise ValueError('Check automation, permissions and pending library work before reconnecting.')
                release=db.execute('SELECT payload FROM acquisition_release WHERE job_id=? AND id=? AND rejected=0',
                                   (job_id,release_id)).fetchone()
                receipt=db.execute('''SELECT first_seen FROM acquisition_client_observation
                    WHERE job_id=? AND client_id=? AND kind='missing' ''',(job_id,row['client_id'])).fetchone()
                if not release or not receipt or db.execute('SELECT 1 FROM acquisition_job WHERE id<>? AND client_id=? COLLATE NOCASE',
                                                           (job_id,row['client_id'])).fetchone():
                    raise ValueError('The original transfer could not be verified.')
                if db.execute('SELECT 1 FROM release_selection WHERE job_id=?',(job_id,)).fetchone():
                    raise ValueError('Another release was selected. Refresh job history.')
                item=self.item(db,row)
                return dict(row),release[0],receipt[0],tuple(item.get(k) for k in ('kind','ref','title','providerId'))

            before=eligible()
            job=before[0]
            release=json.loads(before[1])
            if release.get('protocol') not in ('torrent','usenet'):
                raise ValueError('This transfer needs manual review.')
            if job['client_id'].startswith('qbittorrent-shared:'):
                # Shared transfers have no owned tag. Bind the stored receipt to
                # the release before progress checks the client's unique row.
                expected=release.get('infoHash')
                if (release['protocol']!='torrent' or not isinstance(expected,str)
                        or not re.fullmatch(r'(?:[a-fA-F0-9]{40}|[a-fA-F0-9]{64})',expected)
                        or job['client_id'].lower()!='qbittorrent-shared:'+expected.lower()):
                    raise ValueError('The original shared torrent could not be verified.')
            else:
                found=self.services.recover_submission(release,f'{job_id}-{release_id}')
                if not found or found!=job['client_id']:
                    raise ValueError('No exact match in the client. Tracking stays blocked.')
            progress=self.download_progress(db,job)
            if progress.get('state') not in ('downloading','importing'):
                raise ValueError('The client could not confirm a usable transfer. Check its queue and history.')
            with db:
                db.execute('BEGIN IMMEDIATE')
                if eligible()!=before:
                    raise ValueError('The transfer changed. Refresh job history.')
                db.execute("DELETE FROM acquisition_client_observation WHERE job_id=?",(job_id,))
                db.execute("UPDATE acquisition_job SET state='downloading',message=?,updated=? WHERE id=?",
                           ('Original transfer confirmed. Tracking resumed.',now(),job_id))
            self.wake.set()

    def recover_submission(self,job_id,confirm_absent=False,*,release_id=None):
        if type(confirm_absent) is not bool:raise ValueError('Confirm whether the download is absent.')
        with self.worker_lock,closing(self.connection()) as db:
            job=db.execute("SELECT * FROM acquisition_job WHERE id=? AND detached=0 AND state='uncertain'",(job_id,)).fetchone()
            if not job:raise ValueError('This request does not have an unconfirmed submission.')
            if release_id is not None and (type(release_id) is not int or release_id!=job['selected_release']):
                raise ValueError('The selected release changed. Refresh before checking the client.')
            if not self.permitted(db,job,self.item(db,job)):raise ValueError('Content restrictions prevent recovery of this request.')
            lease=db.execute("SELECT value FROM engine_setting WHERE key='worker-lease'").fetchone()
            if lease and float(lease[0])>time.time():raise ValueError('The download worker is busy. Try again shortly.')
            row=db.execute('SELECT payload FROM acquisition_release WHERE id=? AND job_id=?',(job['selected_release'],job_id)).fetchone()
            if not row:raise ValueError('The original submission record needs administrator review.')
            identity=self.services.recover_submission(json.loads(row[0]),str(job_id)+'-'+str(job['selected_release']))
            # Recheck after the remote read: no stale or detached request may resume.
            db.execute('BEGIN IMMEDIATE')
            try:
                current=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job_id,)).fetchone()
                if not current or current['detached'] or current['state']!='uncertain' or any(current[k]!=job[k] for k in ('selected_release','unit','scope_key','language_key','client_id')):raise ValueError('The request changed. Refresh before trying again.')
                lease=db.execute("SELECT value FROM engine_setting WHERE key='worker-lease'").fetchone()
                if lease and float(lease[0])>time.time():raise ValueError('The download worker is busy. Try again shortly.')
                if not self.permitted(db,current,self.item(db,current),local_only=True):raise ValueError('Content restrictions prevent recovery of this request.')
                if identity and identity.startswith(('sabnzbd:', 'qbittorrent:')) and db.execute(
                        'SELECT 1 FROM acquisition_job WHERE id<>? AND client_id=?',(job_id,identity)).fetchone():
                    raise ServiceError('Another job already owns this download receipt.')
                # Older workers could leave an intent behind after a crash.
                db.execute('DELETE FROM release_selection WHERE job_id=?',(job_id,))
                if identity:
                    db.execute("UPDATE acquisition_job SET client_id=?,state='downloading',progress=0,message=?,updated=? WHERE id=?",(identity,'Existing download found. Tracking it without submitting again.',now(),job_id))
                    release_management.record(db,job_id,job['selected_release'],'grabbed');db.commit();self.wake.set()
                    return {'ok':True,'recovered':True,'message':'Existing download found. Tracking has resumed; nothing was submitted again.'}
                if confirm_absent:
                    unit=json.loads(current['unit'])
                    if unit.get('_pack'):unit['_submissionReviewHold']=True
                    db.execute("UPDATE acquisition_job SET client_id=NULL,selected_release=NULL,state='manual',unit=?,progress=0,message=?,updated=? WHERE id=?",(json.dumps(unit),'No matching download found; administrator confirmed the client was checked. Choose a version to continue.',now(),job_id));db.commit()
                    return {'ok':True,'recovered':False,'message':'Submission cleared for review. Choose a version or resume automatic selection when ready.'}
                db.rollback()
                return {'ok':False,'needsConfirmation':True,'message':'No matching job was found. Check the client queue and history yourself before clearing this submission. Nothing will download automatically.'}
            except Exception:db.rollback();raise

    def reviewed_assessment(self,release,item,job,review=None):
        from storiesonhand_core.acquisition import assess
        unit=json.loads(job['unit'])
        result=assess(release,item,unit)
        if review is None:return result
        year=result.get('yearReview')
        if not self.config.get('_video_only') or not year or review!=year['token']:
            raise ValueError('The year or release changed. Refresh and review the copy again.')
        # No edits to the catalog, job identity or future automatic matching.
        return assess(release,dict(item,releaseYears=[year['release']]),unit)

    def pending_year(self,db,job,release_id):
        row=db.execute('''SELECT value FROM engine_setting JOIN release_selection s
                          ON s.job_id=? AND s.release_id=? WHERE key=?''',
                       (job['id'],release_id,f"video-force:{job['id']}:{release_id}")).fetchone()
        marker=json.loads(row[0]) if row else []
        return marker[2] if len(marker)==3 else None

    def select(self,job_id,release_id,replace=False,*,actor=None,year_review=None):
        if year_review is not None and actor is None:raise PermissionError()
        with closing(self.connection()) as db:
            job=db.execute('SELECT * FROM acquisition_job WHERE id=? AND detached=0',(job_id,)).fetchone()
            if not job:raise ValueError('Request is no longer active.')
            jobs=Jobs(db)
            if not jobs.enabled():raise ValueError('Resume requests before selecting a version.')
            release=db.execute('SELECT payload,rejected FROM acquisition_release WHERE id=? AND job_id=?',(release_id,job_id)).fetchone()
            if not release:raise ValueError('Search again before choosing a version.')
            if release_management.blocked_release(db,job_id,release_id):raise ValueError('This release is blocked. Choose a different copy.')
            data=json.loads(release[0])
            data['assessment']=self.reviewed_assessment(data,self.with_profile(db,self.item(db,job)),job,year_review)
            if release['rejected'] or not data['assessment'].get('selectable',True):raise ValueError('This version failed or is unsupported. Choose a different copy.')
            if not data['assessment']['identityMatches']:raise ValueError('The title or episode does not match this request.')
            if time.time()-data['fetched']>3600:raise ValueError('The search results expired. Search again.')
            if job['state'] in ('downloading','importing') and not replace:raise ValueError('Confirm that you want to stop the current Stories on Hand download first.')
            if job['state'] in ('submitting','uncertain'):raise ValueError('Check the current submission in the download client first.')
            if job['selected_release']==release_id and job['state']=='downloading':raise ValueError('This version is already downloading.')
            with db:
                db.execute('BEGIN IMMEDIATE')
                if not self.current_job(db,job,states=(job['state'],)):
                    raise ValueError('The request changed. Refresh before selecting a release.')
                fresh=db.execute('SELECT payload,rejected FROM acquisition_release WHERE id=? AND job_id=?',(release_id,job_id)).fetchone()
                if not fresh or fresh[1] or fresh[0]!=release[0]:
                    raise ValueError('The release changed. Refresh before selecting a release.')
                pending=db.execute('SELECT release_id,replace_active FROM release_selection WHERE job_id=?',(job_id,)).fetchone()
                if pending and tuple(pending)!=(release_id,int(replace)):
                    raise ValueError('Another selection is pending. Refresh before choosing a version.')
                if actor is not None:
                    if pending or replace or not self.config.get('_video_only'):
                        raise ValueError('Refresh the current selection before forcing a download.')
                    video_guard.manual_target(db,job,self.item(db,job),actor)
                    if release_management.fingerprint(data) in jobs.previous_failures(job_id):
                        raise ValueError('This copy previously failed. Choose another release.')
                    if data.get('protocol') not in self.services.download_protocols():
                        raise ValueError('Configure the matching download client first.')
                if not pending:
                    db.execute('INSERT INTO release_selection VALUES(?,?,?)',(job_id,release_id,int(replace)))
                    db.execute('DELETE FROM engine_setting WHERE key GLOB ?', (f'video-force:{job_id}:*',))
                    if actor is not None:
                        db.execute('INSERT INTO engine_setting(key,value) VALUES(?,?)',
                                   (f'video-force:{job_id}:{release_id}',json.dumps([actor,release_management.fingerprint(data),year_review])))
        self.wake.set()

    def perform_selection(self,db,job,release_id,replace):
        job_id=job['id']
        if not self.permitted(db,job,self.item(db,job)):raise ValueError('Content restrictions prevent this download.')
        candidate=db.execute('SELECT payload,rejected FROM acquisition_release WHERE id=? AND job_id=?',(release_id,job_id)).fetchone()
        if not candidate:raise ValueError('Search again before switching.')
        if release_management.blocked_release(db,job_id,release_id):raise ValueError('This release is blocked. Choose a different copy.')
        release=json.loads(candidate[0])
        release['assessment']=self.reviewed_assessment(release,self.with_profile(db,self.item(db,job)),job,self.pending_year(db,job,release_id))
        if candidate['rejected'] or not release['assessment'].get('selectable',True):raise ValueError('Choose a different working version.')
        if not release['assessment']['identityMatches'] or time.time()-release['fetched']>3600:raise ValueError('The chosen version needs a fresh matching search.')
        reserved=sum(3*int(json.loads(row[0]).get('size') or 0) for row in db.execute("SELECT r.payload FROM acquisition_job j JOIN acquisition_release r ON r.id=j.selected_release WHERE j.id<>? AND j.detached=0 AND j.state IN ('downloading','importing','submitting','uncertain')",(job_id,)))
        from .storage import require_free
        require_free(self.config,LibraryDelivery(self.config).folder(self.item(db,job)),reserved+3*int(release['size']),'the new version')
        if job['state'] in ('downloading','importing'):
            if not replace:raise ValueError('Confirm that you want to stop the current Stories on Hand download first.')
            if job['selected_release']==release_id:raise ValueError('This version is already selected.')
            if release_management.blocked_release(db,job_id,release_id):raise ValueError('This release was blocked. The current download was kept.')
            if release['protocol']!='chapters' and release['protocol'] not in self.services.download_protocols():
                raise ValueError('No matching download client. The current download was kept.')
            self.services.stop_owned(job['client_id'])
            Jobs(db).update(job_id,state='manual',client_id=None)
            job=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job_id,)).fetchone()
        self.dispatch(db,job,release_id,manual=True)

    def missing_download(self,job):
        from .availability import video_import_present
        if not job['selected_release'] or not job['imported']:return False
        try:data=json.loads(job['imported'])
        except (ValueError,TypeError):return False
        return (isinstance(data,dict) and not data.get('existing') and isinstance(data.get('files'),list)
                and bool(data['files']) and not video_import_present(self.config,job['imported']))

    def import_retry_jobs(self,db,request_id):
        from .season_packs import SeasonPacks
        rows=db.execute("""SELECT j.* FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id
            JOIN catalog c ON c.id=j.catalog_id
            WHERE s.request_id=? AND j.detached=0 AND (j.state='blocked' OR
                (j.state='available' AND c.kind IN ('tv','anime','movie') AND j.unit_key NOT LIKE 'season-pack:%'))
            AND (j.client_id LIKE 'sabnzbd:%' OR j.client_id LIKE 'qbittorrent:%'
                OR j.client_id LIKE 'qbittorrent-shared:%' OR j.client_id LIKE 'suwayomi:%'
                OR (j.client_id IS NULL AND c.kind IN ('tv','anime') AND j.imported LIKE '%"packOwner"%'))
            ORDER BY j.id""",(request_id,)).fetchall()
        rows=SeasonRequests(db).selected_jobs(request_id,rows)
        return [row for row in rows if ((row['state']=='blocked' and row['client_id']) or self.missing_download(row))
                and (row['client_id'] or SeasonPacks.receipt(db,row,request_id))]

    def retry_import(self,db,request_id,*,actor_id=None,expected_created=None):
        """Resume only verified completed client jobs; never enqueue a new copy."""
        from storiesonhand_core.request_policy import allowed
        def actor_permitted(item):
            owner=db.execute('SELECT owner_id,created_at FROM request WHERE id=?',(request_id,)).fetchone()
            if not owner:return False
            if expected_created is not None and owner['created_at']!=expected_created:
                raise ValueError('Request changed. Refresh before retrying import.')
            actor=actor_id if actor_id is not None else owner[0]
            user=db.execute('SELECT disabled,merged_into,is_admin FROM gather_user WHERE id=?',(actor,)).fetchone()
            if not user or user['disabled'] or user['merged_into']:return False
            if actor!=owner[0] and not user['is_admin']:
                from storiesonhand_core.privileges import allowed
                from storiesonhand_core.library import Principal
                if not allowed(db,Principal(actor),'requests.manage'):return False
            policies=ContentPolicies(db)
            return policies.permits(policies.get(actor),item)
        with self.worker_lock:
            jobs=Jobs(db)
            if not jobs.enabled():raise ValueError('Requests are paused. Ask an administrator to resume them.')
            if not allowed(db,request_id):raise PermissionError('This request requires administrator approval.')
            lease=db.execute("SELECT value FROM engine_setting WHERE key='worker-lease'").fetchone()
            if lease and float(lease[0])>time.time():raise ValueError('The download worker is busy. Retry import shortly.')
            pending=self.import_retry_jobs(db,request_id)
            active=db.execute("SELECT count(*) FROM acquisition_job WHERE detached=0 AND state IN ('downloading','importing','submitting','uncertain')").fetchone()[0]
            if pending and active>=2:raise ValueError('Two downloads or imports are already active. Retry import when a slot is free.')
            selected=pending[:max(0,2-active)]
            from .season_packs import SeasonPacks
            reviewed_profiles={};packs={}
            for job in selected:
                item=self.item(db,job)
                if not actor_permitted(item) or not self.permitted(db,job,item):raise PermissionError('Content restrictions prevent this import.')
                checked=self.with_profile(db,item);captured=json.loads(job['unit']).get('_profileAtSubmission')
                reviewed_profiles[job['id']]=checked.get('_profileSignature')
                if captured and captured!=checked.get('_profileSignature'):
                    from storiesonhand_core.acquisition import assess
                    source=db.execute('SELECT payload FROM acquisition_release WHERE id=? AND job_id=?',(job['selected_release'],job['id'])).fetchone()
                    if not source:raise ValueError('The original selected copy needs administrator review.')
                    assessment=assess(json.loads(source[0]),checked,json.loads(job['unit']))
                    if not assessment.get('eligible',False):raise ValueError('The completed copy does not meet the current profile. Choose another version or restore the intended profile.')
                receipt=job
                if not job['client_id']:
                    receipt=SeasonPacks.receipt(db,job,request_id)
                    if not receipt or not self.current_job(db,receipt,checked,states=('expanded',)):
                        raise ValueError('The original pack is no longer available for this episode.')
                    packs[job['id']]=receipt
                try:progress=self.download_progress(db,receipt)
                except Exception:raise ValueError('The completed download could not be confirmed. Check the client before retrying import.') from None
                if progress.get('state')!='importing' or not progress.get('path'):
                    raise ValueError('The client has not confirmed a completed download. Check it before retrying import.')
            db.execute('BEGIN IMMEDIATE')
            try:
                lease=db.execute("SELECT value FROM engine_setting WHERE key='worker-lease'").fetchone()
                if lease and float(lease[0])>time.time():raise ValueError('The download worker is busy. Retry import shortly.')
                if not jobs.enabled():raise ValueError('Requests are paused. Ask an administrator to resume them.')
                if not allowed(db,request_id):raise PermissionError('This request requires administrator approval.')
                active=db.execute("SELECT count(*) FROM acquisition_job WHERE detached=0 AND state IN ('downloading','importing','submitting','uncertain')").fetchone()[0]
                if active+len(selected)>2:raise ValueError('Two downloads or imports are already active. Retry import when a slot is free.')
                for job in selected:
                    current=db.execute('''SELECT j.* FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id
                        JOIN request r ON r.id=s.request_id WHERE j.id=? AND s.request_id=?''',(job['id'],request_id)).fetchone()
                    if (not current or current['detached'] or not SeasonRequests(db).selected_jobs(request_id,[current])
                            or current['state']!=job['state'] or current['client_id']!=job['client_id']
                            or current['imported']!=job['imported']
                            or (current['state']=='available' and not self.missing_download(current))
                            or current['selected_release']!=job['selected_release'] or current['unit']!=job['unit']):
                        raise ValueError('The request changed. Refresh before retrying import.')
                    item=self.item(db,current)
                    if job['id'] in packs:
                        parent=packs[job['id']]
                        if (SeasonPacks.receipt(db,current,request_id)!=parent or not self.missing_download(current)
                                or not self.current_job(db,parent,item,states=('expanded',))):
                            raise ValueError('The original pack changed. Refresh before retrying import.')
                    if not actor_permitted(item) or not self.permitted(db,current,item,local_only=True):raise PermissionError('Content restrictions prevent this import.')
                    if reviewed_profiles[job['id']] and self.profile_signature(db,item)!=reviewed_profiles[job['id']]:raise ValueError('The profile changed while checking this import. Retry with the current settings.')
                for job in selected:
                    unit=json.loads(job['unit'])
                    if job['id'] in packs:
                        parent=packs[job['id']]
                        unit['_packRetry']={'receipt':hashlib.sha256(parent['client_id'].encode()).hexdigest(),
                                            'profile':reviewed_profiles[job['id']], 'request':request_id,
                                            'created':db.execute('SELECT created_at FROM request WHERE id=?',(request_id,)).fetchone()[0]}
                    else:unit['_retryImport']=True
                    if unit.get('_profileAtSubmission'):unit['_profileAtSubmission']=reviewed_profiles[job['id']]
                    db.execute("UPDATE acquisition_job SET state='importing',unit=?,progress=100,message=?,updated=? WHERE id=?",
                        (json.dumps(unit),'Retrying validation and import of the completed download. Existing files are kept.',now(),job['id']))
                db.commit()
            except Exception:db.rollback();raise
            self.wake.set()
            return len(selected)

    def download_progress(self, db, job):
        identity = job['client_id']
        selected = job['selected_release']
        if not selected or not identity.startswith(('sabnzbd:', 'qbittorrent:', 'qbittorrent-shared:')):
            return self.services.progress(identity)
        row = db.execute('SELECT payload FROM acquisition_release WHERE id=? AND job_id=?',
                         (selected, job['id'])).fetchone()
        if not row:
            return {'state': 'blocked', 'message': 'The selected release no longer belongs to this job.'}
        release = json.loads(row[0])
        return self.services.progress(identity, f"{job['id']}-{selected}", release.get('infoHash'))

    def recover_pack_episode(self,db,job,retry):
        from .season_packs import SeasonPacks
        try:
            item=self.with_profile(db,self.item(db,job))
            parent=SeasonPacks.receipt(db,job)
            if (not parent or not SeasonPacks.still_requested(db,job)
                    or not self.missing_download(job) or retry['profile']!=item['_profileSignature']
                    or hashlib.sha256(parent['client_id'].encode()).hexdigest()!=retry['receipt']
                    or not self.current_job(db,parent,item,states=('expanded',))
                    or not self.current_job(db,job,item,states=('importing',))):
                raise JobChanged('Pack recovery is no longer current.')
            progress=self.download_progress(db,parent)
            if progress.get('state')!='importing' or not progress.get('path'):
                raise JobChanged('The completed pack could not be confirmed.')
            SeasonPacks(self).import_pack(db,parent,progress['path'],item,recovery=job)
        except Exception as error:
            # This child never owns the download. Do not stop it, search for
            # another release, or leave a failed recovery in the worker loop.
            with db:
                if not db.in_transaction:db.execute('BEGIN IMMEDIATE')
                current=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job['id'],)).fetchone()
                if current==job:
                    if not isinstance(error,JobChanged):
                        self.events.record('import.failed',error,action='import',job_id=job['id'],db=db)
                    unit=json.loads(job['unit']);unit.pop('_packRetry')
                    db.execute('UPDATE acquisition_job SET unit=? WHERE id=?',(json.dumps(unit),job['id']))
                    Jobs(db).update_in_transaction(job['id'],state='blocked',message='Pack recovery needs review. Existing files were kept.')

    def poll(self,db,job):
        if self.video_operation_busy(db,job['catalog_id']):return
        if (job['client_id'] or '').startswith(('public:','native-chapter:')):return
        unit=json.loads(job['unit'])
        if unit.get('_packRetry') and job['client_id'] is None:
            return self.recover_pack_episode(db,job,unit['_packRetry'])
        jobs=Jobs(db);retry_import=bool(unit.get('_retryImport'))
        try:
            if not self.permitted(db,job,self.item(db,job),allow_blocked=not retry_import):
                try:self.services.stop_owned(job['client_id'])
                except ServiceError:pass
                jobs.update(job['id'],state='blocked',message='Content restrictions prevent this request. Existing files were kept.');return
            try:
                progress=self.download_progress(db, job)
            except DownloadNotPresent:
                client_observation.observe(db,job,'missing')
                return
            except (ServiceError,requests.RequestException,ValueError):
                client_observation.observe(db,job,'unreachable')
                return
            current=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job['id'],)).fetchone()
            if self.video_operation_busy(db,job['catalog_id']):return
            if (not current or current['detached'] or current['state'] not in ('downloading','importing')
                    or current['client_id']!=job['client_id'] or current['selected_release']!=job['selected_release']):return
            if not self.permitted(db,current,self.item(db,current),allow_blocked=not retry_import):
                jobs.update(job['id'],state='blocked',message='Content restrictions prevent this request. Existing files were kept.');return
            job=current
            client_observation.clear(db,job)
            observed_hash=progress.pop('_observedHash',None)
            if observed_hash and '_managedSeed' in unit:
                policy=unit['_managedSeed']
                if policy.get('hash', observed_hash)!=observed_hash:
                    jobs.update(job['id'],state='blocked',message='Torrent identity changed. Review the client.')
                    return
                policy['hash']=observed_hash
                with db:
                    if not db.execute('UPDATE acquisition_job SET unit=? WHERE id=? AND unit=? AND detached=0',
                                      (json.dumps(unit),job['id'],job['unit'])).rowcount:return
            source=progress.pop('path',None)
            if retry_import and (progress.get('state')!='importing' or not source):
                jobs.update(job['id'],state='blocked',message='The completed download could not be confirmed. Check the client before retrying import.');return
            jobs.update(job['id'],**progress)
            if progress['state']=='failed':
                reason='The download client reported a failed copy.'
                if progress.get('message')=='SABnzbd could not complete this copy.':
                    reason='SABnzbd could not complete this copy.'
                self.retry_failure(db,job,reason)
                return
            if progress['state']=='importing' and source:
                job=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job['id'],)).fetchone()
                item=self.with_profile(db,self.item(db,job))
                captured_profile=json.loads(job['unit']).get('_profileAtSubmission')
                if captured_profile and captured_profile!=item.get('_profileSignature'):raise JobChanged('The selected profile or destination changed after submission. Review this completed download before import.')
                configuration=json.dumps(self.config.get('engine',{}),sort_keys=True)
                @contextmanager
                def publish():
                    with self.publication_guard(db,job,item,states=('importing',),allow_blocked=not retry_import,require_enabled=retry_import):
                        if json.dumps(self.config.get('engine',{}),sort_keys=True)!=configuration:raise JobChanged('Library configuration changed. The download was kept.')
                        yield
                cancelled=lambda:not self.current_job(db,job,item,states=('importing',),allow_blocked=not retry_import,require_enabled=retry_import)
                if json.loads(job['unit']).get('_pack'):
                    from .season_packs import SeasonPacks
                    try:SeasonPacks(self).import_pack(db,job,source,item)
                    except JobChanged:return
                    except InvalidDownload as error:
                        self.events.record('import.rejected',error,action='import',job_id=job['id'],db=db)
                        if retry_import:jobs.update(job['id'],state='blocked',message='The completed pack failed validation. Existing files were kept; choose another version explicitly.')
                        else:self.retry_failure(db,job,'The season pack did not contain the verified requested episodes.')
                    except Exception as error:
                        self.events.record('import.failed',error,action='import',job_id=job['id'],db=db)
                        jobs.update(job['id'],state='blocked',message='Pack import needs attention; individual episode searches can continue. Existing files were kept.')
                    return
                selected=db.execute('SELECT payload FROM acquisition_release WHERE id=?',(job['selected_release'],)).fetchone()
                if selected:
                    release_metadata=json.loads(selected[0]);assessment=release_metadata.get('assessment',{})
                    item['_expectedResolution']=assessment.get('resolution')
                    if assessment.get('maximumSizeGB'):item['_maximumSizeGB']=assessment['maximumSizeGB']
                    if assessment.get('sizeLimits'):item['_minimumSizeBytes']=assessment['sizeLimits']['minimum']
                    item['_release']={'qualityTitle':assessment.get('quality'),'qualityFull':assessment.get('quality'),
                        'customFormats':[row['name'] for row in assessment.get('customFormats',[])],
                        'releaseGroup':release_metadata.get('releaseGroup'),'editionTags':release_metadata.get('edition')}
                try:files=self.import_chapter(job,source,item,cancelled=cancelled,publication_guard=publish) if source.startswith('suwayomi:') else self.import_files(job,source,item,cancelled=cancelled,publication_guard=publish)
                except JobChanged:raise
                except InvalidDownload as error:
                    self.events.record('import.rejected',error,action='import',job_id=job['id'],db=db)
                    message='The downloaded file did not match or failed validation.'
                    if isinstance(error, DownloadLanguageMismatch):
                        message = {
                            'Subtitles in the request language could not be verified': 'Full subtitles in the requested language could not be verified.',
                            'Downloaded audio is in a different language': 'The requested audio track was missing.',
                            'The requested audio language could not be verified': 'The audio language could not be verified.',
                        }.get(str(error), 'This copy does not provide the requested audio or subtitle language.')
                    if retry_import:jobs.update(job['id'],state='blocked',message=message+' Existing files were kept; choose another version explicitly.')
                    else:self.retry_failure(db,job,message)
                    return
                except Exception as error:
                    self.events.record('import.failed',error,action='import',job_id=job['id'],db=db)
                    jobs.update(job['id'],state='blocked',message='The download is ready, but its location, space or import needs attention. Existing files were kept.');return
                shared=LibraryDelivery(self.config).enabled
                with publish():jobs.update(job['id'],state='available',progress=100,imported=json.dumps({'existing':False,'root':'library' if shared else 'test','files':files}),message='Ready in your library' if shared else 'Ready in your Stories on Hand test library')
                if shared and item['kind']=='audiobook' and hasattr(self,'audiobookshelf_refresh'):
                    try:self.audiobookshelf_refresh()
                    except Exception as error:self.events.record('audiobook.failed',error,component='audiobookshelf',action='audiobookshelf')
        except JobChanged as error:
            with db:
                db.execute('BEGIN IMMEDIATE')
                current=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job['id'],)).fetchone()
                if current and not current['detached'] and current['state'] in ('downloading','importing') and all(current[k]==job[k] for k in ('unit','scope_key','language_key','selected_release','client_id')):
                    jobs.update(job['id'],state='blocked',message=str(error))
        except Exception:
            jobs.update(job['id'],message='Waiting for the client or file validation. No existing media was changed.')

    def import_chapter(self,job,source,item,*,cancelled=None,publication_guard=None):
        delivery=LibraryDelivery(self.config);root=delivery.root;unit=json.loads(job['unit'])
        if not unit.get('_native') and (type(unit.get('chapterId')) is not int or unit['chapterId']<=0
                or source!='suwayomi:'+str(unit['chapterId'])):
            raise ServiceError('The completed chapter does not match the requested chapter. No file was imported.')
        folder=delivery.destination(item,dict(job),chapter=True);folder.mkdir(parents=True,exist_ok=True)
        target=folder/('Chapter '+str(unit['number']).zfill(6)+' - '+str(unit['chapterId'])+'.cbz')
        if target.exists():
            self.validate_file(target,'comic')
            if unit.get('_native') and not self.native_chapters.source_matches(target,unit['_native']):raise ServiceError('An existing chapter file needs review. It was kept and was not marked ready.')
        if not target.exists():
            temp=folder/('.gather-'+uuid.uuid4().hex+'.cbz')
            if unit.get('_native'):
                temp=folder/('.stories-chapter-'+str(job['id'])+'-'+uuid.uuid4().hex+'.cbz')
            url=None if unit.get('_native') else self.config['services']['suwayomi']['url'].rstrip('/')+'/api/v1/chapter/'+str(unit['chapterId'])+'/download'
            try:
                if unit.get('_native'):
                    staging=(self.database.parent/'native-chapters').resolve();candidate=Path(source).resolve()
                    if not candidate.is_file() or not candidate.is_relative_to(staging):raise ServiceError('Invalid native chapter staging path.')
                    registry=candidate.parent/'import-candidate.json'
                    with registry.open('x',encoding='utf-8') as record:json.dump({'candidate':str(temp.resolve())},record)
                    with candidate.open('rb') as input_file,temp.open('xb') as output:shutil.copyfileobj(input_file,output,1024*1024)
                else:
                    with requests.get(url,stream=True,timeout=(3,30),allow_redirects=False) as response:
                        if response.status_code!=200:raise ServiceError('Chapter archive unavailable.')
                        total=0
                        with temp.open('xb') as f:
                            for chunk in response.iter_content(1024*1024):
                                total+=len(chunk)
                                if total>256*1024**2:raise ServiceError('Chapter archive is too large.')
                                f.write(chunk)
                self.validate_file(temp,'comic')
                # Validate as a comic archive before publishing under the final name.
                with ZipFile(temp) as archive:
                    if not any(Path(i.filename).suffix.lower() in ('.jpg','.jpeg','.png','.webp') for i in archive.infolist()):raise ServiceError('Chapter contains no images.')
                if item['kind'] in ('manhwa','webtoon'):
                    from .comic_pages import paginate
                    paged=temp.with_name(temp.stem+'-pages.cbz')
                    try:
                        paginate(temp,paged,metadata={'Series':item['title'],'Title':unit.get('name'),'Number':unit.get('number'),'Writer':', '.join(item.get('authors',[])),'LanguageISO':item.get('language')},cancelled=cancelled)
                        os.replace(paged,temp)
                    finally:paged.unlink(missing_ok=True)
                if cancelled and cancelled():raise JobChanged('This chapter import was canceled. The source was kept.')
                with publication_guard() if publication_guard else nullcontext():
                    delivery.check_writable(target);os.link(temp,target)
            finally:temp.unlink(missing_ok=True)
        if cancelled and cancelled():raise JobChanged('This chapter import was canceled. The source was kept.')
        with publication_guard() if publication_guard else nullcontext():delivery.check_writable(target)
        return [str(target.relative_to(root))]

    @staticmethod
    def sample_extra(path,item):
        from storiesonhand_core.acquisition import normalize
        name=normalize(path.stem);title=normalize(item['title'])
        if item['kind'] not in ('movie','tv','anime') or 'sample' not in name.split():return False
        if name=='sample':return title!='sample'
        match=re.search(r'(?<!\w)'+re.escape(title)+r'(?!\w)',name) if title and 'sample' in title.split() else None
        return not match or 'sample' in (name[:match.start()]+' '+name[match.end():]).split()

    @staticmethod
    def check_series_file(path, item):
        from storiesonhand_core.acquisition import series_prefix_matches
        from storiesonhand_core.episode_identity import PAIR
        if item['kind'] != 'tv':
            return
        marker = PAIR.search(path.stem)
        if marker:
            prefix = path.stem[:marker.start()].strip(' ._-')
            if prefix and not series_prefix_matches(prefix, item):
                raise InvalidDownload('The filename identifies a different series or premiere year. The source was kept.')

    def import_files(self,job,source,item,*,public_source=None,local_source=None,local_mount='downloads',cancelled=None,publication_guard=None,preview=False,review_digest=None,verified_pack_span=None,pack_target=None,filename_preset=""):
        # Every source path must resolve inside its approved mount.
        from .download_paths import resolve,job_client,fingerprint,manual_source_mounts
        mapping_signature=fingerprint(self.config)
        if public_source is not None:
            root=(self.database.parent/'public-downloads').resolve();source=Path(public_source).resolve()
            if item.get('provider')!='free-source' or not source.is_relative_to(root) or not source.is_file():raise ServiceError('Public edition staging location is invalid.')
        elif local_source is not None:
            root=manual_source_mounts(self.config).get(local_mount)
            if root is None:raise ServiceError('The selected import mount is unavailable.')
            source=Path(local_source).resolve()
        else:root,source=resolve(self.config,job_client(job),source)
        if not source.is_relative_to(root) or not source.exists():raise ServiceError('Download is not available for validation.')
        caller_guard=publication_guard
        @contextmanager
        def checked_publication():
            with caller_guard() if caller_guard else nullcontext():
                if fingerprint(self.config)!=mapping_signature or (local_source is not None and manual_source_mounts(self.config).get(local_mount)!=root):
                    raise JobChanged('Source path settings changed. Review the file before importing.')
                yield
        publication_guard=checked_publication
        extensions={'.mkv','.mp4','.avi','.m4v'} if item['kind'] in ('movie','tv','anime') else {'.m4b','.mp3','.flac'} if item['kind']=='audiobook' else {'.epub','.pdf','.cbz'}
        from .season_packs import pack_files
        files=[]
        for path in pack_files(source) if source.is_dir() else (source,):
            if path.suffix.lower() in extensions and not path.is_symlink() and path.is_file() and not self.sample_extra(path,item):
                files.append(path)
                if len(files)>300:
                    raise ServiceError('This pack needs manual review.')
        if not files:raise InvalidDownload('No supported files were found.')
        if item['kind'] in ('movie','tv','anime') and len(files)!=1:raise ServiceError('This pack contains multiple videos and needs manual review.')
        audio_records=[]
        video_source=files[0] if item['kind'] in ('movie','tv','anime') else None
        item=dict(item)
        if item['kind']=='movie':
            from storiesonhand_core.video_editions import matches as edition_matches,info,wanted
            filename_evidence=info(video_source.stem,item)
            if filename_evidence['cuts'] and not edition_matches(video_source.stem,item):raise InvalidDownload('The downloaded filename identifies a different movie edition.')
            if wanted(item)!='any' and not filename_evidence['cuts']:
                selected_id=dict(job).get('selected_release')
                with closing(self.connection()) as source_db:
                    selected=source_db.execute('SELECT payload FROM acquisition_release WHERE id=? AND job_id=?',(selected_id,job['id'])).fetchone() if selected_id else None
                if not selected or not edition_matches(json.loads(selected[0]).get('title',''),item,declared=json.loads(selected[0]).get('edition')):
                    raise InvalidDownload('The requested movie edition cannot be verified from this filename or selected release.')
            item['editionTags']=filename_evidence['text'] or item.get('_release',{}).get('editionTags','')
        validated={}
        for file in sorted(files):
            validated[file]=file.lstat()
            if not file.resolve().is_relative_to(root):raise ServiceError('Download contains an unsafe path.')
            if item['kind'] in ('tv','anime'):
                from storiesonhand_core.episode_identity import matches as episode_matches
                unit=json.loads(job['unit'])
                if unit.get('episode') and not episode_matches(file.stem,unit,anime=item['kind']=='anime',allow_opaque=True,verified_pack_span=verified_pack_span):
                    raise InvalidDownload('The downloaded filename identifies a different or multiple episode. The source was kept.')
                self.check_series_file(file, item)
            record=self.validate_file(file,item['kind'],item)
            if item['kind']=='audiobook':audio_records.append(record)
            elif video_source:
                streams=(record or {}).get('streams',[])
                video=next((s for s in streams if s.get('codec_type')=='video'),{})
                audio=next((s for s in streams if s.get('codec_type')=='audio'),{})
                height=video.get('height',0)
                item['_namingMetadata']={'videoCodec':video.get('codec_name',''),
                    'dynamicRange':{'smpte2084':'HDR','arib-std-b67':'HLG'}.get(video.get('color_transfer'),''),
                    'videoBitDepth':video.get('bits_per_raw_sample') or '',
                    'audioCodec':audio.get('codec_name',''),'audioChannels':audio.get('channel_layout') or audio.get('channels',''),
                    'quality':str(height)+'p' if type(height) is int and height>0 else '',
                    'audioLanguages':sorted({s.get('tags',{}).get('language') for s in streams if s.get('codec_type')=='audio' and s.get('tags',{}).get('language')}),
                    'subtitleLanguages':sorted({s.get('tags',{}).get('language') for s in streams if s.get('codec_type')=='subtitle' and s.get('tags',{}).get('language')})}
        if audio_records:
            from storiesonhand_core.reading_identity import validate_audio_set
            try:validate_audio_set(audio_records,item)
            except ValueError as error:raise InvalidDownload(str(error)) from None
        if item['kind'] in ('movie','tv','anime'):
            for file in list(files):files.extend(path for path,code in self.subtitle_files(file))
        delivery=LibraryDelivery(self.config);test=delivery.root
        if (audio_records and item.get('_readingProfile',{}).get('convertM4b') and
                any(file.suffix.lower()!='.m4b' for file in files)):
            if preview or review_digest is not None:
                raise ServiceError('This source would need audiobook conversion. Choose a ready M4B or use the existing audiobook import workflow.')
            from .audio_conversion import convert
            destination=delivery.destination(item,dict(job),direct=True)
            return convert(self,delivery,destination,job,item,sorted(files),audio_records,validated,cancelled,publication_guard)
        reviewing=preview or review_digest is not None
        destination=delivery.destination(item,dict(job),**({'preview':True} if reviewing else {}))
        # Resolve the configured folder first. Only this reviewed copy uses
        # the selected filename rules, including its subtitle sidecars.
        if filename_preset:
            from storiesonhand_core.naming import video_presets
            if not reviewing or item['kind'] not in ('movie','tv','anime'):
                raise ValueError('Filename presets require a reviewed video match.')
            delivery.naming=video_presets()[filename_preset]
        targets={file:destination/delivery.filename(file,item,dict(job),video_source=video_source,
                                                   **({'reviewed':True} if reviewing else {})) for file in files}
        if pack_target is not None:
            recorded=pack_target
            if (recorded.get('root')!=('library' if delivery.enabled else 'test')
                    or recorded.get('files')!=[str(target.relative_to(delivery.root)) for target in targets.values()]):
                raise JobChanged('The original episode destination changed.')
        if audio_records:
            from storiesonhand_core.audiobook_order import tagged_order,path_sequence,agrees_with_tags
            ordered_files=sorted(files)
            order=tagged_order(audio_records)
            if not order:
                names=path_sequence(tuple((root,file.relative_to(root)) for file in ordered_files))
                order=names if agrees_with_tags(names,audio_records) else ()
            if len({disc for disc,_ in order})>1:
                # Separate discs often reuse the same filenames. Preserve verified
                # order in the library, without editing tags or copying media twice.
                for file,(disc,track) in zip(ordered_files,order):
                    original=targets[file].name
                    suffix=original[len(file.stem):] if original.startswith(file.stem) else file.suffix
                    targets[file]=destination/f'Disc {disc:02} - Track {track:02}{suffix.lower()}'
                files=[file for _,file in sorted(zip(order,ordered_files))]
            if len({target.name.casefold() for target in targets.values()})!=len(targets):
                raise InvalidDownload('Audiobook parts would share a filename. Provide complete disc and track numbers. The source was kept.')
        if reviewing:
            from .manual_match import file_plan
            plan=file_plan(delivery,root,destination,files,validated,item,job,video_source,targets=targets)
            if preview:return plan
            if plan['digest']!=review_digest:
                raise JobChanged('The source, selected item or destination changed. Preview this import again.')
        hardlinks=False;nfo=None
        if not reviewing and item['kind'] in ('movie','tv','anime'):
            with closing(sqlite3.connect(self.database)) as settings:
                if settings.execute("SELECT 1 FROM sqlite_master WHERE name='engine_setting'").fetchone():
                    row=settings.execute("SELECT value FROM engine_setting WHERE key='video-hardlink-imports'").fetchone();hardlinks=bool(row and row[0]=='true')
                    if self.config.get('_managed_seeds') and job_client(job)=='qbittorrent':
                        hardlinks=True
                    from . import video_nfo
                    if video_nfo.enabled(settings):
                        nfo=video_nfo.document(item,json.loads(dict(job).get('unit') or '{}'))
        from .storage import require_free
        space_path=delivery.folder(item,preview=True) if reviewing else delivery.folder(item)
        if reviewing:
            while space_path.is_relative_to(delivery.root) and space_path!=delivery.root and not space_path.is_dir():space_path=space_path.parent
        require_free(self.config,space_path,0 if hardlinks else sum(f.stat().st_size for f in files),'a verified library import')
        if reviewing:
            with publication_guard():
                if (cancelled and cancelled()) or destination.resolve()!=destination:
                    raise JobChanged('This import or its destination changed. Preview it again.')
                delivery.check_writable(destination)
                destination.mkdir(parents=True,exist_ok=True)
        else:destination.mkdir(parents=True,exist_ok=True)
        imported=[]
        for file in files:
            target=targets[file]
            before=validated.get(file) or file.lstat()
            current=file.lstat()
            if (file.is_symlink() or not os.path.samestat(before,current) or before.st_size!=current.st_size
                    or before.st_mtime_ns!=current.st_mtime_ns or before.st_ctime_ns!=current.st_ctime_ns):
                raise ServiceError('The download changed after validation.')
            if target.exists():
                if reviewing:raise ServiceError('A destination file already exists. It was kept; preview again.')
                if target.is_symlink() or target.stat().st_size!=file.stat().st_size:raise ServiceError('A different file already exists; nothing was replaced.')
                if not target.samefile(file):
                    with target.open('rb') as old,file.open('rb') as new:
                        if hashlib.file_digest(old,'sha256').digest()!=hashlib.file_digest(new,'sha256').digest():raise ServiceError('A different file already exists; nothing was replaced.')
            else:
                # Copy by default. Explicit video hardlinks preserve source names
                # and bytes; this application never edits published media in place.
                temp=destination/('.gather-'+uuid.uuid4().hex)
                owned=None
                def remember_created(info):
                    nonlocal owned
                    owned=info
                try:
                    linked=False
                    if hardlinks:
                        try:
                            from .seeding import stage_link
                            stage_link(file,temp)
                            linked=True;owned=before
                        except OSError as error:
                            if error.errno not in (errno.EXDEV,errno.EPERM,errno.EACCES,errno.EROFS,errno.ENOSYS,errno.ENOTSUP,getattr(errno,'EOPNOTSUPP',errno.ENOTSUP)):raise
                    if linked:
                        after=file.stat()
                        if (before.st_dev,before.st_ino,before.st_size,before.st_mtime_ns)!=(after.st_dev,after.st_ino,after.st_size,after.st_mtime_ns) or not temp.samefile(file):raise ServiceError('The source changed before its verified hardlink was published.')
                        staged=temp.lstat()
                    else:
                        if hardlinks:require_free(self.config,destination,before.st_size,'a verified library copy')
                        staged=copy_verified(file, temp, before, on_created=remember_created)
                    if cancelled and cancelled():raise JobChanged('This import was canceled. Download sources were kept.')
                    with publication_guard() if publication_guard else nullcontext():
                        if reviewing and destination.resolve()!=destination:
                            raise JobChanged('The destination changed. The source was kept.')
                        delivery.check_writable(target)
                        current=temp.lstat()
                        if (not os.path.samestat(current,staged) or current.st_size!=staged.st_size
                                or current.st_mtime_ns!=staged.st_mtime_ns or current.st_ctime_ns!=staged.st_ctime_ns):
                            raise ServiceError('The verified file changed before publication.')
                        os.link(temp,target,follow_symlinks=False)
                    if nfo and file==video_source:
                        # A pre-existing or recovered video is never retroactively
                        # assigned a companion. Only the successful new-link path writes.
                        try:video_nfo.publish(delivery,target,temp,nfo,publication_guard,self.database)
                        except JobChanged:raise
                        except (OSError,ValueError,ServiceError,sqlite3.Error) as error:
                            self.events.record('metadata.sidecar_failed',error,action='import',job_id=dict(job).get('id'))
                finally:
                    if owned is not None:
                        try:
                            if os.path.samestat(temp.lstat(),owned):
                                temp.unlink()
                        except FileNotFoundError:pass
            if cancelled and cancelled():raise JobChanged('This import was canceled. Download sources were kept.')
            with publication_guard() if publication_guard else nullcontext():delivery.check_writable(target)
            imported.append(str(target.relative_to(test)))
        return imported

    @staticmethod
    def subtitle_files(file):
        result=[]
        # Square brackets in Arr quality tags are literal filename characters.
        from glob import escape
        for path in file.parent.glob(escape(file.stem)+'.*'):
            if path.is_symlink() or not path.is_file() or path.suffix.lower() not in ('.srt','.vtt','.ass'):continue
            code=next((code for token in path.name[len(file.stem)+1:].split('.')[:-1] if (code:=language(token))),None)
            if not code or path.stat().st_size>16*1024**2:continue
            try:text=path.read_text(encoding='utf-8-sig')
            except (UnicodeError,OSError):continue
            if '-->' not in text and not (path.suffix.lower()=='.ass' and '[Events]' in text):continue
            result.append((path,code))
        return result

    @staticmethod
    def validate_file(file,kind,item=None,*,inherit_fds=()):
        from defusedxml import ElementTree
        if file.stat().st_size<100:raise InvalidDownload('The downloaded file is empty.')
        if (item or {}).get('_maximumSizeGB') and file.stat().st_size>item['_maximumSizeGB']*1024**3:
            raise InvalidDownload('The downloaded file exceeds the selected file limit.')
        if file.stat().st_size<(item or {}).get('_minimumSizeBytes',0):raise InvalidDownload('The downloaded file is below the selected quality size minimum.')
        if file.suffix.lower() in ('.epub','.cbz'):
            try:
                with ZipFile(file) as archive:
                    info=archive.infolist()
                    if len(info)>50000 or sum(i.file_size for i in info)>8*1024**3 or any(i.file_size>256*1024**2 or '..' in Path(i.filename).parts for i in info):raise InvalidDownload('Archive exceeds validation limits.')
                    if file.suffix.lower()=='.epub' and archive.read('mimetype').strip()!=b'application/epub+zip':raise InvalidDownload('Not a valid EPUB.')
                    if file.suffix.lower()=='.epub' and item:
                        if archive.getinfo('META-INF/container.xml').file_size>65536:raise InvalidDownload('EPUB metadata is too large.')
                        container=ElementTree.fromstring(archive.read('META-INF/container.xml'))
                        rootfile=container.find('.//{urn:oasis:names:tc:opendocument:xmlns:container}rootfile')
                        if rootfile is None:raise InvalidDownload('EPUB package metadata is missing.')
                        if archive.getinfo(rootfile.get('full-path','')).file_size>2*1024**2:raise InvalidDownload('EPUB metadata is too large.')
                        metadata=ElementTree.fromstring(archive.read(rootfile.get('full-path','')))
                        if item.get('_language'):
                            languages={language(value.text) for value in metadata.findall('.//{http://purl.org/dc/elements/1.1/}language')}-{None}
                            if item['_language']['language'] not in languages:raise DownloadLanguageMismatch('The EPUB language does not match this request or is not declared.')
                        from storiesonhand_core.reading_identity import validate_package
                        try:validate_package({'title':metadata.findtext('.//{http://purl.org/dc/elements/1.1/}title',''),
                            'authors':[v.text or '' for v in metadata.findall('.//{http://purl.org/dc/elements/1.1/}creator')],
                            'isbn':[v.text or '' for v in metadata.findall('.//{http://purl.org/dc/elements/1.1/}identifier')]},item)
                        except ValueError as error:raise InvalidDownload(str(error)) from None
                    if file.suffix.lower()=='.cbz' and not any(Path(i.filename).suffix.lower() in ('.jpg','.jpeg','.png','.webp') for i in info):raise InvalidDownload('Comic contains no images.')
            except (BadZipFile,KeyError,ValueError,ElementTree.ParseError):raise InvalidDownload('The archive could not be validated.') from None
        elif file.suffix.lower()=='.pdf':
            with file.open('rb') as f:
                if not f.read(8).startswith(b'%PDF-'):raise InvalidDownload('Not a valid PDF.')
        else:
            r=subprocess.run(['ffprobe','-v','error','-protocol_whitelist','file','-format_whitelist','mov,matroska,webm,avi,mp3,flac,aac,ogg,wav',
                '-probesize','5000000','-analyzeduration','5000000','-show_entries','format=duration:format_tags=album,artist,album_artist,track,disc,title:stream=codec_type,codec_name,width,height,color_transfer,bits_per_raw_sample,channels,channel_layout:stream_tags=language,title:stream_disposition=forced,comment','-of','json',str(file)],capture_output=True,text=True,timeout=30,
                **({'pass_fds':inherit_fds} if inherit_fds else {}))
            if r.returncode:raise InvalidDownload('Media validation failed.')
            data=json.loads(r.stdout)
            if float(data.get('format',{}).get('duration',0))<(0.25 if kind=='audiobook' else 30):raise InvalidDownload('Media is too short.')
            expected='video' if kind in ('movie','tv','anime') else 'audio'
            if not any(s.get('codec_type')==expected for s in data.get('streams',[])):raise InvalidDownload('Expected media stream is missing.')
            variant=(item or {}).get('_variant') or (item or {}).get('_requestOptions',{}).get('variant')
            if expected=='video' and variant:
                stream=next(s for s in data['streams'] if s.get('codec_type')=='video')
                width=stream.get('width',0);height=stream.get('height',0)
                if not width or not height or ((width>=3200 or height>=1800)!=(variant=='4k')):
                    raise InvalidDownload('The measured video resolution does not match the requested HD/4K variant.')
            checked=dict(item or {})
            if kind in ('movie','tv','anime'):checked['_externalSubtitles']=[code for path,code in Engine.subtitle_files(file) if 'forced' not in path.stem[len(file.stem):].casefold().split('.')]
            try:verify_streams(data.get('streams',[]),checked)
            except ValueError as error:raise DownloadLanguageMismatch(str(error)) from None
            resolution=(item or {}).get('_expectedResolution')
            threshold={2160:(3200,1800),1080:(1600,900),720:(1000,600),576:(650,450),480:(600,350)}.get(resolution)
            if expected=='video' and threshold and not any(s.get('codec_type')=='video' and (s.get('width',0)>=threshold[0] or s.get('height',0)>=threshold[1]) for s in data.get('streams',[])):
                raise InvalidDownload('Downloaded video is below the selected resolution.')
            return data
