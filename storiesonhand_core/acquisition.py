"""Native request jobs and release decisions; no dependency on another manager."""
from datetime import datetime, timezone
import json
import re
import time
import unicodedata
from .episode_identity import episode_count
from .languages import LanguagePreferences,policy_key,assess_language
from . import chapter_scope,release_management
from .seasons import SCHEMA as SEASON_SCHEMA,SeasonRequests,fingerprint,includes_unit

SCHEMA='''
CREATE TABLE IF NOT EXISTS request_tv_refresh(request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,revision TEXT NOT NULL);
PRAGMA foreign_keys=ON;
CREATE TABLE IF NOT EXISTS acquisition_job(
 id INTEGER PRIMARY KEY, request_id INTEGER, catalog_id INTEGER NOT NULL,
 unit_key TEXT NOT NULL, unit TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'queued',
 message TEXT NOT NULL DEFAULT '', selected_release INTEGER, client_id TEXT,
 progress REAL NOT NULL DEFAULT 0, imported TEXT, updated TEXT NOT NULL,
 detached INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS acquisition_catalog_unit ON acquisition_job(catalog_id,unit_key);
CREATE INDEX IF NOT EXISTS acquisition_native_number ON acquisition_job(catalog_id,json_extract(unit,'$.number'))
 WHERE json_valid(unit) AND json_type(unit,'$._native')='object';
CREATE TABLE IF NOT EXISTS acquisition_transfer_estimate(
 job_id INTEGER PRIMARY KEY REFERENCES acquisition_job(id) ON DELETE CASCADE,
 client_id TEXT NOT NULL, sampled_at INTEGER NOT NULL, seconds INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS acquisition_client_observation(
 job_id INTEGER PRIMARY KEY REFERENCES acquisition_job(id) ON DELETE CASCADE,
 client_id TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('missing','unreachable')),
 first_seen REAL NOT NULL);
CREATE TABLE IF NOT EXISTS acquisition_timing_wait(
 job_id INTEGER PRIMARY KEY REFERENCES acquisition_job(id) ON DELETE CASCADE,
 reason TEXT NOT NULL, due REAL, job_updated TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS acquisition_timing_due ON acquisition_timing_wait(due);
CREATE TABLE IF NOT EXISTS acquisition_release(
 id INTEGER PRIMARY KEY, job_id INTEGER NOT NULL, fingerprint TEXT NOT NULL,
 payload TEXT NOT NULL,rejected INTEGER NOT NULL DEFAULT 0, failed_at REAL, UNIQUE(job_id,fingerprint));
CREATE TABLE IF NOT EXISTS engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS job_subscription(request_id INTEGER NOT NULL,job_id INTEGER NOT NULL,
 PRIMARY KEY(request_id,job_id));
CREATE TABLE IF NOT EXISTS release_selection(job_id INTEGER PRIMARY KEY,release_id INTEGER NOT NULL,replace_active INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS request_language(request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,policy TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS acquisition_upgrade(job_id INTEGER PRIMARY KEY,next_check REAL NOT NULL DEFAULT 0,
 previous TEXT,message TEXT NOT NULL DEFAULT '');
'''

def now():return datetime.now(timezone.utc).isoformat()

def normalize(value):
    value=unicodedata.normalize('NFKD',str(value)).encode('ascii','ignore').decode().casefold()
    return ' '.join(re.findall(r'[a-z0-9]+',value))

def joined_apostrophes(value):
    """Allow an omitted intra-word apostrophe without joining other words."""
    return re.sub(r"(?<=[^\W_])['’‘ʼ](?=[^\W_])", "", value)


def video_title_forms(item):
    forms = set()
    for value in [item['title'], *item.get('aliases', [])]:
        if isinstance(value, str):
            forms.update((normalize(value), normalize(re.sub("[\u2019\u2018\u02bc]", " ", value)), normalize(joined_apostrophes(value))))
    return forms - {''}


def series_prefix_matches(prefix, item):
    titles = video_title_forms(item)
    prefix = normalize(prefix)
    stem, _, year = prefix.rpartition(' ')
    return prefix in titles or bool(stem in titles and re.fullmatch(r'(?:19|20)\d{2}', year)
                                    and (not item.get('year') or year == str(item['year'])))


