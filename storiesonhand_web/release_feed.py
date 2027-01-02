"""Bounded Prowlarr RSS monitoring for missing requests and opted-in upgrades.

Only sanitized source descriptors survive discovery. Indexer settings/credentials
are never retained. The worker queues candidates; the normal engine rechecks
content permissions, library inventory, current profiles and language at dispatch.
"""
from contextlib import closing
from email.utils import parsedate_to_datetime
import hashlib
from . import video_guard
from storiesonhand_core import release_management
import json
import threading
import time

import requests
from defusedxml import ElementTree as ET

from storiesonhand_core.acquisition import Jobs,assess,normalize,now
from storiesonhand_core import movie_availability, release_timing
from .services import ServiceError,Services


def bounded_get(connector,path,*,params=None,json_body=False):
    try:
        with requests.get(connector['url'].rstrip('/')+path,params=params,
                headers={'X-Api-Key':connector['api_key']},stream=True,
                timeout=(3,12),allow_redirects=False) as response:
            if response.status_code!=200:raise ServiceError('Prowlarr release feeds are unavailable.')
            chunks=[];size=0;deadline=time.monotonic()+20
            for chunk in response.iter_content(65536):
                if time.monotonic()>deadline:raise ServiceError('The release feed response took too long.')
                size+=len(chunk)
                if size>4_000_000:raise ServiceError('The release feed response is too large.')
                chunks.append(chunk)
        data=b''.join(chunks)
        return json.loads(data) if json_body else data
    except (requests.RequestException,ValueError,KeyError,TypeError):
        raise ServiceError('Prowlarr release feeds are unavailable.') from None


def direct_page(config,source):
    from .video_indexers import get_bytes,cipher
    row=next((r for r in config.get('_direct',[]) if r.get('enabled') and r['id']==source['direct']),None)
    if not row:raise ServiceError('Feed disabled.')
    try:
        data=get_bytes(row['url'],dict(t='search',extended=1,limit=200,apikey=row['key']))
        releases=parse(data,source,{'url':row['url']})
        box=cipher(config)
        for release in releases:
            token=box.encrypt(json.dumps([row['id'],release['url']]).encode())
            release['url']='direct:'+token.decode()
            release['guid']=hashlib.sha256((row['id']+release['guid']).encode()).hexdigest()
        return releases
    except Exception:
        raise ServiceError('Direct feed unavailable. Check the indexer endpoint and credentials.') from None


def sources(connector):
    profiles=bounded_get(connector,'/api/v1/appprofile',json_body=True)
    rows=bounded_get(connector,'/api/v1/indexer',json_body=True)
    if not isinstance(profiles,list) or not isinstance(rows,list):raise ServiceError('Check the Prowlarr connection.')
    allowed={p.get('id'):p for p in profiles[:200] if isinstance(p,dict) and type(p.get('id')) is int and p.get('enableRss') is True}
    result=[]
    for row in rows[:500]:
        if not isinstance(row,dict):continue
        profile=allowed.get(row.get('appProfileId'))
        if not profile or row.get('enable') is not True or row.get('supportsRss') is not True:continue
        if type(row.get('id')) is not int or row['id']<=0 or row.get('protocol') not in ('usenet','torrent'):continue
        minimum=profile.get('minimumSeeders',1)
        result.append({'id':row['id'],'name':str(row.get('name','Prowlarr'))[:100],
            'protocol':row['protocol'],'minimumSeeders':minimum if type(minimum) is int and 0<=minimum<=100000 else 1})
    return result[:100]


