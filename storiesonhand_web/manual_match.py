"""Review a single unmatched staging file before copying it to a Wanted item."""
import hashlib
import json
import os
from subprocess import TimeoutExpired
import re
import time

from itsdangerous import BadData, URLSafeTimedSerializer

from .operations import IMPORT_IN_PROGRESS, MISSING, REVIEWED_IMPORT_MESSAGE, ManualImport, visible, unit_label
from .public_imports import import_state_signature
from .services import ServiceError


def digest(value):
    return hashlib.sha256(json.dumps(value,ensure_ascii=True,sort_keys=True,default=str).encode()).hexdigest()


def job_fingerprint(job):
    return digest([job[key] for key in ('id','catalog_id','unit_key','unit','scope_key','language_key',
        'state','selected_release','client_id','updated')])


def file_plan(delivery,root,destination,files,validated,item,job,video_source,*,targets=None):
    """Summarize exactly what the same importer will publish. No files are written."""
    if len(files)>25:
        raise ValueError('Review one source file with at most 24 associated subtitle files.')
    library=delivery.root
    if destination.resolve()!=destination or not destination.is_relative_to(library):
        raise ValueError('Choose a direct, approved library destination.')
    entries=[];signed=[];seen=set()
    for file in sorted(files):
        current=file.lstat()
        original=validated.get(file)
        if file.is_symlink() or not file.is_file() or (original is not None and
                (not os.path.samestat(original,current) or original.st_size!=current.st_size
                 or original.st_mtime_ns!=current.st_mtime_ns or original.st_ctime_ns!=current.st_ctime_ns)):
            raise ValueError('A source file changed during review. Preview it again.')
        validated[file]=current
        target=targets[file] if targets is not None else destination/delivery.filename(file,item,dict(job),video_source=video_source,reviewed=True)
        relative=target.relative_to(library).as_posix()
        normalized=relative.casefold()
        if normalized in seen:
            raise ValueError('Two files would produce the same destination name. Separate them before importing.')
        seen.add(normalized)
        delivery.check_writable(target)
        if target.exists() or target.is_symlink():
            raise ValueError('A file already occupies the proposed library name. Nothing was replaced.')
        entries.append({'source':file.relative_to(root).as_posix(),'destination':relative,'bytes':current.st_size})
        signed.append([entries[-1],current.st_dev,current.st_ino,current.st_mtime_ns,current.st_ctime_ns])
    return {'files':entries,'shared':delivery.enabled,'digest':digest([str(root),str(library),signed])}


def claim(db,actor,review,job_id):
    if db.execute("""UPDATE bulk_import_batch SET state='executing',message=? WHERE id=? AND actor_id=?
                    AND state='preview' AND expires_at>=?""",
                  (REVIEWED_IMPORT_MESSAGE,review['batch'],actor.id,time.time())).rowcount!=1:
        raise ValueError('This staging preview expired. Scan the folder again.')
    if db.execute("""UPDATE bulk_import_item SET job_id=?,detail=? WHERE batch_id=? AND ordinal=?
                     AND match_state IN ('unmatched','ambiguous')""",
                  (job_id,REVIEWED_IMPORT_MESSAGE,review['batch'],review['ordinal'])).rowcount!=1:
        raise ValueError('The staged file is no longer eligible. Scan the folder again.')


def complete(db,review):
    row=db.execute("""UPDATE bulk_import_item SET match_state='imported',detail=?
                      WHERE batch_id=? AND ordinal=? AND detail=?""",
                   ('Imported. The source file was kept.',review['batch'],review['ordinal'],REVIEWED_IMPORT_MESSAGE))
    batch=db.execute("""UPDATE bulk_import_batch SET state='complete',imported_count=1,message=?
                        WHERE id=? AND state='executing' AND message=?""",
                     ('Imported the reviewed match. The original staging file was kept.',review['batch'],REVIEWED_IMPORT_MESSAGE))
    if row.rowcount!=1 or batch.rowcount!=1:
        raise ServiceError('The import record changed. Verify the proposed library path before trying again.')