def assess(release,item,unit,*,verified_pack_span=None,pack_title=None,pack_filename=None):
    """Strict identity before preference. Rejected results remain visible to admins."""
    name=normalize(release['title'])
    titles=video_title_forms(item) if item['kind'] in ('movie','tv','anime') else [normalize(value) for value in [item['title'],*item.get('aliases',[])] if isinstance(value,str)]
    reasons=[];identity=True;reading={'evidence':{}};quality_details={}
    if release.get('identityConflict'):
        reasons.append('Conflicting release identity from indexer');identity=False
    # Match a bounded token phrase, not a substring like It / Little Women.
    if not any(title and re.search(r'(?<!\w)'+re.escape(title)+r'(?!\w)',name) for title in titles):
        reasons.append('Title does not match');identity=False
    kind=item['kind'];video=kind in ('movie','tv','anime')
    if kind=='tv' and identity:
        from .episode_identity import PAIR
        # Pack import combines a child filename and quality tags for scoring.
        # Check the original selected series, not that synthetic string.
        series_name=pack_title or release['title']
        marker=PAIR.search(series_name) or re.search(r'(?i)(?<![a-z0-9])(?:seasons?[ ._-]*|s)\d{1,3}(?![a-z0-9])',series_name)
        if marker and not series_prefix_matches(series_name[:marker.start()], item):
            reasons.append('Series title or premiere year does not match');identity=False
    if unit.get('_pack'):
        from .season_packs import pack_identity
        if kind not in ('tv','anime') or not pack_identity(release['title'],unit):
            reasons.append('Season pack does not match the requested season');identity=False
    years=item.get('releaseYears') or [item.get('year')]
    years=[str(year) for year in years if re.fullmatch(r'[12]\d{3}',str(year))]
    if kind=='movie' and item.get('year') and not any(re.search(r'\b'+year+r'\b',name) for year in years):
        reasons.append('Movie year is missing or different');identity=False
    if kind=='movie':
        from .video_editions import matches as edition_matches
        options=unit.get('_requestOptions',item.get('_requestOptions',{}))
        if not edition_matches(release['title'],dict(item,_requestOptions=options),declared=release.get('edition')):
            reasons.append('The requested movie edition is not confirmed');identity=False
    if unit.get('episode'):
        from .episode_identity import matches as episode_matches
        # Pack labels describe the entire release. Only the reconciled file
        # identifies this child, especially for numeric anime filenames.
        episode_label=pack_filename if pack_title and pack_filename is not None else release['title']
        if not episode_matches(episode_label,unit,anime=kind=='anime',verified_pack_span=verified_pack_span):
            reasons.append('Episode does not match');identity=False
    if kind in ('book','audiobook'):
        # A series label is not the requested book title. E.g. a later volume
        # named "Series Name 06 - Another Title" must not satisfy "Series Name".
        for title in titles:
            if not title:continue
            match=re.search(r'(?<!\w)'+re.escape(title)+r'\s+(?:(?:book|vol|volume)\s+)?(\d{1,3})(?!\d)\b',name)
            if match and int(match[1])>1 and item.get('seriesPosition')!=int(match[1]):
                reasons.append('This is a different numbered book in the series');identity=False;break
    if re.search(r'\b(?:cam|hdcam|telesync|hdts|workprint|password|exe)\b',name):reasons.append('Unsafe or low-quality release')
    safe=not bool(re.search(r'\b(?:cam|hdcam|telesync|hdts|workprint|password|exe)\b',name))
    if re.search(r'\b(?:password|exe)\b',name):identity=False
    size=int(release.get('size') or 0)
    if video:
        from .custom_formats import video_resolution
        height=video_resolution(release['title'])
        if height is None:
            reasons.append('Conflicting resolution labels')
            identity=False
        resolution=height or None
    else:
        resolution=next((n for n in (2160,1080,720,480) if re.search(r'\b'+str(n)+r'p?\b',name)),None)
    score=0
    variant=unit.get('_requestOptions',item.get('_requestOptions',{})).get('variant') if video else None
    if variant and (resolution!=2160 if variant=='4k' else resolution not in (480,720,1080)):
        reasons.append('This release does not match the requested HD/4K variant');identity=False
    # Manual-only exception. The title must end exactly where the release year starts.
    review_year=False
    if kind=='movie' and not unit.get('_upgrade') and reasons==['Movie year is missing or different']:
        primary=str(item.get('originalYear') or item.get('year'))
        found=re.findall(r'\b(?:18|19|20)\d{2}\b',name)
        if (len(found)==1 and re.fullmatch(r'[12]\d{3}',primary)
                and abs(int(found[0])-int(primary))==1
                and any(title and name.startswith(title+' '+found[0]) for title in titles)):
            review_year=True
    if video and not identity and not review_year:
        # A new-release feed can contain hundreds of unrelated titles. Never
        # spend the regex profile budget on a known identity mismatch.
        return {'eligible':False,'identityMatches':False,'selectable':False,'reasons':reasons,
                'score':0,'language':{},'resolution':resolution,'size':size}
    if release.get('protocol')=='chapters':
        valid=kind in ('manga','manhwa','webtoon') and type(unit.get('chapterId')) is int and unit['chapterId']>0 and type(release.get('chapterId')) is int and release['chapterId']==unit['chapterId'] and type(unit.get('sourceMangaId')) is int and unit['sourceMangaId']>0 and type(release.get('sourceMangaId')) is int and release['sourceMangaId']==unit['sourceMangaId']
        if not valid:reasons.append('Chapter source identity is not verified');identity=False;safe=False
        # Validate the bounded CBZ after download, without inventing a byte size
        # or requiring the source's chapter name to look like a book release.
    elif video:
        profile=item.get('_quality',{})
        if profile.get('source'):
            from .custom_formats import evaluate,EvaluationUnavailable
            if profile.get('acquisitionReady') is not True or profile.get('implementationStatus')!='custom-formats-v1':
                reasons.append('The selected guide profile has not been reviewed and activated');safe=False
            else:
                try:
                    quality_details=evaluate(profile,release,item)
                    if profile.get('arrMigration'):quality_details['arrOrder']=True
                    if not quality_details['qualityRank']:reasons.append('Quality is not enabled in this guide profile')
                    if not quality_details['meetsMinimum']:reasons.append('Custom format score is below this profile’s minimum')
                    maximum=quality_details['maximumSizeGB']*episode_count(unit)
                    quality_details['maximumSizeGB']=maximum
                    if not 0<size<=maximum*1024**3:reasons.append(f'Outside the {maximum:g} GB file limit')
                    score+=quality_details['customFormatScore']
                except (EvaluationUnavailable,KeyError,TypeError,ValueError):
                    reasons.append('The guide profile could not verify its required rules or metadata');safe=False
        elif kind=='movie':
            preferred=profile.get('preferredResolution',2160)
            allowed=list(profile.get('allowedResolutions') or [preferred])
            variant=item.get('_variant') or item.get('_requestOptions',{}).get('variant')
            if variant=='4k':allowed=[2160]
            elif variant=='standard':allowed=[value for value in allowed if value!=2160] or [1080]
            fallback=resolution!=preferred
            target=profile.get('fallbackTargetSizeGB',[6,14]) if fallback else profile.get('targetSizeGB',[18,20]);maximum=target[-1]
            if resolution not in allowed:
                reasons.append(('Requires 4K' if allowed==[2160] else 'Requires '+' or '.join('4K' if value==2160 else f'{value}p' for value in allowed)))
            if not 0<size<=maximum*1024**3:reasons.append(f'Outside the {maximum} GB movie limit')
            # Prefer the profile's preferred resolution; a fallback is chosen only when no preferred copy qualifies.
            score+=max(0,100-abs(size/(1024**3)-sum(target)/len(target))*4)+(0 if fallback else 200)
        else:
            if resolution not in profile.get('allowedResolutions',[720,1080,480]):reasons.append('Quality is outside the selected profile')
            limit=(20 if resolution==2160 else 3 if resolution==1080 else 1.8)*1024**3*episode_count(unit)
            if not 0<size<=limit:reasons.append('Too large for a single episode')
            score+=100 if resolution==profile.get('preferredResolution',720) else {1080:50,720:50,480:25}.get(resolution,0)
        if not profile.get('source'):
            if re.search(r'\b(?:webrip|web dl|webdl|bluray|blu ray)\b',name):score+=10
            if re.search(r'\b(?:x265|h265|hevc)\b',name):score+=5
    elif kind in ('book','audiobook'):
        from .reading_identity import assess_reading
        reading=assess_reading(release,item)
        reasons.extend(reading['reasons']);identity=identity and reading['identity'];safe=safe and reading['safe'];score+=reading['score']
        if kind=='book' and not re.search(r'\b(?:epub|pdf|ebook)\b',name):reasons.append('Reading format is not confirmed')
        if kind=='book' and re.search(r'\b(?:boxset|box set|complete collection|complete series|omnibus|books \d+ \d+)\b',name):
            reasons.append('A collection cannot fulfill a single-book request');safe=False
    if kind=='audiobook':
        if not re.search(r'\b(?:audiobook|m4b|mp3|unabridged)\b',name):reasons.append('Not confirmed as an audiobook')
    elif kind not in ('movie','tv','anime','book') and release.get('protocol')!='chapters':
        if not re.search(r'\b(?:epub|cbz|cbr|pdf|mobi|ebook|comics?)\b',name):reasons.append('Reading format is not confirmed')
        if not 0<size<=2*1024**3:reasons.append('Outside the reading size limit')
        if re.search(r'\b(?:mobi|azw3?|cbr)\b',name) and not re.search(r'\b(?:epub|pdf|cbz)\b',name):
            reasons.append('This reading format is not supported yet');safe=False
        score+=30 if re.search(r'\bepub\b',name) else 10 if re.search(r'\bcbz\b',name) else 0
    if release.get('protocol')=='torrent' and int(release.get('seeders') or 0)<1:reasons.append('No known seeders')
    if video:
        from .quality_policy import limits
        from .custom_formats import media_quality
        definition=item.get('_quality',{})
        bound=limits(definition,quality_details.get('quality') or media_quality(release['title'],'radarr' if kind=='movie' else 'sonarr')['name'],item,unit)
        if definition.get('videoPolicy',{}).get('corrections') in ('prefer','upgrade'):
            from .video_revisions import evidence
            correction=evidence(release)
            if correction:
                quality_details['correction']=correction
        if bound is not None:
            if not bound['verified']:
                reasons.append('Verified runtime is required for this quality size definition');safe=False
            else:
                if not bound['minimum']<=size<=bound['maximum']:reasons.append('Outside this quality’s MB/min size limits');safe=False
                score+=max(0,20-abs(size-bound['preferred'])/max(1,bound['preferred'])*20)
                quality_details['sizeLimits']={k:v for k,v in bound.items() if k!='verified'}
                quality_details['maximumSizeGB']=min(quality_details.get('maximumSizeGB',500),bound['maximum']/1024**3)
    from .release_timing import evaluate
    delay, ready = evaluate(release, item.get('_releaseDelays', {}))

    language_reasons,language_score,language_info=assess_language(release,item,unit)
    reasons.extend(language_reasons);score+=language_score
    timing = {}
    if delay:
        if not reasons:
            timing['timingHeld'] = True
            if ready is not None:
                timing['eligibleAfter'] = ready
        reasons.append(delay)
    if review_year and safe and not language_reasons:
        import hashlib
        evidence=[item.get('ref'),item['title'],primary,found[0],reasons,
                  *[release.get(k) for k in ('provider','protocol','guid','title','size','fetched')]]
        token=hashlib.sha256(json.dumps(evidence).encode()).hexdigest()
        timing['yearReview']={'catalog':primary,'release':found[0],'token':token}
    return {**timing,'eligible':not reasons,'identityMatches':identity,'selectable':identity and safe and not language_reasons,'reasons':reasons,'score':round(score),'language':language_info,
            'resolution':resolution,'size':size,**quality_details,**({'reading':reading['evidence']} if kind in ('book','audiobook') else {})}

