"""Bounded opt-in upgrades; retiring earlier owned files needs separate consent."""
import json
from storiesonhand_core import release_management, release_timing
from . import video_guard
import time
from pathlib import Path
from storiesonhand_core.acquisition import Jobs,assess
from storiesonhand_core.quality_policy import better,policy,can_improve


def usable_upgrade(db,job,release):
    key=release_management.fingerprint(release)
    return not release_management.is_blocked(db,key) and not db.execute(
        'SELECT 1 FROM acquisition_release WHERE job_id=? AND fingerprint=? AND (rejected=1 OR id=?)',
        (job['id'],key,job['selected_release'])).fetchone()


class UpgradeMonitor:
    def __init__(self,engine):self.engine=engine

    @staticmethod
    def check_schema(db):
        db.execute('''CREATE TABLE IF NOT EXISTS acquisition_upgrade_check(
            job_id INTEGER PRIMARY KEY REFERENCES acquisition_job(id) ON DELETE CASCADE,
            requested_by INTEGER NOT NULL,requested REAL NOT NULL)''')

    @staticmethod
    def request_checks(db,principal,identities):
        """Caller owns its authorization transaction; requests never do remote work."""
        UpgradeMonitor.check_schema(db)
        db.execute("DELETE FROM acquisition_upgrade_check WHERE NOT EXISTS(SELECT 1 FROM acquisition_job j WHERE j.id=job_id AND j.detached=0 AND j.state='available')")
        outstanding={row[0] for row in db.execute('SELECT job_id FROM acquisition_upgrade_check')}
        chosen=set(identities)
        if len(chosen-outstanding)+len(outstanding)>500:raise ValueError('Up to 500 upgrade checks can wait at once. Let the current checks finish first.')
        db.executemany('''INSERT INTO acquisition_upgrade_check VALUES(?,?,?) ON CONFLICT(job_id)
            DO UPDATE SET requested_by=excluded.requested_by''',[(identity,principal.id,time.time()) for identity in chosen])

    @staticmethod
    def check_actor(db,identity,item=None):
        if identity is None:return True
        from storiesonhand_core.library import Principal
        from storiesonhand_core.privileges import allows
        if not allows(db,Principal(identity,True,False),'requests.manage'):return False
        if item is None:return True
        if db.execute("SELECT 1 FROM sqlite_master WHERE name='blocked_title'").fetchone() and db.execute('SELECT 1 FROM blocked_title WHERE ref=?',(item.get('ref'),)).fetchone():return False
        from storiesonhand_core.content_policy import ContentPolicies
        policies=ContentPolicies(db)
        return policies.permits(policies.get(identity),item)

    @staticmethod
    def previous(db,job_id):
        row=db.execute('SELECT previous FROM acquisition_upgrade WHERE job_id=?',(job_id,)).fetchone()
        return json.loads(row[0]) if row and row[0] else None

    def verify_baseline(self,imported,item,quality):
        """Measure only the current owned files in the active delivery root."""
        options=self.engine.config.get('engine',{})
        shared=options.get('import_mode')=='shared-library'
        if imported.get('existing') or imported.get('root')!=('library' if shared else 'test'):return False
        location=options.get('library_root') if shared else options.get('test_library','/testing')
        if not location or not Path(location).is_absolute():return False
        all_files=imported.get('files')
        current=imported.get('currentFiles',all_files)
        if (not isinstance(all_files,list) or not isinstance(current,list) or not current
                or any(not isinstance(p,str) or not p for p in all_files)
                or any(not isinstance(p,str) or not p for p in current)
                or not set(current)<=set(all_files)):return False
        try:
            root=Path(location).resolve()
            videos=0
            for name in dict.fromkeys(current):
                relative=Path(name)
                if relative.anchor or '..' in relative.parts:return False
                path=root/relative
                if path.resolve()!=path or not path.is_relative_to(root) or not path.is_file():return False
                if path.suffix.lower() in ('.mkv','.mp4','.m4v','.avi'):
                    self.engine.validate_file(path,item['kind'],dict(item,_expectedResolution=quality.get('resolution')))
                    videos+=1
            return videos>0
        except Exception:return False

    def eligible(self,db,job,release,item):
        old=self.previous(db,job['id'])
        if not old:return True
        baseline=db.execute('SELECT payload FROM acquisition_release WHERE id=? AND job_id=?',(old['selected_release'],job['id'])).fetchone()
        if not baseline:return False
        from storiesonhand_core.quality_policy import baseline as baseline_quality
        return better(item.get('_quality',{}),baseline_quality(item.get('_quality',{}),assess(json.loads(baseline[0]),item,json.loads(job['unit']))),release['assessment'])

    def prepare_dispatch(self,db,job,item):
        """Capture replacement identities only when a better copy will be sent."""
        old=self.previous(db,job['id'])
        if not old:return
        from .video_library_actions import VideoLibraryActions,digest
        from .library_removal import fingerprint
        actions=VideoLibraryActions(self.engine,db)
        if actions.policy()['replaceUpgrades'] and not old.get('fingerprints'):
            imported=json.loads(old['imported'])
            try:
                actions._idle([actions.root/p for p in imported['files']])
                old['fingerprints']={p:{'fingerprint':fingerprint(actions._path(p)),'sha256':digest(actions._path(p))} for p in imported['files']}
            except Exception:old['fingerprints']={}
            with db:db.execute('UPDATE acquisition_upgrade SET previous=? WHERE job_id=?',(json.dumps(old),job['id']))

    def queue_feed(self,db,job,releases):
        """Queue a verified better RSS candidate; this method never searches or submits."""
        jobs=Jobs(db)
        if not jobs.enabled() or not jobs.feed_enabled() or job['state']!='available' or self.engine.video_operation_busy(db,job['catalog_id']):return False
        unit=json.loads(job['unit'])
        if unit.get('manual') or unit.get('_pickedManually') or unit.get('_upgrade'):return False
        item=self.engine.item(db,job)
        if item.get('kind') not in ('movie','tv','anime') or not self.engine.permitted(db,job,item):return False
        item=self.engine.with_profile(db,item)
        if not policy(item.get('_quality',{}))['upgrades']:return False
        guarded=self.engine.config.get('_video_only')
        if guarded and video_guard.feed_waiting(db,job,item,unit):return False
        baseline=db.execute('SELECT payload FROM acquisition_release WHERE id=? AND job_id=?',(job['selected_release'],job['id'])).fetchone()
        imported=json.loads(job['imported'] or '{}')
        if not baseline or imported.get('existing') or not imported.get('files'):return False
        from storiesonhand_core.quality_policy import baseline as baseline_quality
        previous=baseline_quality(item['_quality'],assess(json.loads(baseline[0]),item,unit))
        if not can_improve(item['_quality'],previous):return False
        candidates=[dict(r,assessment=assess(r,item,unit)) for r in releases[:20]]
        candidates=[r for r in candidates if better(item['_quality'],previous,r['assessment'])]
        candidates=[r for r in candidates if usable_upgrade(db,job,r)]
        if not candidates:return False
        if not self.verify_baseline(imported,item,previous):return False
        db.execute('BEGIN IMMEDIATE')
        try:
            current=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job['id'],)).fetchone()
            if (not current or current['detached'] or current['state']!='available' or current['unit']!=job['unit']
                    or current['selected_release']!=job['selected_release'] or current['imported']!=job['imported']
                    or current['updated']!=job['updated'] or current['client_id']!=job['client_id']
                    or db.execute('SELECT 1 FROM release_selection WHERE job_id=?',(job['id'],)).fetchone()
                    or release_timing.read(db)!=item.get('_releaseDelays')
                    or not jobs.enabled() or not jobs.feed_enabled() or self.engine.video_operation_busy(db,job['catalog_id']) or self.engine.profile_signature(db,self.engine.item(db,current))!=item['_profileSignature']
                    or not self.engine.permitted(db,current,self.engine.item(db,current),local_only=True)):db.rollback();return False
            if guarded and video_guard.feed_waiting(db,current,self.engine.item(db,current),unit):
                db.rollback()
                return False
            # Store choices only after the final checks, in the same transaction as the upgrade.
            candidates=[r for r in candidates if usable_upgrade(db,job,r)]
            if not candidates:
                db.rollback()
                return False
            for release in candidates:
                jobs.record_release(job['id'],release)
            old={k:job[k] for k in ('imported','selected_release','client_id')}
            db.execute('INSERT INTO acquisition_upgrade(job_id,next_check,previous,message) VALUES(?,?,?,?) ON CONFLICT(job_id) DO UPDATE SET previous=excluded.previous,next_check=excluded.next_check,message=excluded.message',
                (job['id'],time.time()+900,json.dumps(old),'A better release was found in the feed; earlier files are kept.'))
            db.execute("UPDATE acquisition_job SET state='retrying',unit=?,message=? WHERE id=?",(json.dumps(dict(unit,_upgrade=True)),'Checking a better new release; the current copy is retained.',job['id']))
            db.commit()
        except Exception:db.rollback();raise
        self.engine.wake.set();return True

    def settle(self,db):
        # A failed/blocked upgrade restores the usable copy instead of making a
        # fulfilled request look missing. Uncertain submissions remain quarantined.
        rows=db.execute('''SELECT j.* FROM acquisition_job j JOIN acquisition_upgrade u ON u.job_id=j.id
            WHERE u.previous IS NOT NULL AND j.state NOT IN ('downloading','importing','submitting','uncertain','retrying') LIMIT 20''').fetchall()
        for job in rows:
            old=self.previous(db,job['id']);unit=json.loads(job['unit']);unit.pop('_upgrade',None)
            with db:
                if job['state']=='available':
                    fresh=json.loads(job['imported'] or '{}');prior=json.loads(old['imported'])
                    fresh['currentFiles']=list(fresh.get('files',[]))
                    replaced=False
                    from .video_library_actions import VideoLibraryActions
                    actions=VideoLibraryActions(self.engine,db)
                    if actions.policy()['replaceUpgrades']:
                        try:replaced=actions.replace_upgrade(job,self.engine.item(db,job),old,dict(job))
                        except Exception:pass # A changed/playing/unavailable file is retained.
                    if not replaced and fresh.get('root')==prior.get('root') and fresh.get('existing')==prior.get('existing'):
                        fresh['files']=list(dict.fromkeys([*fresh.get('files',[]),*prior.get('files',[])]))
                        db.execute('UPDATE acquisition_job SET imported=? WHERE id=?',(json.dumps(fresh),job['id']))
                    elif replaced:db.execute('UPDATE acquisition_job SET imported=? WHERE id=?',(json.dumps(fresh),job['id']))
                    message='Better copy ready; verified earlier owned files were retired.' if replaced else 'Better copy ready; the previous files were kept.'
                else:
                    db.execute("UPDATE acquisition_job SET state='available',imported=?,selected_release=?,client_id=?,progress=100,message=? WHERE id=?",
                               (old['imported'],old['selected_release'],old.get('client_id'),'Existing copy kept; upgrade will be checked later.',job['id']))
                    message='Existing copy kept; no verified upgrade completed.'
                db.execute('UPDATE acquisition_job SET unit=? WHERE id=?',(json.dumps(unit),job['id']))
                db.execute('UPDATE acquisition_upgrade SET previous=NULL,next_check=?,message=? WHERE job_id=?',(time.time()+21600,message,job['id']))

    def refresh_one(self,db):
        if not Jobs(db).enabled():return
        self.settle(db)
        self.check_schema(db)
        with db:db.execute("DELETE FROM acquisition_upgrade_check WHERE NOT EXISTS(SELECT 1 FROM acquisition_job j WHERE j.id=job_id AND j.detached=0 AND j.state='available')")
        held=tuple(sorted(self.engine.video_held_catalogs(db)));placeholders=','.join('?' for _ in held) or '-1'
        explicit=db.execute('''SELECT j.*,q.requested_by FROM acquisition_upgrade_check q JOIN acquisition_job j ON j.id=q.job_id
            WHERE NOT EXISTS(SELECT 1 FROM engine_setting WHERE key IN
                ('wanted-removed:missing:'||j.id,'wanted-removed:cutoff:'||j.id))
            AND j.catalog_id NOT IN ('''+placeholders+''') ORDER BY q.requested,j.id LIMIT 20''',held).fetchall()
        row=next((candidate for candidate in explicit if not self.engine.video_operation_busy(db,candidate['catalog_id'])),None)
        requested_by=row['requested_by'] if row else None
        rss=Jobs(db).feed_enabled();stamp=time.time()
        if rss and row is None:
            feed=self.engine.release_feed
            healthy=bool(feed.sources) and all(s['id'] in feed.cache and stamp-feed.checked.get(s['id'],0)<1800 for s in feed.sources)
            fallback=db.execute("SELECT value FROM engine_setting WHERE key='upgrade-fallback-next'").fetchone()
            if healthy or fallback and float(fallback[0])>stamp:return
        if db.execute("SELECT count(*) FROM acquisition_job WHERE detached=0 AND state IN ('downloading','importing','submitting','uncertain')").fetchone()[0]>=2:return
        if row is None:
            pending=db.execute('''SELECT j.* FROM acquisition_job j LEFT JOIN acquisition_upgrade u ON u.job_id=j.id
                WHERE j.detached=0 AND j.state='available' AND j.selected_release IS NOT NULL
                AND NOT EXISTS(SELECT 1 FROM engine_setting WHERE key IN
                    ('wanted-removed:missing:'||j.id,'wanted-removed:cutoff:'||j.id))
                AND j.catalog_id NOT IN ('''+placeholders+''')
                AND coalesce(u.next_check,0)<=? ORDER BY coalesce(u.next_check,0),j.id LIMIT 20''',(*held,time.time())).fetchall()
            row=next((candidate for candidate in pending if not self.engine.video_operation_busy(db,candidate['catalog_id'])),None)
        if not row:return
        if requested_by is not None:
            with db:db.execute('DELETE FROM acquisition_upgrade_check WHERE job_id=?',(row['id'],))
            if not self.check_actor(db,requested_by,self.engine.item(db,row)):return
        stamp=time.time()
        with db:db.execute('''INSERT INTO acquisition_upgrade(job_id,next_check) VALUES(?,?)
            ON CONFLICT(job_id) DO UPDATE SET next_check=excluded.next_check''',(row['id'],stamp+(86400 if rss else 21600)))
        item=self.engine.item(db,row)
        if item['kind'] not in ('movie','tv','anime') or not self.engine.permitted(db,row,item):return
        imported=json.loads(row['imported'] or '{}')
        # Unknown/external file qualities are not invented from a catalog match.
        if imported.get('existing') or not imported.get('files'):return
        item=self.engine.with_profile(db,item)
        if not policy(item.get('_quality',{}))['upgrades']:return
        item=self.engine.ensure_runtime(db,row,item)
        if requested_by is None and item['kind']=='movie':
            from storiesonhand_core import movie_availability
            if movie_availability.waiting(item,movie_availability.policy(db)):return
        row=db.execute('SELECT * FROM acquisition_job WHERE id=?',(row['id'],)).fetchone()
        unit=json.loads(row['unit'])
        if unit.get('manual') or unit.get('_pickedManually'):return
        baseline=db.execute('SELECT payload FROM acquisition_release WHERE id=? AND job_id=?',(row['selected_release'],row['id'])).fetchone()
        if not baseline:return
        from storiesonhand_core.quality_policy import baseline as baseline_quality
        old=baseline_quality(item['_quality'],assess(json.loads(baseline[0]),item,unit))
        if not can_improve(item['_quality'],old):return
        if not self.verify_baseline(imported,item,old):return
        if rss and requested_by is None:
            with db:db.execute("INSERT INTO engine_setting VALUES('upgrade-fallback-next',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",(str(stamp+3600),))
        if (not self.check_actor(db,requested_by,self.engine.item(db,row)) or not self.engine.current_job(db,row,item,states=('available',))
                or self.engine.video_operation_busy(db,row['catalog_id'])):return
        if db.execute('SELECT 1 FROM release_selection WHERE job_id=?',(row['id'],)).fetchone():return
        guarded=self.engine.config.get('_video_only')
        if guarded and video_guard.feed_waiting(db,row,item,unit):return
        video_guard.search(self.engine,db,row,item)
        releases,_=self.engine.services.search(item,unit)
        upgrades=[r for r in releases if better(item['_quality'],old,r['assessment'])]
        if not upgrades:return
        jobs=Jobs(db)
        previous={key:row[key] for key in ('imported','selected_release','client_id')}
        with db:
            db.execute('BEGIN IMMEDIATE')
            live=db.execute('SELECT * FROM acquisition_job WHERE id=?',(row['id'],)).fetchone()
            if (not live or live['detached'] or live['state']!='available' or live['selected_release']!=row['selected_release']
                    or live['unit']!=row['unit'] or live['imported']!=row['imported'] or not jobs.enabled()
                    or live['client_id']!=row['client_id'] or live['updated']!=row['updated']
                    or db.execute('SELECT 1 FROM release_selection WHERE job_id=?',(row['id'],)).fetchone()
                    or release_timing.read(db)!=item.get('_releaseDelays')
                    or not self.check_actor(db,requested_by,self.engine.item(db,live))
                    or self.engine.video_operation_busy(db,row['catalog_id'])
                    or self.engine.profile_signature(db,self.engine.item(db,live))!=item['_profileSignature']
                    or not self.engine.permitted(db,live,self.engine.item(db,live),local_only=True)):return
            if guarded and video_guard.feed_waiting(db,live,self.engine.item(db,live),unit,after_search=True):return
            # Only this search's results may be dispatched. Old choices can remain visible.
            failed=jobs.previous_failures(row['id'])
            fresh={jobs.record_release(row['id'],r) for r in upgrades
                   if release_management.fingerprint(r) not in failed and usable_upgrade(db,live,r)}
            choices=[r for r in jobs.choices(row['id']) if r['id'] in fresh and better(item['_quality'],old,r['assessment'])]
            if not choices:
                db.rollback()
                return
            db.execute('UPDATE acquisition_upgrade SET previous=?,message=? WHERE job_id=?',(json.dumps(previous),'Checking a better copy; existing files retained.',row['id']))
            db.execute('UPDATE acquisition_job SET unit=? WHERE id=?',(json.dumps(dict(unit,_upgrade=True)),row['id']))
        current=db.execute('SELECT * FROM acquisition_job WHERE id=?',(row['id'],)).fetchone()
        if requested_by is None:self.engine.dispatch(db,current,choices[0]['id'])
        else:self.engine.dispatch(db,current,choices[0]['id'],requested_by=requested_by)
