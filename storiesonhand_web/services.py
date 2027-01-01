"""Prowlarr connector and native download-client adapters. No secrets in public results."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from .provider_response import read_json
from urllib.parse import urlsplit,parse_qs,urljoin
import math
import re
import time
import requests
from defusedxml import ElementTree as ET
from storiesonhand_core.acquisition import assess,normalize
from storiesonhand_core.languages import language,LANGUAGES

class ServiceError(Exception):pass
class SubmissionUncertain(ServiceError):pass
class DownloadClientUnavailable(ServiceError):pass
class DownloadNotPresent(ServiceError):pass
class InvalidDownload(ServiceError):pass
class DownloadLanguageMismatch(InvalidDownload):pass
class ReadingTitleNotFound(ServiceError):pass

def download_eta(client, slot):
    """Return the client's estimate in seconds only while it is transferring."""
    if client == 'sabnzbd':
        if str(slot.get('status', '')).casefold() != 'downloading':
            return None
        match = re.fullmatch(r'(\d{1,4}):([0-5]\d):([0-5]\d)', str(slot.get('timeleft', '')))
        if not match:
            return None
        hours, minutes, seconds = map(int, match.groups())
        value = hours * 3600 + minutes * 60 + seconds
    else:
        if slot.get('state') not in ('downloading', 'forcedDL', 'metaDL', 'forcedMetaDL'):
            return None
        value = slot.get('eta')
        # qBittorrent represents an unknown ETA with 8640000 seconds.
        if type(value) is not int or value >= 8640000:
            return None
    return value if value > 0 else None


def _sab_count_matches(part):
    expected = len(part['slots'])
    count = part.get('noofslots', expected)
    return (type(count) is int and count == expected) or count == str(expected)