def parse(data,source,connector):
    try:root=ET.fromstring(data)
    except Exception:raise ServiceError('The release feed could not be read.') from None
    if root.tag!='rss':raise ServiceError('Prowlarr did not return a release feed.')
    result=[]
    for node in root.findall('./channel/item')[:200]:
        try:
            title=node.findtext('title','').strip();guid=node.findtext('guid','').strip()
            attributes={n.get('name'):n.get('value') for n in node if n.tag.rsplit('}',1)[-1]=='attr'}
            enclosure=node.find('enclosure')
            link=enclosure.get('url','') if enclosure is not None else node.findtext('link','')
            size=int(attributes.get('size') or (enclosure.get('length','0') if enclosure is not None else '0'))
            seeders=int(attributes.get('seeders') or 0)
            date=parsedate_to_datetime(node.findtext('pubDate',''))
            if date.tzinfo is None:continue
            stamp=date.timestamp()
            if not 0<stamp<=time.time()+86400 or not title or len(title)>500 or not guid or len(guid)>4000 or not 0<size<=500*1024**3:continue
            if not Services.safe_link(dict(connector,protocol=source['protocol']),link):continue
            if source['protocol']=='torrent' and seeders<max(1,source['minimumSeeders']):continue
            release={'title':title,'guid':guid,'url':link,'size':size,'seeders':seeders,
                'provider':source['name'],'providerId':source['id'],'protocol':source['protocol'],
                'fetched':time.time(),'published':stamp}
            for field in ('language','languages','subtitleLanguages'):
                if attributes.get(field):release[field]=attributes[field][:500]
            result.append(release)
        except (ValueError,TypeError,OverflowError,AttributeError):continue
    return result