class Jobs:
    def __init__(self,db):
        self.db=db;db.executescript(SCHEMA+SEASON_SCHEMA+chapter_scope.SCHEMA)
        from .episode_numbering import initialize
        initialize(db)
        if 'scope_key' not in {row[1] for row in db.execute('PRAGMA table_info(acquisition_job)')}:
            with db:db.execute("ALTER TABLE acquisition_job ADD COLUMN scope_key TEXT NOT NULL DEFAULT ''")
        if 'language_key' not in {row[1] for row in db.execute('PRAGMA table_info(acquisition_job)')}:
            with db:db.execute("ALTER TABLE acquisition_job ADD COLUMN language_key TEXT NOT NULL DEFAULT ''")
        if 'rejected' not in {row[1] for row in db.execute('PRAGMA table_info(acquisition_release)')}:
            with db:db.execute('ALTER TABLE acquisition_release ADD COLUMN rejected INTEGER NOT NULL DEFAULT 0')
        if 'failed_at' not in {row[1] for row in db.execute('PRAGMA table_info(acquisition_release)')}:
            with db:db.execute('ALTER TABLE acquisition_release ADD COLUMN failed_at REAL')

    def preference(self):
        row=self.db.execute("SELECT value FROM engine_setting WHERE key='download-preference'").fetchone()
        return row[0] if row and row[0] in ('usenet-first','torrent-first') else 'usenet-first'

    def set_preference(self,value):
        if value not in ('usenet-first','torrent-first'):raise ValueError('Choose Usenet first or torrents first.')
        with self.db:self.db.execute("INSERT INTO engine_setting VALUES('download-preference',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",(value,))

    def reject(self,job_id,release_id):
        with self.db:
            changed=self.db.execute('UPDATE acquisition_release SET rejected=1,failed_at=? WHERE id=? AND job_id=?',(time.time(),release_id,job_id))
            if changed.rowcount:release_management.record(self.db,job_id,release_id,'failed')
        return self.db.execute('SELECT count(*) FROM acquisition_release WHERE job_id=? AND failed_at>=?',(job_id,time.time()-21600)).fetchone()[0]

    def enabled(self):
        row=self.db.execute("SELECT value FROM engine_setting WHERE key='enabled'").fetchone()
        return bool(row and row[0]=='true')

    def set_enabled(self,enabled):
        with self.db:self.db.execute("INSERT INTO engine_setting VALUES('enabled',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",(json.dumps(enabled),))

    def feed_enabled(self):
        row=self.db.execute("SELECT value FROM engine_setting WHERE key='release-feed-enabled'").fetchone()
        return bool(row and row[0]=='true')

    def set_feed_enabled(self,enabled):
        if type(enabled) is not bool:raise ValueError('Choose whether to monitor new releases.')
        with self.db:self.db.execute("INSERT INTO engine_setting VALUES('release-feed-enabled',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",(json.dumps(enabled),))

    def language_policy(self,request_id):
        row=self.db.execute('SELECT policy FROM request_language WHERE request_id=?',(request_id,)).fetchone()
        if row:return json.loads(row[0])
        owner=self.db.execute('SELECT owner_id FROM request WHERE id=?',(request_id,)).fetchone()
        if not owner:return {}
        policy=LanguagePreferences(self.db).policy(owner[0])
        with self.db:self.db.execute('INSERT INTO request_language VALUES(?,?) ON CONFLICT DO NOTHING',(request_id,json.dumps(policy)))
        return policy

    def enqueue(self,request_id,catalog_id,unit=None,*,expected_parent=None):
        from .request_policy import allowed
        if not allowed(self.db,request_id):raise PermissionError('This request is waiting for administrator approval or was declined.')
        from .reading_identity import EditionRequests
        from .request_options import RequestOptions
        unit=dict(unit or {});key=unit.get('key','title')
        scope=SeasonRequests(self.db).get(request_id) if key=='title' else None
        chapters=chapter_scope.get(self.db,request_id)
        if chapters and key=='title':unit['_chapterScope']=chapters
        scope_key=fingerprint(scope or (chapters if key=='title' else None))
        editions=EditionRequests(self.db);edition=editions.get(request_id)
        if edition:
            scope_key=editions.scope(request_id);unit['_edition']=edition
        if scope:unit['_tvScope']=scope
        options=RequestOptions(self.db);snapshot=options.snapshot(request_id)
        scope_key=options.scope(request_id,scope_key)
        if snapshot:unit['_requestOptions']=snapshot
        policy=self.language_policy(request_id);language_key=policy_key(policy)
        if policy:unit['_language']=policy
        self.db.execute('BEGIN IMMEDIATE')
        try:
            if not self.db.execute('SELECT 1 FROM request WHERE id=? AND catalog_id=?',(request_id,catalog_id)).fetchone() or not allowed(self.db,request_id):raise PermissionError('This request no longer permits scheduling.')
            current_chapters=chapter_scope.get(self.db,request_id)
            if key!='title' and ('_pack' in unit or type(unit.get('episode')) is int) and not includes_unit(SeasonRequests(self.db).get(request_id),unit):
                raise ValueError('These episodes are outside this request’s selection.')
            if key!='title' and not chapter_scope.includes(current_chapters,unit):
                raise ValueError('This chapter is outside the request selection.')
            if unit.get('chapterId') is not None:
                binding=self.db.execute("""SELECT c.metadata FROM native_cutover_binding b
                    JOIN catalog c ON c.id=b.catalog_id WHERE b.catalog_id=?""",(catalog_id,)).fetchone()
                if binding and not chapter_scope.cutover_allows(self.db,catalog_id,json.loads(binding[0]).get('nativeMigration'),unit):
                    raise ValueError('This chapter conflicts with the protected series history.')
            current_scope=editions.scope(request_id) or fingerprint((SeasonRequests(self.db).get(request_id) or current_chapters) if key=='title' else None)
            language=self.db.execute('SELECT policy FROM request_language WHERE request_id=?',(request_id,)).fetchone()
            if options.scope(request_id,current_scope)!=scope_key or not language or json.loads(language[0])!=policy:raise ValueError('Request options changed before scheduling. Retry with the current request.')
            if expected_parent is not None:
                parent=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(expected_parent['id'],)).fetchone()
                if not parent or parent['detached'] or any(parent[k]!=expected_parent[k] for k in ('unit','scope_key','language_key','client_id','selected_release')) or not self.db.execute('SELECT 1 FROM job_subscription WHERE job_id=? AND request_id=?',(parent['id'],request_id)).fetchone():raise ValueError('The parent request changed before its children were scheduled.')
            attached=self.db.execute('SELECT j.id FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.catalog_id=? AND j.unit_key=? AND j.scope_key=? AND j.detached=0 ORDER BY j.id LIMIT 1',(request_id,catalog_id,key,scope_key)).fetchone()
            if attached:self.db.commit();return attached[0]
            row=self.db.execute('SELECT id FROM acquisition_job WHERE catalog_id=? AND unit_key=? AND language_key=? AND scope_key=? AND detached=0 ORDER BY id LIMIT 1',(catalog_id,key,language_key,scope_key)).fetchone()
            identity=row[0] if row else self.db.execute('INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,updated,language_key,scope_key) VALUES(?,?,?,?,?,?,?)',
                            (request_id,catalog_id,key,json.dumps(unit),now(),language_key,scope_key)).lastrowid
            self.db.execute('INSERT INTO job_subscription VALUES(?,?) ON CONFLICT DO NOTHING',(request_id,identity))
            self.db.commit();return identity
        except Exception:self.db.rollback();raise

    def update(self,identity,**values):
        with self.db:self.update_in_transaction(identity,**values)

    def update_in_transaction(self,identity,**values):
        """Apply a job change in the caller's transaction, including its notifications."""
        estimate=values.pop('eta_seconds',None)
        allowed={'state','message','selected_release','client_id','progress','imported','detached'}
        if not values or set(values)-allowed:raise ValueError('Invalid job update')
        state=values.get('state')
        previous=None
        if state in ('downloading','available') and release_management.installed(self.db):
            previous=self.db.execute('SELECT state,selected_release FROM acquisition_job WHERE id=?',(identity,)).fetchone()
        self.db.execute('UPDATE acquisition_job SET '+','.join(k+'=?' for k in values)+',updated=? WHERE id=?',(*values.values(),now(),identity))
        if previous:
            release=values.get('selected_release',previous[1])
            if state=='downloading' and previous[0] in ('submitting','uncertain'):
                release_management.record(self.db,identity,release,'grabbed')
            if state=='available' and previous[0]=='importing' and values.get('imported'):
                release_management.record(self.db,identity,release,'imported')
        if 'state' in values:
            self.db.execute('DELETE FROM acquisition_transfer_estimate WHERE job_id=?',(identity,))
            if values['state']=='downloading' and type(estimate) is int and estimate>0:
                self.db.execute("""INSERT INTO acquisition_transfer_estimate(job_id,client_id,sampled_at,seconds)
                    SELECT id,client_id,?,? FROM acquisition_job WHERE id=? AND client_id IS NOT NULL""",
                    (int(time.time()),estimate,identity))
            from .notifications import job_event
            job_event(self.db,identity,values['state'])

    # Visibility only: a partial viewer waits on the same episode reservation as
    # the worker, but must not gain a pack subscription or import authority.
    def _visible_active_ids(self,request_id):
        rows=self.db.execute("""SELECT j.id,j.unit_key,j.unit
            FROM job_subscription s JOIN acquisition_job j ON j.id=s.job_id
            WHERE s.request_id=?1 AND j.detached=0 AND j.state IN ('downloading','importing','submitting','uncertain')
            UNION ALL SELECT p.id,child.unit_key,child.unit
            FROM request r JOIN acquisition_job p ON p.catalog_id=r.catalog_id
            JOIN json_each(p.unit,'$._pack') e
            JOIN acquisition_job child ON child.catalog_id=p.catalog_id AND child.language_key=p.language_key
                AND child.scope_key=p.scope_key AND child.unit_key=printf('s%02de%02d',
                    coalesce(json_extract(e.value,'$.season'),json_extract(p.unit,'$.season')),json_extract(e.value,'$.episode'))
            JOIN job_subscription s ON s.job_id=child.id AND s.request_id=r.id
            WHERE r.id=?1 AND p.detached=0 AND p.unit_key LIKE 'season-pack:%'
                AND p.state IN ('downloading','importing','submitting','uncertain')
                AND child.detached=0 AND child.state IN ('queued','waiting','retrying')""",(request_id,)).fetchall()
        return {row['id'] for row in SeasonRequests(self.db).selected_jobs(request_id,rows)}

    def transfers(self, *, request_id=None, catalog_id=None, include_job_id=False):
        """Return each attached download in stable order, with its own fresh client estimate."""
        if (request_id is None)==(catalog_id is None):
            raise ValueError('Choose a request or a catalog title')
        scope='j.catalog_id=?' if request_id is None else 'j.id IN (SELECT value FROM json_each(?))'
        target=catalog_id if request_id is None else json.dumps(sorted(self._visible_active_ids(request_id)))
        rows=self.db.execute("""SELECT j.unit_key,json_extract(j.unit,'$.number'),
            j.progress,e.sampled_at,e.seconds,j.id FROM acquisition_job j
            LEFT JOIN acquisition_transfer_estimate e ON e.job_id=j.id AND e.client_id=j.client_id
            WHERE j.detached=0 AND j.state='downloading' AND """+scope+
            ' ORDER BY j.id',(target,)).fetchall()
        stamp=int(time.time())
        transfers=[]
        for index,(key,chapter,percent,sampled,seconds,job_id) in enumerate(rows,1):
            label='Download' if len(rows)==1 else f'Download {index}'
            episode=re.fullmatch(r's(\d+)e(\d+)',key,re.I)
            if episode:
                label=f'S{int(episode[1]):02}E{int(episode[2]):02}'
            elif key.startswith('chapter:'):
                label=f'Chapter {chapter}' if re.fullmatch(r'\d+(?:\.\d+)?',str(chapter)) else f'Chapter download {index}'
            elif key.startswith('season-pack:'):
                seasons=key.removeprefix('season-pack:')
                label=f'Season {seasons} pack' if re.fullmatch(r'\d+(?:-\d+)*',seasons) else 'Season pack'
            age=stamp-sampled if sampled is not None else None
            remaining=seconds-age if age is not None and 0<=age<=120 and seconds>age else None
            transfers.append({'label':label,'percent':max(0,min(100,round(percent or 0))), 'secondsLeft':remaining})
            if include_job_id and request_id is not None:transfers[-1]['jobId']=job_id
        return transfers

    def summary(self,request_id,*,import_present=None):
        rows=self.db.execute("SELECT j.state,j.progress,j.message,j.unit_key,j.imported,CASE WHEN j.unit_key<>'title' THEN j.unit END AS unit FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.detached=0 AND j.state<>'expanded' AND j.unit_key NOT LIKE 'season-pack:%' ORDER BY j.id",(request_id,)).fetchall()
        rows=SeasonRequests(self.db).selected_jobs(request_id,rows)
        if not rows:return {'state':'saved','progress':0,'message':'Saved before downloads were enabled. Use Start request to begin.','total':0,'ready':0}
        if import_present:
            rows=[dict(row,state='missing',progress=0,message='Imported video no longer found. Check the library.')
                  if row['state']=='available' and not import_present(row['imported']) else row for row in rows]
        states=[row['state'] for row in rows];units=[row for row in rows if row['unit_key']!='title'] or rows
        pack=self.db.execute("""SELECT j.state,j.progress FROM acquisition_job j
            WHERE j.id IN (SELECT value FROM json_each(?)) AND j.detached=0 AND j.unit_key LIKE 'season-pack:%'
            AND j.state IN ('downloading','importing','submitting','uncertain') ORDER BY j.id LIMIT 1""",
            (json.dumps(sorted(self._visible_active_ids(request_id))),)).fetchone()
        if pack:states.append(pack['state'])
        if all(state=='removed' for state in states):return {'state':'removed','progress':0,'message':'Removed from library. Automatic acquisition is off; history and recommendations are kept.','total':len(units),'ready':0}
        ready=sum(row['state']=='available' for row in units)
        state='available' if ready==len(states) else next((s for s in ('downloading','importing','retrying','queued','searching','expanding','manual','waiting','blocked','failed','uncertain','submitting','monitoring','paused','missing','removed') if s in states),'waiting')
        if ready and state!='available':state='partial'
        label='chapters' if units[0]['unit_key'].startswith('chapter:') else 'episodes'
        return {'state':state,'searchingCount':states.count('searching'),'queuedCount':states.count('queued'),
                'progress':round(pack['progress'] if pack else sum(row['progress'] for row in units)/len(units),1),
                'message':(rows[0]['message'] if len(rows)==1 else f'{ready} of {len(units)} {label} ready'+(' · series is still monitored' if 'monitoring' in states else ''))+(' · season pack in progress' if pack else ''), 'total':len(units),'ready':ready}

    def record_release(self,job_id,release):
        """Return the stable release identity in the caller's transaction."""
        fingerprint=release_management.fingerprint(release)
        row=self.db.execute("""INSERT INTO acquisition_release(job_id,fingerprint,payload) VALUES(?,?,?)
            ON CONFLICT(job_id,fingerprint) DO UPDATE SET payload=CASE WHEN EXISTS(
                SELECT 1 FROM acquisition_job j WHERE j.id=acquisition_release.job_id
                AND j.selected_release=acquisition_release.id AND j.state IN ('submitting','uncertain','downloading','importing')
            ) OR EXISTS(
                SELECT 1 FROM release_selection s WHERE s.job_id=acquisition_release.job_id
                AND s.release_id=acquisition_release.id
            ) THEN acquisition_release.payload ELSE excluded.payload END RETURNING id""",
            (job_id,fingerprint,json.dumps(release))).fetchone()
        return row[0]

    def releases(self,job_id,releases):
        with self.db:
            for release in releases:self.record_release(job_id,release)

    def previous_failures(self,job_id):
        # Subscriptions can be replaced while a client failure is cooling down.
        # Carry over only exact failed releases for the same acquisition unit.
        return {row[0] for row in self.db.execute('''
            SELECT r.fingerprint FROM acquisition_job j
            JOIN acquisition_job old ON old.catalog_id=j.catalog_id
                AND old.unit_key=j.unit_key AND old.scope_key=j.scope_key
                AND old.language_key=j.language_key AND old.detached=1 AND old.id<j.id
            JOIN acquisition_release r ON r.job_id=old.id
            WHERE j.id=? AND r.rejected=1 AND r.failed_at IS NOT NULL
              AND (old.message LIKE 'The download client reported a failed copy.%'
                   OR old.message LIKE 'SABnzbd could not complete this copy.%')
        ''',(job_id,))}

    def choices(self,job_id):
        import time
        result=[]
        previous=self.previous_failures(job_id)
        blocked=release_management.blocked_fingerprints(self.db)
        for row in self.db.execute('SELECT id,payload,rejected,fingerprint FROM acquisition_release WHERE job_id=?',(job_id,)):
            r=json.loads(row['payload'])
            if r.get('baselineOnly'):continue
            if r.get('fetched') and r['fetched']<time.time()-3600:continue
            if row['rejected'] or row['fingerprint'] in previous:r['assessment']=dict(r['assessment'],eligible=False,selectable=False,reasons=r['assessment']['reasons']+['This copy previously failed; skipped automatically'])
            if row['fingerprint'] in blocked:
                r['assessment']=dict(r['assessment'],eligible=False,selectable=False,releaseBlocked=True,reasons=r['assessment']['reasons']+['This release is blocked by an administrator'])
            if row['rejected'] or row['fingerprint'] in previous or r['assessment'].get('releaseBlocked'):
                r['assessment'].pop('yearReview',None)
            result.append({key:r.get(key) for key in ('title','provider','protocol','size','seeders','assessment')}|{'id':row['id']})
        preferred='torrent' if self.preference()=='torrent-first' else 'usenet'
        arr_order=any(r['assessment'].get('arrOrder') for r in result)
        def order(r):
            a=r['assessment']
            protocol=(r['protocol']!=preferred,)
            ranking=(-a.get('qualityRank',0),-a.get('customFormatScore',0))
            return (not a['eligible'],not a.get('selectable',a['identityMatches']),
                    *(ranking+protocol if arr_order else protocol+ranking),
                    -a['score'],-a.get('correction',{}).get('revision',0))
        result.sort(key=order)
        eligible=[r for r in result if r['assessment']['eligible']]
        priority=('quality','custom-format','protocol') if arr_order else ('protocol','quality','custom-format')
        reasons=('profile','availability',*priority,'preferences','revision')
        def difference(best, other):
            pairs=zip(order(best),order(other))
            return next((name for name,(top,lower) in zip(reasons,pairs) if top!=lower),'tie')
        for r in result:
            a=r['assessment']
            if a['eligible']:
                best=eligible[0]
                if r is best:
                    decision={'status':'first','basis':difference(best,eligible[1]) if len(eligible)>1 else 'only-eligible'}
                else:
                    decision={'status':'alternative','basis':difference(best,r)}
            else:
                decision={'status':'manual' if a.get('selectable',a['identityMatches']) else 'unavailable'}
            r['decision']=decision
        return result

    def detach(self,request_id):
        with self.db:self.detach_in_transaction(request_id)

    def detach_in_transaction(self,request_id):
        self.db.execute('DELETE FROM job_subscription WHERE request_id=?',(request_id,))
        self.db.execute('UPDATE acquisition_job SET detached=1 WHERE NOT EXISTS(SELECT 1 FROM job_subscription WHERE job_id=acquisition_job.id)')