class Services:
    def __init__(self,config):self.config=config

    def call(self,method,url,**kwargs):
        try:
            timeout=kwargs.pop('timeout',(3,12))
            r=requests.request(method,url,timeout=timeout,allow_redirects=False,**kwargs)
            if r.status_code not in (200,201,204):raise ServiceError('The service rejected the connection. Check it in Connections.')
            return r
        except requests.RequestException:raise ServiceError('The service did not respond. Try again shortly.') from None

    def sab(self,mode,**params):
        cfg=self.config['download_clients']['sabnzbd']
        return self.call('POST',cfg['url'].rstrip('/')+'/api',data={'apikey':cfg['api_key'],'output':'json','mode':mode,**params}).json()

    def qb(self):
        cfg=self.config['download_clients']['qbittorrent'];base=cfg['url'].rstrip('/')
        s=requests.Session();s.headers.update({'Origin':base,'Referer':base+'/'})
        try:
            r=s.post(base+'/api/v2/auth/login',data={'username':cfg['username'],'password':cfg['password']},timeout=(3,8),allow_redirects=False)
            has_session=any(value and (name=='SID' or (name.startswith('QBT_SID_') and name[8:].isdigit())) for name,value in s.cookies.items())
            authenticated=(r.status_code==200 and r.text=='Ok.') or (r.status_code==204 and has_session)
            if not authenticated:raise ServiceError('qBittorrent did not accept its connection details.')
        except requests.RequestException:raise ServiceError('qBittorrent is not responding.') from None
        return s,base

    def illustrated_graphql(self,query,variables=None):
        url=self.config['services']['suwayomi']['url'].rstrip('/')
        # Source requests can need the connector's bounded browser challenge
        # helper (60 seconds). Do not abandon it after the ordinary 12-second
        # service probe timeout, otherwise a cold search falsely appears empty.
        data=self.call('POST',url+'/api/graphql',json={'query':query,'variables':variables or {}},timeout=(3,75)).json()
        if data.get('errors'):raise ServiceError('The illustrated-content source could not complete this operation.')
        return data.get('data',{})

    def illustrated_chapters(self,item,allow_mature=False):
        preferred=item.get('_language',{}).get('language')
        if preferred and item.get('language') and preferred!=language(item['language']):
            raise ServiceError('This chapter source is not in the request language. A matching translation source is needed.')
        from .native_reading import NativeReading
        binding=item.get('nativeSource')
        if binding:
            if not NativeReading(self.config).enabled(binding.get('source')):
                raise ServiceError('The built-in source for this series is disabled. Enable it to resume chapter checks.')
            result=NativeReading(self.config).chapters(item,page=item.get('_nativePage',1),allow_mature=allow_mature)
            return [dict(row,chapterNumber=row['number'],_mangaId=binding['key'],_native=row,_nativeHasMore=result['hasMore']) for row in result['items']]
        base=self.config.get('services',{}).get('suwayomi',{}).get('url','').rstrip('/')
        if not base:raise ServiceError('Connect a reading source or enable its native adapter.')
        titles={}
        for value in [item['title'],*item.get('aliases',[])]:
            if isinstance(value,str) and 0<len(value.strip())<=250:
                key=normalize(value)
                if key:titles.setdefault(key,value.strip())
        queries=list(titles.values())[:3]
        def search(source):
            try:
                from .reading import search_source
                configured=self.config.get('services',{}).get('suwayomi',{}).get('catalog_sources',[])
                settings=next((row for row in configured if str(row['id'])==str(source)),{'id':str(source)})
                for query in queries:
                    matches=[row for row in search_source(self,settings,query,allow_mature=allow_mature)
                             if normalize(row.get('title','')) in titles]
                    if matches:return matches,True
                return [],True
            except (ServiceError,ValueError,TypeError):return [],False
        bindings=item.get('sourceBindings',[])
        if item.get('_sourceMangaId'):
            from .reading import family_safe
            for binding in bindings:
                if binding.get('familyOnly') and binding.get('mangaId')==item['_sourceMangaId'] and not allow_mature and not family_safe(self,{'id':binding['sourceId'],'familyOnly':True}):
                    raise ServiceError('Toonily family mode changed. Restore it before refreshing this source.')
        if bindings and not item.get('_sourceMangaId'):
            configured=self.config.get('services',{}).get('suwayomi',{}).get('catalog_sources',[])
            from .reading import family_safe
            allowed={str(row['id']):row for row in configured}
            candidates=[{'id':row['mangaId']} for row in bindings if str(row.get('sourceId')) in allowed and (allow_mature or not row.get('requiresMature') and family_safe(self,allowed[str(row['sourceId'])]))]
        elif item.get('_sourceMangaId'):
            candidates=[{'id':item['_sourceMangaId']}]
        else:
            with ThreadPoolExecutor(max_workers=4) as pool:
                searched=list(pool.map(search,self.config.get('illustrated_sources',[])))
            candidates=list({str(row['id']):row for rows,_ in searched for row in rows}.values())
            if not searched:
                raise ServiceError('No connector reading sources are enabled. Enable a built-in source or select a source in Connections.')
            if not candidates and not all(available for _,available in searched):
                raise ServiceError('Some installed reading sources could not be searched. Check the reading-source connection and try again.')
        if not candidates:raise ReadingTitleNotFound('No matching title was found in the enabled reading sources. Try searching for another title spelling or open the source catalog.')
        def chapters(manga):
            try:
                result=self.illustrated_graphql('mutation($id:Int!){fetchChapters(input:{mangaId:$id}){chapters{id name chapterNumber isDownloaded}}}',{'id':int(manga['id'])})
                unique={}
                for row in result['fetchChapters']['chapters']:
                    number=row.get('chapterNumber')
                    if not isinstance(number,(int,float)) or number<0:continue
                    if number not in unique or row.get('isDownloaded'):unique[number]=dict(row,_mangaId=int(manga['id']))
                return sorted(unique.values(),key=lambda c:(c['chapterNumber'],c['id']))
            except (ServiceError,ValueError,TypeError,KeyError):return []
        # Same-title mirrors are alternatives, not an ambiguity requiring approval.
        # Pick the fullest verified source and pin it for subsequent monitoring.
        with ThreadPoolExecutor(max_workers=3) as pool:options=list(pool.map(chapters,candidates))
        best=max(options,key=len,default=[])
        if not best:raise ServiceError('Matching reading sources did not return accessible chapters.')
        return best

    def health(self):
        targets=[]
        clients=self.config.get('download_clients',{})
        for key,title,desc in [('sabnzbd','SABnzbd','Preferred downloads over Usenet.'),('qbittorrent','qBittorrent','Torrent fallback; existing seeding is preserved.')]:
            if key in clients:targets.append((key,title,'Downloads',desc))
        if self.config.get('indexer_connector'):targets.append(('prowlarr','Prowlarr','Search connector','One connection for all your search providers. Manage indexers in Prowlarr.'))
        for key,title in [('plex','Plex'),('emby','Emby'),('jellyfin','Jellyfin'),('grimmory','Grimmory'),('audiobookshelf','Audiobookshelf'),('suwayomi','Suwayomi'),('bazarr','Bazarr')]:
            if key in self.config.get('services',{}):targets.append((key,title,'Libraries & playback',self.config['services'][key].get('description','Your existing library service.')))
        def check(t):
            key,title,group,desc=t
            result={'id':key,'name':title,'group':group,'description':desc,'status':'connected','message':'Connection verified.'}
            try:
                if key=='sabnzbd':self.sab('version')
                elif key=='qbittorrent':
                    s,u=self.qb()
                    with s:
                        r=s.get(u+'/api/v2/app/version',timeout=8);r.raise_for_status()
                elif key=='prowlarr':
                    cfg=self.config['indexer_connector'];self.call('GET',cfg['url'].rstrip('/')+'/api/v1/system/status',headers={'X-Api-Key':cfg['api_key']})
                else:
                    cfg=self.config['services'][key]
                    r=requests.get(cfg['url'].rstrip('/')+cfg.get('health_path','/'),headers=cfg.get('headers',{}),timeout=(3,8),allow_redirects=False)
                    if r.status_code not in (200,301,302,303,307,308,401):raise ServiceError()
                    # A public sign-in page proves reachability, not an authenticated API.
                    result['message']=cfg.get('health_description','Service reachable; sign in there to use your library.')
                return result
            except (ServiceError,requests.RequestException,ValueError,ET.ParseError):
                return dict(result,status='error',message='Connection unavailable. Your other services are unaffected.')
        with ThreadPoolExecutor(max_workers=6) as pool:return list(pool.map(check,targets))

    def search(self,item,unit,*,broaden=False,rejected=frozenset()):
        connector=self.config.get('_builtin') or self.config.get('indexer_connector')
        if not connector and not any(x['enabled'] for x in self.config.get('_direct',[])):raise ServiceError('Configure a direct indexer or Prowlarr first.')
        kind=item['kind']
        category=2000 if kind=='movie' else 5000 if kind in ('tv','anime') else 3030 if kind=='audiobook' else 7020 if kind=='book' else 7030
        titles=list(dict.fromkeys([item['title'],*item.get('aliases',[])]))[:4]
        queries=[]
        from storiesonhand_core.acquisition import joined_apostrophes
        from storiesonhand_core.season_packs import search_range, absolute_search_range
        pack_range=search_range(unit) if unit.get('_pack') else ''
        for title in titles:
            if not isinstance(title,str) or not normalize(title):continue
            suffix=f" S{unit['season']:02}E{unit['episode']:02}" if unit.get('episode') else (' '+str(item.get('originalYear') or item['year']) if kind=='movie' and item.get('year') else '')
            if unit.get('_pack'):
                mapped=unit['_pack'];alternate=any(row.get('_numberingScheme')=='alternate' for row in mapped)
                seasons=sorted({row['scene']['season'] if alternate and row.get('scene') else row['season'] for row in mapped if not alternate or row.get('scene')})
                suffix=pack_range or ((' S'+str(seasons[0]).zfill(2)+('-S'+str(seasons[-1]).zfill(2) if len(seasons)>1 else '')) if seasons else '')
            elif unit.get('_numberingScheme')=='alternate':
                suffix=f" S{unit['scene']['season']:02}E{unit['scene']['episode']:02}" if unit.get('scene') else ''
            if kind in ('book','audiobook') and item.get('authors'):
                suffix=' '+str(item['authors'][0])
            queries.append((title+suffix).strip())
            if title == item['title'] and kind in ('movie','tv','anime'):
                joined = joined_apostrophes(title)
                if joined != title:
                    queries.append((joined+suffix).strip())
                if kind == 'anime' and unit.get('_pack'):
                    absolute_range = absolute_search_range(unit)
                    if absolute_range:
                        queries.append(title+absolute_range)
            if kind=='anime' and unit.get('absolute'):queries.append(title+' '+str(unit['absolute']))
            if unit.get('scene'):queries.append(title+f" S{unit['scene']['season']:02}E{unit['scene']['episode']:02}")
            if unit.get('dateUnique') and unit.get('airDate'):queries.append(title+' '+unit['airDate'])
        if unit.get('episode'):queries.append(item['title']+f" {unit['season']}x{unit['episode']:02}")
        else:queries.append(item['title'])
        if kind in ('book','audiobook'):
            edition=item.get('wantedEdition') or {}
            if edition.get('narrators'):queries.insert(1,queries[0]+' '+str(edition['narrators'][0]))
            if edition.get('isbn'):queries.insert(0,edition['isbn'][0])
        preferred=unit.get('_language',{}).get('language')
        if preferred in LANGUAGES and queries:
            # Keep the broad identity search, then try the language-specific query
            # before less useful aliases when no eligible edition was found.
            queries.insert(1,queries[0]+' '+LANGUAGES[preferred])
        if kind=='movie' and str(item.get('originalYear','')).isdigit():
            previous=str(int(item['originalYear'])-1)
            if previous in (item.get('releaseYears') or []):
                queries.insert(1,item['title']+' '+previous)
        queries=list(dict.fromkeys(queries))
        # Reserve the broad title even when aliases/language fill the budget.
        fallback=item['title'] if kind=='movie' or unit.get('_pack') else None
        if fallback and fallback in queries:queries=[q for q in queries if q!=fallback][:3]+[fallback]
        else:queries=queries[:4]
        if not queries:raise ServiceError('A searchable catalog title is required.')
        def fetch(query):
            from . import video_indexers
            direct,ok=video_indexers.search(self.config,query,category,self.safe_link)
            try:
                if not connector:raise ServiceError()
                with closing(requests.get(connector['url'].rstrip('/')+'/api/v1/search',headers={'X-Api-Key':connector['api_key']},
                               params={'query':query,'type':'search','categories':category},timeout=(3,12),allow_redirects=False,stream=True)) as response:
                    if response.status_code != 200:
                        raise ServiceError()
                    rows = read_json(response, 12_000_000)
                if not isinstance(rows,list):raise ServiceError()
            except (requests.RequestException,ValueError,TypeError,ServiceError):
                if not ok:return [],False
                rows=[]
            results=[]
            for row in direct+rows[:2000]:
                try:
                    protocol=row.get('protocol');link=row.get('magnetUrl') or row.get('downloadUrl') or ''
                    if protocol not in ('usenet','torrent') or (not link.startswith('direct:') and (not connector or not self.safe_link({'url':connector['url'],'protocol':protocol},link))):continue
                    provider=row.get('indexer','Prowlarr')
                    if not isinstance(provider,str) or not provider.strip() or not isinstance(row.get('title'),str):continue
                    release={'provider':provider,'providerId':row.get('indexerId'),'protocol':protocol,
                             'title':row.get('title','')[:500],'size':int(row.get('size') or 0),'seeders':int(row.get('seeders') or 0),
                             'url':link,'guid':str(row.get('guid') or link),'infoHash':row.get('infoHash'),'fetched':time.time()}
                    from storiesonhand_core.release_timing import published_at
                    release['published'] = published_at(row.get('publishDate'))
                    for field in ('languages','language','subtitleLanguages'):
                        if field in row and isinstance(row[field],(list,str)):release[field]=row[field]
                    if type(row.get('indexerFlags')) is int and 0<=row['indexerFlags']<=2**32:release['indexerFlags']=row['indexerFlags']
                    elif isinstance(row.get('indexerFlags'),list) and len(row['indexerFlags'])<=64:
                        release['indexerFlags']=row['indexerFlags']
                    for field in ('releaseGroup','edition'):
                        if isinstance(row.get(field),str) and len(row[field])<=160:release[field]=row[field]
                    if isinstance(row.get('isbn'),(list,str)):release['isbn']=row['isbn']
                    release['assessment']=assess(release,item,unit);results.append(release)
                except (ValueError,TypeError,AttributeError):continue
            return results,True
        # Match the database fingerprint: a duplicate must not silently switch
        # the selected title, provider, protocol or torrent between queries.
        unique={}
        def merge(rows):
            for row in rows:
                key=(row['provider'],row['guid'])
                previous=unique.get(key)
                if previous and any(previous[k]!=row[k] for k in ('providerId','protocol','title','infoHash','size')):
                    previous['identityConflict']=True
                    previous['assessment']=assess(previous,item,unit)
                elif not previous:
                    unique[key]=row
        results,responded=fetch(queries[0])
        merge(results)
        # Broaden only an unproductive search. Never change identity/quality rules
        # merely because a title is sparse, and do not let one query hide others.
        import hashlib
        protocols=self.download_protocols()
        def usable(row):
            return (row['assessment']['eligible'] and (not protocols or row['protocol'] in protocols)
                    and hashlib.sha256((row['provider']+'\0'+row['guid']).encode()).hexdigest() not in rejected)
        if (broaden or not any(usable(row) for row in unique.values())) and len(queries)>1:
            with ThreadPoolExecutor(max_workers=3) as pool:
                for rows,ok in pool.map(fetch,queries[1:]):merge(rows);responded=responded or ok
        if not responded:raise ServiceError('Prowlarr search is unavailable. Check the connector and try again.')
        return sorted(unique.values(),key=lambda r:(not r['assessment']['eligible'],r['protocol']!='usenet',-r['assessment']['score'],-r['assessment'].get('correction',{}).get('revision',0))),1

    @staticmethod
    def safe_link(provider,url):
        parsed=urlsplit(url)
        if parsed.scheme=='magnet':return provider['protocol']=='torrent' and bool(parse_qs(parsed.query).get('xt'))
        origin=urlsplit(provider['url'])
        return parsed.scheme==origin.scheme and not parsed.username and parsed.hostname==origin.hostname and parsed.port==origin.port

    @staticmethod
    def matches_torrent(row, identity, shared=False):
        if not isinstance(row, dict):
            return False
        info_hash = row.get('hash')
        if not isinstance(info_hash, str) or not re.fullmatch(r'(?:[0-9a-fA-F]{40}|[0-9a-fA-F]{64})', info_hash):
            return False
        if shared:
            return info_hash.casefold() == identity.casefold()
        tags = row.get('tags')
        return (identity.startswith('gather-') and row.get('category') == 'gather'
                and isinstance(tags, str)
                and [tag.strip() for tag in tags.split(',') if tag.strip().startswith('gather-')] == [identity])

    @staticmethod
    def confirm_qb_add(session,base,response,tag,expected_hash=None):
        """Support legacy replies and verify newer JSON acknowledgements by tag."""
        rejected='qBittorrent did not accept this release.'
        uncertain='qBittorrent accepted an operation without confirming its torrent. Check the client before retrying.'
        # A proxy/server failure can arrive after the client accepted the upload.
        # Only the documented invalid-file response is a definitive HTTP rejection.
        if response.status_code==415:raise ServiceError(rejected)
        if response.status_code!=200:raise SubmissionUncertain(uncertain)
        if response.text.strip()=='Fails.':raise ServiceError(rejected)
        if response.text.strip()=='Ok.':return
        try:
            reply=response.json()
            counts=[reply[key] for key in ('success_count','pending_count','failure_count')]
            if any(type(n) is not int or n<0 for n in counts) or sum(counts)!=1:raise ValueError()
            # Some clients acknowledge the add before the tag index updates.
            # Retry only empty lookups. Never resend the add or wait past a conflict.
            deadline=time.monotonic()+2
            for delay in (0,0.12,0.35,0.75):
                if delay:
                    if time.monotonic()+delay>=deadline:break
                    time.sleep(delay)
                check=session.get(base+'/api/v2/torrents/info',params={'tag':tag},
                                  timeout=(1,1) if delay else (3,10),allow_redirects=False)
                if check.status_code!=200:raise ValueError()
                rows=check.json()
                if not isinstance(rows,list):raise ValueError()
                if rows or counts[2]:break
            if len(rows)==1:
                row=rows[0]
                if Services.matches_torrent(row, tag) and (
                        not expected_hash or Services.matches_torrent(row, expected_hash, shared=True)):
                    return
            if not rows and counts==[0,0,1]:raise ServiceError(rejected)
        except ServiceError:raise
        except (requests.RequestException,ValueError,TypeError,KeyError,AttributeError):pass
        raise SubmissionUncertain(uncertain)

    def download_protocols(self):
        clients=self.config.get('download_clients',{})
        return [protocol for protocol,name in (('usenet','sabnzbd'),('torrent','qbittorrent'))
                if clients.get(name)]

    def submit(self,release,job_id):
        if release['protocol']=='chapters':
            chapter=int(release['chapterId'])
            try:self.illustrated_graphql('mutation($id:Int!){enqueueChapterDownload(input:{id:$id}){clientMutationId}}',{'id':chapter})
            except ServiceError:raise SubmissionUncertain('Chapter queue did not confirm submission.') from None
            try:self.illustrated_graphql('mutation{startDownloader(input:{}){clientMutationId}}')
            except ServiceError:pass # The accepted chapter remains trackable even if start timed out.
            return 'suwayomi:'+str(chapter)
        if release['protocol'] not in self.download_protocols():
            raise DownloadClientUnavailable('Configure a matching download client before submitting this release.')
        direct=release['url'].startswith('direct:')
        if direct:
            from .video_indexers import resolve
            try:
                origin,link=resolve(self.config,release['url'])
                release=dict(release,url=link)
            except Exception:raise ServiceError('Re-run this search with an enabled direct indexer.') from None
        else:origin=(self.config.get('_builtin') or self.config['indexer_connector'])['url']
        p={'url':origin,'protocol':release['protocol'],'id':release['providerId'],'direct':direct}
        if not self.safe_link(p,release['url']):raise ServiceError('Release link is outside its configured provider.')
        if release['protocol']=='usenet':
            # Check before fetching the NZB. An earlier add can have succeeded
            # even if its response was lost or the client was slow to list it.
            if self.config.get('_video_only'):
                try:
                    receipt = self.recover_submission(release, job_id)
                except ServiceError:
                    raise SubmissionUncertain('Could not verify the SABnzbd queue and history. Check the client before retrying.') from None
                if receipt:
                    return receipt
            content=self.payload(p,release['url'])
            try:
                root=ET.fromstring(content)
                if not root.tag.endswith('nzb'):raise ServiceError('Provider did not return an NZB.')
            except ET.ParseError:raise ServiceError('Provider did not return a valid NZB.') from None
            cfg=self.config['download_clients']['sabnzbd']
            name='Stories on Hand-'+str(job_id)
            try:reply=self.call('POST',cfg['url'].rstrip('/')+'/api',data={'apikey':cfg['api_key'],'output':'json','mode':'addfile','cat':'gather','nzbname':name},files={'nzbfile':(name+'.nzb',content,'application/x-nzb')}).json()
            except Exception:raise SubmissionUncertain('SABnzbd did not confirm submission.') from None
            if isinstance(reply, dict) and reply.get('status') is False and reply.get('nzo_ids') in (None, []):
                raise ServiceError('SABnzbd did not accept this release.')
            identities=reply.get('nzo_ids') if isinstance(reply,dict) else None
            if (not isinstance(reply,dict) or reply.get('status') is not True or not isinstance(identities,list)
                    or len(identities)!=1 or not isinstance(identities[0],str)
                    or not re.fullmatch(r'[A-Za-z0-9_-]{1,256}',identities[0])):
                raise SubmissionUncertain('SABnzbd did not confirm one job identity. Check the client before retrying.')
            return 'sabnzbd:'+identities[0]
        # A unique per-job tag makes an ambiguous add recoverable without duplicates.
        try:s,base=self.qb()
        except (ServiceError,ValueError,requests.RequestException):
            raise DownloadClientUnavailable('qBittorrent could not be reached before submission.') from None
        tag='gather-'+str(job_id)
        with s:
            info_hash=release.get('infoHash')
            if not isinstance(info_hash,str) or not re.fullmatch(r'(?:[a-fA-F0-9]{40}|[a-fA-F0-9]{64})',info_hash):
                info_hash=None
            if info_hash:
                shared=self.qb_submission_lookup(s,base,{'hashes':info_hash})
                if shared:
                    if len(shared)!=1 or not self.matches_torrent(shared[0],release['infoHash'],shared=True):
                        raise DownloadClientUnavailable('The download client returned an unexpected torrent identity. Nothing was submitted.')
                    return 'qbittorrent-shared:'+release['infoHash']
            existing=self.qb_submission_lookup(s,base,{'tag':tag})
            if existing and (len(existing)!=1 or not self.matches_torrent(existing[0],tag)
                    or info_hash and not self.matches_torrent(existing[0],info_hash,shared=True)):
                raise DownloadClientUnavailable('The download client returned an unexpected torrent identity. Nothing was submitted.')
            if not existing:
                data={'category':'gather','tags':tag,'savepath':self.config['download_clients']['qbittorrent']['save_path'],'autoTMM':'false'}
                if self.config.get('_managed_seeds'):
                    # Do not inherit a lower global ratio or inactivity cutoff.
                    data['savepath']=data['savepath'].rstrip('/')+'/'+tag
                    data.update(ratioLimit='-1', inactiveSeedingTimeLimit='-1', shareLimitAction='Stop')
                if self.config.get('_seed_minutes') is not None:
                    data['seedingTimeLimit']=str(self.config['_seed_minutes'])
                files=None
                if release['url'].startswith('magnet:'):data['urls']=release['url']
                else:
                    content=self.payload(p,release['url'])
                    if not content.startswith(b'd'):raise ServiceError('Provider did not return a torrent file.')
                    files={'torrents':('Stories on Hand-'+str(job_id)+'.torrent',content,'application/x-bittorrent')}
                try:r=s.post(base+'/api/v2/torrents/add',data=data,files=files,timeout=(3,15),allow_redirects=False)
                except requests.RequestException:raise SubmissionUncertain('qBittorrent did not confirm submission.') from None
                self.confirm_qb_add(s,base,r,tag,info_hash)
        return 'qbittorrent:'+tag

    @staticmethod
    def qb_submission_lookup(session,base,params):
        # Access/network failures and malformed responses do not prove that
        # a matching torrent is absent. Never add another copy on that basis.
        try:
            response=session.get(base+'/api/v2/torrents/info',params=params,timeout=(3,10),allow_redirects=False)
            if response.status_code!=200:raise ValueError()
            rows=response.json()
            if not isinstance(rows,list) or any(not isinstance(row,dict) for row in rows):raise ValueError()
            return rows
        except (requests.RequestException,ValueError,TypeError):
            raise DownloadClientUnavailable('qBittorrent could not confirm whether this download already exists. Nothing was submitted.') from None

    def recover_submission(self,release,job_id):
        """Read only: identify one owned submission without adding or stopping it."""
        unclear='The client response is incomplete or ambiguous. Check the client before trying again.'
        try:
            if release['protocol']=='chapters':
                chapter=int(release['chapterId'])
                data=self.illustrated_graphql('query($id:Int!){chapter(id:$id){id isDownloaded} downloadStatus{queue{chapter{id}}}}',{'id':chapter})
                stored=data.get('chapter');queue=(data.get('downloadStatus') or {}).get('queue')
                if not isinstance(stored,dict) or not isinstance(queue,list) or type(stored.get('isDownloaded')) is not bool:raise ServiceError(unclear)
                if str(stored.get('id'))!=str(chapter):raise ServiceError(unclear)
                for row in queue:
                    value=row['chapter']['id']
                    if type(value) is not int or value<1:raise ServiceError(unclear)
                if stored['isDownloaded'] or any(str(row['chapter']['id'])==str(chapter) for row in queue):return 'suwayomi:'+str(chapter)
                return None
            if release['protocol']=='usenet':
                name='Stories on Hand-'+str(job_id);found=set()
                for mode in ('queue','history'):
                    reply = self.sab(mode, search=name, limit=1000)
                    if not isinstance(reply, dict) or reply.get('error') or reply.get('status') is False:
                        raise ServiceError(unclear)
                    data = reply.get(mode)
                    if not isinstance(data,dict) or not isinstance(data.get('slots'),list) or len(data['slots'])>=1000:raise ServiceError(unclear)
                    if data.get('error') or data.get('status') is False:
                        raise ServiceError(unclear)
                    if not _sab_count_matches(data):
                        raise ServiceError(unclear)
                    for row in data['slots']:
                        label=row.get('filename' if mode=='queue' else 'name');category=row.get('cat' if mode=='queue' else 'category');identity=row.get('nzo_id')
                        if not isinstance(label,str) or not label or not isinstance(category,str) or not isinstance(identity,str) or not re.fullmatch(r'[A-Za-z0-9_-]{1,256}',identity):raise ServiceError(unclear)
                        if label!=name:continue
                        if category!='gather':raise ServiceError(unclear)
                        found.add(identity)
                if len(found)>1:raise ServiceError(unclear)
                return 'sabnzbd:'+next(iter(found)) if found else None
            if release['protocol']!='torrent':raise ServiceError('This source does not support submission recovery.')
            session,base=self.qb();tag='gather-'+str(job_id)
            with session:
                response=session.get(base+'/api/v2/torrents/info',params={'tag':tag},timeout=(3,10),allow_redirects=False)
                if response.status_code!=200:raise ServiceError(unclear)
                rows=response.json()
                # A removed tag cannot prove absence. Never adopt an unrelated
                # torrent by hash or clear an existing but untagged transfer.
                expected = release.get('infoHash')
                if rows == [] and expected:
                    if not isinstance(expected, str) or not re.fullmatch(r'(?:[a-fA-F0-9]{40}|[a-fA-F0-9]{64})', expected):
                        raise ServiceError(unclear)
                    if self.qb_submission_lookup(session, base, {'hashes': expected}):
                        raise ServiceError(unclear)
            if not isinstance(rows,list) or len(rows)>1:raise ServiceError(unclear)
            if not rows:return None
            row=rows[0];expected=release.get('infoHash')
            if not self.matches_torrent(row, tag):raise ServiceError(unclear)
            if expected and str(row.get('hash','')).casefold()!=str(expected).casefold():raise ServiceError(unclear)
            return 'qbittorrent:'+tag
        except ServiceError:raise
        except (requests.RequestException,ValueError,TypeError,KeyError,AttributeError):raise ServiceError(unclear) from None

    def stop_owned(self,identity):
        client,value=identity.split(':',1)
        if client=='sabnzbd':
            slots=self.sab('queue',limit=200).get('queue',{}).get('slots',[])
            slot=next((s for s in slots if s.get('nzo_id')==value),None)
            if not slot or slot.get('cat')!='gather':raise ServiceError('This is not an active Stories on Hand download. Check the client first.')
            reply=self.sab('queue',name='delete',value=value,del_files=0)
            if not reply.get('status'):raise ServiceError('The old download could not be stopped.')
        elif client=='qbittorrent':
            s,base=self.qb()
            with s:
                rows=s.get(base+'/api/v2/torrents/info',params={'tag':value},timeout=10,allow_redirects=False).json()
                if not isinstance(rows,list) or len(rows)!=1 or not self.matches_torrent(rows[0],value):raise ServiceError('This torrent is outside Stories on Hand’s own category.')
                if rows[0].get('progress',0)>=1:return # Completed torrents keep seeding.
                r=s.post(base+'/api/v2/torrents/stop',data={'hashes':rows[0]['hash']},timeout=10,allow_redirects=False)
                if r.status_code!=200:raise ServiceError('The old torrent could not be stopped.')
        else:raise ServiceError('This download is shared with another app or source. Stop it there before changing versions.')

    def payload(self,provider,url):
        if provider.get('direct'):
            from .video_indexers import get_bytes
            if not self.safe_link(provider,url):raise ServiceError('Indexer address changed.')
            try:return get_bytes(url)
            except Exception:raise ServiceError('Direct download metadata unavailable.') from None
        connector=self.config.get('_builtin') or self.config['indexer_connector'];headers={'X-Api-Key':connector['api_key']}
        if not self.safe_link(provider,url) or url.startswith('magnet:'):raise ServiceError('The download must begin through Prowlarr.')
        allowed_host=None
        try:
            for _ in range(4):
                with requests.get(url,headers=headers,stream=True,timeout=(3,15),allow_redirects=False) as r:
                    if r.status_code in (301,302,303,307,308):
                        target=urljoin(url,r.headers.get('Location',''));parsed=urlsplit(target)
                        if allowed_host is None:
                            # Read only the public base host. Individual indexer
                            # credentials/configuration are not stored in Stories on Hand.
                            data=self.call('GET',connector['url'].rstrip('/')+'/api/v1/indexer/'+str(int(provider['id'])),headers={'X-Api-Key':connector['api_key']}).json()
                            base=next((f.get('value','') for f in data.get('fields',[]) if f.get('name')=='baseUrl'),'')
                            allowed_host=urlsplit(base)
                        normalize_host=lambda host:re.sub(r'^(?:api\.|www\.)','',(host or '').lower().rstrip('.'))
                        if (parsed.scheme!='https' or parsed.username or not allowed_host.hostname
                            or normalize_host(parsed.hostname)!=normalize_host(allowed_host.hostname)
                            or (parsed.port or 443)!=(allowed_host.port or 443)):
                            raise ServiceError('Prowlarr redirected outside its configured provider. Choose another version.')
                        # Never forward the Prowlarr key to the provider, even
                        # when the provider itself supplied a signed download URL.
                        headers={};url=target;continue
                    if r.status_code!=200:raise ServiceError('Provider did not return a download file.')
                    content=bytearray()
                    for chunk in r.iter_content(65536):
                        content.extend(chunk)
                        if len(content)>8_000_000:raise ServiceError('Download metadata exceeds the size limit.')
                    return bytes(content)
            raise ServiceError('Too many download redirects. Choose another version.')
        except requests.RequestException:raise ServiceError('Provider download file is unavailable.') from None

    def sab_job(self,mode,identifier):
        # Searching the tracked ID avoids missing a job on a busy client.
        payload=self.sab(mode,nzo_ids=identifier,limit=20)
        part=payload.get(mode) if isinstance(payload,dict) else None
        rows=part.get('slots') if isinstance(part,dict) else None
        # A client restarting can return an error alongside an empty queue.
        # Only successful reads can count toward a missing-transfer decision.
        if (not isinstance(rows,list) or len(rows)>1 or not _sab_count_matches(part)
                or payload.get('error') or payload.get('status') is False
                or part.get('error') or part.get('status') is False
                or any(not isinstance(row,dict) or row.get('nzo_id')!=identifier for row in rows)):
            raise ServiceError('SABnzbd did not return an unambiguous job status.')
        return rows[0] if rows else None

    def progress(self, identity, submission=None, expected_hash=None):
        client,identifier=identity.split(':',1)
        if client=='suwayomi':
            data=self.illustrated_graphql('query($id:Int!){chapter(id:$id){id isDownloaded pageCount}}',{'id':int(identifier)})
            chapter=data.get('chapter') if isinstance(data,dict) else None
            if (not isinstance(chapter,dict) or type(chapter.get('id')) is not int or
                    chapter['id']!=int(identifier) or type(chapter.get('isDownloaded')) is not bool):
                raise ServiceError('The reading source did not confirm this chapter.')
            done=chapter['isDownloaded']
            return {'state':'importing' if done else 'downloading','progress':100 if done else 0,
                    'path':'suwayomi:'+identifier if done else None,
                    'message':'Checking chapter archive' if done else 'Downloading chapter from its source'}
        if client=='sabnzbd':
            slot=self.sab_job('queue',identifier)
            if slot is not None:
                if submission and (slot.get('cat')!='gather' or slot.get('filename')!='Stories on Hand-'+submission):
                    return {'state':'blocked','progress':0,
                            'message':'SABnzbd queue entry changed. Check the job name and category before reconnecting.'}
                try:value=float(str(slot.get('percentage',0)).strip('%'))
                except ValueError:raise ServiceError('SABnzbd returned an invalid progress value.') from None
                if not math.isfinite(value) or not 0<=value<=100:
                    raise ServiceError('SABnzbd returned an invalid progress value.')
                status=slot.get('status')
                messages={'Paused':'Paused in SABnzbd','Queued':'Queued in SABnzbd',
                          'Propagating':'Waiting for the release in SABnzbd','Fetching':'Fetching repair data in SABnzbd'}
                return {'state':'downloading','progress':value,'eta_seconds':download_eta(client,slot),
                        'message':messages.get(status,'Downloading in SABnzbd') if isinstance(status,str) else 'Downloading in SABnzbd'}
            slot=self.sab_job('history',identifier)
            if slot is None:
                raise DownloadNotPresent('SABnzbd returned neither a queued nor a historical job.')
            if (slot.get('category', 'gather') != 'gather' or
                    submission and (slot.get('category') != 'gather' or slot.get('name') != 'Stories on Hand-' + submission)):
                return {'state': 'blocked', 'progress': 0,
                        'message': 'SABnzbd history does not match the submitted job. Check the client.'}
            status=slot.get('status')
            if status=='Completed':
                source=slot.get('storage')
                if not isinstance(source,str) or not source.strip():
                    return {'state':'blocked','progress':100,'eta_seconds':None,
                            'message':'SABnzbd completed this job without a file location. Check its folders, then retry import.'}
                return {'state':'importing','progress':100,'path':source,'eta_seconds':None,'message':'Checking downloaded files'}
            if status=='Failed':
                incomplete='cannot be completed' in str(slot.get('fail_message','')).casefold()
                return {'state':'failed','progress':0,'eta_seconds':None,
                        'message':'SABnzbd could not complete this copy.' if incomplete else 'Download failed. An admin can choose another release.'}
            # History contains in-progress repair and unpack jobs as well.
            return {'state':'downloading','progress':100,'eta_seconds':None,
                    'message':'SABnzbd is still processing the download. Waiting for completion.'}
        if client not in ('qbittorrent','qbittorrent-shared'):
            raise ServiceError('Unknown download client. Review the job before retrying.')
        s,base=self.qb()
        with s:
            response=s.get(base+'/api/v2/torrents/info',params={'hashes' if client=='qbittorrent-shared' else 'tag':identifier},timeout=10,allow_redirects=False)
            if response.status_code!=200:
                raise ServiceError('qBittorrent could not confirm the torrent status. Try again shortly.')
            slots=response.json()
        if not isinstance(slots,list) or any(not isinstance(row,dict) for row in slots):
            raise ServiceError('qBittorrent returned an incomplete torrent status.')
        if not slots:
            raise DownloadNotPresent('qBittorrent did not return the tracked torrent.')
        if (len(slots) != 1 or not self.matches_torrent(slots[0], identifier, client == 'qbittorrent-shared')
                or (submission and client == 'qbittorrent' and identifier != 'gather-' + submission)
                or (expected_hash and (not isinstance(expected_hash, str)
                                       or not self.matches_torrent(slots[0], expected_hash, shared=True)))):
            return {'state':'blocked','progress':0,'message':'Could not identify this torrent. An admin must check the client.'}
        slot=slots[0];value=slot.get('progress');state=slot.get('state')
        if type(value) not in (int,float) or not 0<=value<=1:
            raise ServiceError('qBittorrent returned an invalid progress value.')
        if state in ('error','missingFiles'):
            return {'state':'blocked','progress':value*100,'eta_seconds':None,
                    'message':'qBittorrent reports an error or missing files. Fix it in the client, then retry import.'}
        done=value==1 and state in ('uploading','pausedUP','stoppedUP','queuedUP','stalledUP','forcedUP')
        path=slot.get('content_path') if done else None
        if done and (not isinstance(path,str) or not path.strip()):
            return {'state':'blocked','progress':100,'eta_seconds':None,
                    'message':'qBittorrent completed this job without a file location. Check its folders, then retry import.'}
        settling=value==1 and not done
        hold=self.config.get('_torrent_hold',0)
        if done and hold:
            completed=slot.get('completion_on')
            if type(completed) not in (int,float) or not math.isfinite(completed) or completed<=0:
                return dict(state='blocked',progress=100,eta_seconds=None,message='Missing torrent completion time. Check qBittorrent before retrying import.')
            remaining=math.ceil(completed+hold*60-time.time())
            if remaining>0:
                return dict(state='downloading',progress=100,eta_seconds=remaining,path=None,
                            message=f'Torrent complete. Library import in {math.ceil(remaining/60)} min.')
        seed = {'_observedHash':slot['hash']} if done and client=='qbittorrent' and self.config.get('_managed_seeds') else {}
        return {**seed,'state':'importing' if done else 'downloading','progress':value*100,
                'eta_seconds':None if value==1 else download_eta(client,slot),'path':path,
                'message':'Checking downloaded files' if done else
                'Waiting for qBittorrent to finish checking or moving files' if settling else 'Downloading in qBittorrent'}