class ReleaseFeed:
    def __init__(self,engine):
        self.engine=engine;self.last_discovery=0;self.connector_key=None
        self.sources=[];self.cache={};self.checked={};self.cursor=0;self.thread=None
        self.discovery_failed=False;self.failed_sources=set()
        self.due=threading.Event();self.last_status=0;self.candidate_cursors={}
        self.upgrade_cursor=0;self.index_key=None;self.indexed=[];self.title_index={}

    def candidates(self,titles,stamp):
        # Index once when a source page changes. Subsequent ticks intersect title
        # words instead of normalizing/scanning every cached release per request.
        key=tuple((source,id(rows),len(rows),rows[-1].get('fetched') if rows else 0) for source,rows in sorted(self.cache.items()))
        if key!=self.index_key:
            self.index_key=key;self.indexed=[];self.title_index={}
            for rows in self.cache.values():
                for release in rows:
                    name=normalize(release['title']);index=len(self.indexed);self.indexed.append((release,name))
                    for word in set(name.split()):self.title_index.setdefault(word,set()).add(index)
        found=set()
        for title in titles:
            words=title.split()
            if not words:continue
            smallest=min((self.title_index.get(word,set()) for word in words),key=len)
            for index in smallest:
                release,name=self.indexed[index]
                if stamp-release['fetched']<900 and (' '+title+' ') in (' '+name+' '):found.add(index)
        # Use the same identity as acquisition_release before spending the
        # per-job assessment budget. Different providers may reuse GUIDs.
        unique={}
        for index in sorted(found):
            release=self.indexed[index][0]
            unique.setdefault((release['provider'],release['guid']),release)
        return list(unique.values())

    def start(self):
        if self.thread and self.thread.is_alive():return
        self.thread=threading.Thread(target=self.run,name='storiesonhand-release-feed',daemon=True);self.thread.start()

    def run(self):
        while not self.engine.stop.is_set():
            try:self.tick()
            except Exception as error:self.engine.events.record('feed.failed',error,component='prowlarr',action='search')
            self.due.wait(15);self.due.clear()

    def status(self,db,message,matched=0):
        if time.time()-self.last_status<15:return
        self.last_status=time.time()
        payload={'checkedAt':now(),'message':message,'sources':len(self.sources),'matched':matched,
                 'failedSources':len(self.failed_sources),'respondingSources':len(self.cache)}
        payload['failedDirectIds']=[s['direct'] for s in self.sources if s['id'] in self.failed_sources and 'direct' in s]
        payload['sourceChecks']=[
            dict({'direct':s['direct']} if 'direct' in s else {'id':s['id']},
                 checked=self.checked.get(s['id']),
                 state='failed' if s['id'] in self.failed_sources else 'responding' if s['id'] in self.cache else 'pending')
            for s in self.sources]
        with db:db.execute("INSERT INTO engine_setting VALUES('release-feed-status',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",(json.dumps(payload),))

    def tick(self):
        with closing(self.engine.connection()) as db:
            jobs=Jobs(db)
            if not jobs.enabled() or not jobs.feed_enabled():
                self.cache.clear();self.indexed=[];self.title_index={};self.index_key=None;return
            connector=self.engine.config.get('_builtin') or self.engine.config.get('indexer_connector')
            direct=[r for r in self.engine.config.get('_direct',[]) if r.get('enabled') and r.get('type') in ('torznab','newznab')]
            if not connector and not direct:
                self.cache.clear();self.sources=[];self.connector_key=None;self.index_key=None
                return
            # Replacing a connector must discard every old authenticated link.
            identity=json.dumps([connector,direct],sort_keys=True) if direct else connector['url']+'\0'+connector['api_key']
            key=hashlib.sha256(identity.encode()).digest()
            if key!=self.connector_key:
                self.sources=[];self.cache.clear();self.checked.clear();self.last_discovery=0;self.connector_key=key
                self.discovery_failed=False;self.failed_sources.clear()
            stamp=time.time()
            if stamp-self.last_discovery>=900:
                previous={s["id"]:s for s in self.sources}
                self.last_discovery=stamp
                try:
                    self.sources=sources(connector) if connector else []
                    self.discovery_failed=False
                except ServiceError as error:
                    self.engine.events.record('feed.failed',error,component='prowlarr',action='search')
                    self.sources=[];self.discovery_failed=True
                for number,row in enumerate(direct,1):
                    self.sources.append(dict(id=-number,name=row['name'],direct=row['id'],minimumSeeders=1,
                        protocol='torrent' if row['type']=='torznab' else 'usenet'))
                allowed={source['id'] for source in self.sources}
                # A catalog outage must not discard independent direct sources.
                # Changed profiles must requalify rows on their next scheduled poll.
                unchanged={s['id'] for s in self.sources if previous.get(s['id'])==s}
                self.cache={k:v for k,v in self.cache.items() if k in unchanged}
                self.checked={k:v for k,v in self.checked.items() if k in allowed}
                self.failed_sources.intersection_update(allowed)
            if self.discovery_failed and not direct:
                self.status(db,'Prowlarr feeds are unavailable. Scheduled title searches continue.');return
            due=next((s for s in sorted(self.sources,key=lambda s:self.checked.get(s['id'],0)) if stamp-self.checked.get(s['id'],0)>=900),None)
            if due:
                self.checked[due['id']]=stamp
                try:
                    if 'direct' in due:
                        self.cache[due['id']]=direct_page(self.engine.config,due)
                    else:
                        data=bounded_get(connector,f"/{due['id']}/api",params={'t':'search','extended':1,'limit':200})
                        self.cache[due['id']]=parse(data,due,connector)
                    self.failed_sources.discard(due['id'])
                except ServiceError as error:
                    self.engine.events.record('feed.direct' if 'direct' in due else 'feed.failed',error,action='search')
                    self.cache.pop(due['id'],None)
                    self.failed_sources.add(due['id'])
            rows=db.execute("SELECT * FROM acquisition_job WHERE detached=0 AND state='waiting' AND id>? ORDER BY id LIMIT 20",(self.cursor,)).fetchall()
            if not rows:
                self.cursor=0;rows=db.execute("SELECT * FROM acquisition_job WHERE detached=0 AND state='waiting' ORDER BY id LIMIT 20").fetchall()
            upgrades=db.execute("SELECT * FROM acquisition_job WHERE detached=0 AND state='available' AND selected_release IS NOT NULL AND id>? ORDER BY id LIMIT 5",(self.upgrade_cursor,)).fetchall()
            if not upgrades:
                self.upgrade_cursor=0;upgrades=db.execute("SELECT * FROM acquisition_job WHERE detached=0 AND state='available' AND selected_release IS NOT NULL ORDER BY id LIMIT 5").fetchall()
            if len(self.candidate_cursors)>2000:self.candidate_cursors.clear()
            matched=0;deadline=time.monotonic()+2
            for job in [*rows,*upgrades]:
                if time.monotonic()>deadline:break
                if job['state']=='available':self.upgrade_cursor=job['id']
                else:self.cursor=job['id']
                if video_guard.removed(db,job):continue
                unit=json.loads(job['unit'])
                if unit.get('manual') or unit.get('_pickedManually') or unit.get('chapterId'):continue
                try:item=self.engine.item(db,job)
                except (ValueError,TypeError,KeyError):continue
                if item['kind'] not in ('movie','tv','anime','book','audiobook'):continue
                if item['kind']=='movie' and movie_availability.waiting(item,movie_availability.policy(db)):continue
                if item['kind'] in ('tv','anime') and job['unit_key']=='title':continue
                # Cheap phrase filter before profile, book evidence and language rules.
                titles=[normalize(t) for t in [item['title'],*item.get('aliases',[])] if isinstance(t,str)]
                candidates=self.candidates(titles,stamp)
                if not candidates:continue
                guarded=self.engine.config.get('_video_only') and item['kind'] in ('movie','tv','anime')
                if guarded and video_guard.feed_waiting(db,job,item,unit):continue
                try:item=self.engine.with_profile(db,item)
                except ServiceError:continue
                eligible=[];delayed=[]
                offset=self.candidate_cursors.get(job['id'],0)%len(candidates)
                ordered=candidates[offset:]+candidates[:offset]
                for release in ordered[:20]:
                    if time.monotonic()>deadline:break
                    offset=(offset+1)%len(candidates)
                    result=assess(release,item,unit)
                    if result['eligible']:eligible.append(dict(release,assessment=result))
                    elif result.get('eligibleAfter') and job['state']=='waiting':
                        delayed.append(dict(release,assessment=result))
                self.candidate_cursors[job['id']]=offset
                if not eligible and not delayed:continue
                if job['state']=='available':
                    from .upgrades import UpgradeMonitor
                    if UpgradeMonitor(self.engine).queue_feed(db,job,eligible):matched+=1
                    continue
                # Commit conditionally: an admin may pause, detach, select a
                # version or change this job while a feed is being fetched.
                db.execute('BEGIN IMMEDIATE')
                try:
                    current=db.execute("SELECT state,detached,unit,updated FROM acquisition_job WHERE id=?",(job['id'],)).fetchone()
                    if not current or current['state']!='waiting' or current['detached'] or current['unit']!=job['unit'] or not jobs.enabled() or not jobs.feed_enabled():db.rollback();continue
                    if current['updated']!=job['updated'] or release_timing.read(db)!=item.get('_releaseDelays'):db.rollback();continue
                    if guarded and video_guard.feed_waiting(db,job,self.engine.item(db,job),unit):
                        db.rollback()
                        continue
                    soonest=None
                    previous=db.execute('SELECT due FROM acquisition_timing_wait WHERE job_id=? AND reason=? AND job_updated=?',(job['id'],'age',job['updated'])).fetchone()
                    if previous:soonest=previous[0]
                    inserted=0;ready_now=False;first_wait=None
                    for release in eligible+delayed:
                        due=release['assessment'].get('eligibleAfter')
                        if due and soonest is not None and soonest<=due:continue
                        fingerprint=hashlib.sha256((release['provider']+'\0'+release['guid']).encode()).hexdigest()
                        rejected=db.execute('SELECT rejected FROM acquisition_release WHERE job_id=? AND fingerprint=?',(job['id'],fingerprint)).fetchone()
                        if rejected and rejected[0] or release_management.is_blocked(db,fingerprint):continue
                        db.execute('INSERT INTO acquisition_release(job_id,fingerprint,payload) VALUES(?,?,?) ON CONFLICT(job_id,fingerprint) DO UPDATE SET payload=excluded.payload',(job['id'],fingerprint,json.dumps(release)))
                        inserted+=1
                        if due:
                            soonest=due;first_wait=release['assessment']['reasons'][0]
                        else:ready_now=True
                    if not inserted:db.rollback();continue
                    if ready_now:
                        db.execute("UPDATE acquisition_job SET state='retrying',message=?,updated=? WHERE id=?",('A new release may match. Checking permissions and your library before downloading.',now(),job['id']))
                    else:
                        release_timing.hold(jobs,job['id'],first_wait+'. Stories on Hand checks again automatically.','age',soonest)
                    db.commit()
                    matched+=1
                except Exception:db.rollback();raise
            if matched:self.engine.wake.set()
            if not self.sources:message='No RSS-enabled Prowlarr sources are available.'
            elif len(self.failed_sources)==len(self.sources):message='No Prowlarr feed responded. Scheduled title searches continue.'
            elif self.failed_sources:
                message=f'{len(self.failed_sources)} of {len(self.sources)} Prowlarr feeds failed their last check. Other feeds and scheduled title searches can continue.'
            else:message='Monitoring new releases through Prowlarr.'
            if direct:
                message=message.replace('Prowlarr','indexer')
                if self.discovery_failed:message='Catalog discovery failed. '+message
            self.status(db,message,matched)