def recover(db,batch_id=None):
    # Caller holds the bulk file lock. Change only a reviewed reservation,
    # never queued or unrelated manual imports, and never delete any bytes.
    where=' AND b.id=?' if batch_id is not None else ''
    args=(batch_id,) if batch_id is not None else ()
    targets=[tuple(row) for row in db.execute("""SELECT b.id,i.job_id FROM bulk_import_batch b JOIN bulk_import_item i
                          ON i.batch_id=b.id WHERE b.state='executing' AND b.message=? AND i.detail=?"""+where,
                          (REVIEWED_IMPORT_MESSAGE,REVIEWED_IMPORT_MESSAGE,*args))]
    for identity,job_id in targets:
        db.execute("""UPDATE acquisition_job SET message=?
                      WHERE id=? AND state='manual' AND message=?""",
                   ('Reviewed import interrupted. Check the library copy and preview again.',job_id,REVIEWED_IMPORT_MESSAGE))
        db.execute("UPDATE bulk_import_batch SET state='failed',message=? WHERE id=?",
                   ('This reviewed import did not finish. No source files were removed.',identity))


class ReviewedImport:
    def __init__(self,engine,secret):
        self.engine=engine
        self.importer=ManualImport(engine)
        self.signer=URLSafeTimedSerializer(secret,salt='unmatched-staging-import-v1')

    def source(self,db,actor,batch_id,ordinal):
        self.importer.administrator(db,actor)
        if not re.fullmatch('[a-f0-9]{32}',batch_id) or type(ordinal) is not int or not 0<=ordinal<1000:
            raise ValueError('Choose a file from a bulk import preview.')
        row=db.execute("""SELECT b.mount,i.relative_path FROM bulk_import_item i
            JOIN bulk_import_batch b ON b.id=i.batch_id
            WHERE b.id=? AND b.actor_id=? AND b.state='preview' AND b.expires_at>=?
              AND i.ordinal=? AND i.match_state IN ('unmatched','ambiguous')""",
            (batch_id,actor.id,time.time(),ordinal)).fetchone()
        if not row:
            raise ValueError('This file preview expired or is no longer unmatched. Scan the folder again.')
        mount,relative=row
        _,path=self.importer.resolve(relative,mount)
        if path.is_symlink() or not path.is_file():
            raise ValueError('The original staging file is missing or no longer eligible.')
        return mount,relative,path

    @staticmethod
    def compatible(path,kind,unit):
        suffix=path.suffix.lower()
        if kind in ('movie','tv','anime'):
            if suffix not in ('.mkv','.mp4','.m4v','.avi'):return False
            return kind=='movie' or (type(unit.get('season')) is int and unit['season']>=0 and type(unit.get('episode')) is int and unit['episode']>=1 and
                unit.get('episodeEnd') is None and not unit.get('_pack'))
        if kind=='book':return suffix in ('.epub','.pdf')
        if kind=='audiobook':return suffix in ('.m4b','.mp3','.flac')
        return False

    @staticmethod
    def available(job):
        return (not job['detached'] and job['client_id'] is None and job['state'] in MISSING
                and job['state'] not in ('queued','searching','retrying')
                and job['message'] not in IMPORT_IN_PROGRESS)

    def choices(self,db,actor,batch_id,ordinal,query):
        _,_,path=self.source(db,actor,batch_id,ordinal)
        if not isinstance(query,str) or len(query)>120:raise ValueError('Search by title or episode.')
        words=query.strip().lower().split()
        if len(words)>8:raise ValueError('Use a shorter title or episode search.')
        rows=db.execute("""SELECT j.*,c.title,c.kind,c.metadata FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id
                          WHERE j.detached=0 AND j.client_id IS NULL AND j.state IN ('waiting','failed','blocked','manual','paused')
                          ORDER BY c.title COLLATE NOCASE,j.unit_key,j.id""")
        results=[]
        for row in rows:
            unit=unit_label(row['unit_key']) or ''
            searchable=' '.join((row['title'],row['unit_key'],unit)).lower()
            if (not self.available(row) or not all(word in searchable for word in words)
                or not self.compatible(path,row['kind'],json.loads(row['unit'])) or not visible(db,actor,row['metadata'])):
                continue
            results.append({'jobId':row['id'],'title':row['title'],'kind':row['kind'],'unit':unit})
            if len(results)==26:break
        return {'items':results[:25],'hasMore':len(results)>25}

    def preview(self,db,actor,batch_id,ordinal,job_id,filename_preset=""):
        if type(job_id) is not int or not 0<job_id<2**63:raise ValueError('Choose an available Wanted item.')
        mount,relative,path=self.source(db,actor,batch_id,ordinal)
        job=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job_id,)).fetchone()
        if not job or not self.available(job):raise ValueError('Choose an idle item from Wanted.')
        if self.engine.video_operation_busy(db,job['catalog_id']):
            raise ValueError('A library file operation is still running for this title.')
        from .season_packs import covers_active_pack
        if covers_active_pack(db,job):raise ValueError('A season pack is still managing that episode.')
        item=self.engine.with_profile(db,self.engine.item(db,job))
        if not visible(db,actor,item) or not self.engine.permitted(db,job,item,local_only=True):raise PermissionError()
        if not self.compatible(path,item['kind'],json.loads(job['unit'])):raise ValueError('The file type does not match this Wanted item.')
        from storiesonhand_core.naming import video_presets
        if filename_preset != '' and (item['kind'] not in ('movie','tv','anime')
                or not isinstance(filename_preset,str) or filename_preset not in video_presets()):
            raise ValueError('Choose a video filename preset.')
        routing=import_state_signature(self.engine,db,job['catalog_id']).hex()
        try:
            plan=self.engine.import_files(dict(job),None,item,local_source=path,local_mount=mount,preview=True,filename_preset=filename_preset)
        except (OSError,TimeoutError,TimeoutExpired):
            raise ServiceError('The staged file or destination could not be checked. No file was imported.') from None
        actual=self.source(db,actor,batch_id,ordinal)
        if actual[:2]!=(mount,relative) or routing!=import_state_signature(self.engine,db,job['catalog_id']).hex():
            raise ValueError('Import settings changed. Preview this match again.')
        proof={'actor':actor.id,'batch':batch_id,'ordinal':ordinal,'jobId':job_id,'job':job_fingerprint(job),
               'routing':routing,'digest':plan.pop('digest'),'filenamePreset':filename_preset}
        plan.update(title=item['title'],unit=unit_label(job['unit_key']),preview=self.signer.dumps(proof))
        return plan

    def execute(self,db,actor,batch_id,ordinal,token):
        from .bulk_library import bulk_file_lock
        if not isinstance(token,str) or len(token)>2048:raise ValueError('Preview the match before importing.')
        try:review=self.signer.loads(token,max_age=600)
        except BadData:raise ValueError('The match preview expired. Preview the file again.') from None
        if (review['actor'],review['batch'],review['ordinal'])!=(actor.id,batch_id,ordinal):
            raise ValueError('This preview does not belong to the selected file.')
        with bulk_file_lock(self.engine.database) as held:
            if not held:raise ServiceError('Another library file operation is finishing. Retry shortly.')
            mount,relative,_=self.source(db,actor,batch_id,ordinal)
            try:files=self.importer.run(db,actor,relative,review['jobId'],mount,review=review)
            except Exception:
                with db:
                    db.execute('BEGIN IMMEDIATE')
                    recover(db,batch_id)
                raise
        return {'files':files,'message':'Imported the reviewed match. The original staging file was kept.'}
