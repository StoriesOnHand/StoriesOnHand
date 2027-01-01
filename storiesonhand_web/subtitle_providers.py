"""Original, bounded subtitle adapters. No Bazarr or Servarr service is used."""
from pathlib import Path
import hashlib
import json
import re
import unicodedata
import struct
import time
from urllib.parse import urlsplit, urljoin, quote

import requests
from storiesonhand_core.languages import LANGUAGES
from .services import ServiceError
from .subtitle_languages import SubtitleLanguages

API='https://api.opensubtitles.com/api/v1'
GEST='https://api.gestdown.info'
GEST_FILE_ID=r'(?:[A-Za-z0-9-]{1,100}|sp_[A-Za-z0-9-]{1,80}_ep_\d{1,5}|sp_[A-Za-z0-9]{1,80}_entry_[A-Za-z0-9]{1,80})'
FILE_HOSTS=frozenset(('dl.opensubtitles.com','www.opensubtitles.com'))
MAX_FILE=4_000_000


class SubtitleProviderError(ServiceError):
    def __init__(self,message,*,retry_after=900):
        super().__init__(message);self.retry_after=retry_after


def retry_delay(response, minimum):
    # Bound provider-specified delays and never shorten the local cooldown.
    import math
    from email.utils import parsedate_to_datetime
    value=getattr(response,'headers',{}).get('Retry-After')
    if not isinstance(value,str) or len(value)>100:return minimum
    value=value.strip()
    try:
        if re.fullmatch(r'[0-9]+',value):
            delay=int(value)
        else:
            date=parsedate_to_datetime(value)
            if date.tzinfo is None:return minimum
            delay=math.ceil(date.timestamp()-time.time())
    except (ValueError,TypeError,OverflowError,OSError,IndexError):
        return minimum
    return min(604800,max(minimum,delay))


def response_bytes(response,limit):
    try:
        if response.status_code in (423,429):raise SubtitleProviderError('The subtitle provider is busy or rate-limited. A later retry is scheduled.',retry_after=retry_delay(response,3600))
        if response.status_code in (401,403):raise SubtitleProviderError('The subtitle provider rejected access. Check its connection and download allowance.',retry_after=86400)
        if response.status_code!=200:raise SubtitleProviderError('The subtitle provider is unavailable. Existing files were kept.',retry_after=retry_delay(response,900))
        chunks=[];size=0;started=time.monotonic()
        for chunk in response.iter_content(65536):
            size+=len(chunk)
            if size>limit or time.monotonic()-started>25:raise SubtitleProviderError('The subtitle response exceeded its size or time limit.')
            chunks.append(chunk)
        return b''.join(chunks)
    finally:response.close()


def remote(method,url,*,headers=None,params=None,body=None,limit=2_000_000,file_download=False):
    try:
        if file_download:
            parsed=urlsplit(url)
            if method!='GET' or headers or params or body or parsed.scheme!='https' or parsed.hostname not in FILE_HOSTS or parsed.port not in (None,443) or parsed.username or parsed.password:
                raise SubtitleProviderError('The provider returned an unsupported download address.')
        with requests.Session() as session:
            session.trust_env=False;origin=urlsplit(url)
            for attempt in range(3):
                response=session.request(method,url,headers=headers or {'User-Agent':'StoriesOnHand/0.3'},params=dict(sorted(params.items())) if params else None,json=body,
                    timeout=(3,12),allow_redirects=False,stream=True)
                if response.status_code in (301,302,303,307,308):
                    location=response.headers.get('Location','');response.close();target=urlsplit(urljoin(url,location))
                    same_origin=(target.scheme,target.hostname,target.port)==(origin.scheme,origin.hostname,origin.port)
                    public_file=file_download and target.scheme=='https' and target.hostname in FILE_HOSTS and target.port in (None,443)
                    if method!='GET' or attempt==2 or not location or not (same_origin or public_file) or target.username or target.password:
                        raise SubtitleProviderError('The subtitle provider returned an unsupported redirect.')
                    url=target.geturl();params=None;continue
                return response_bytes(response,limit)
    except requests.RequestException:raise SubtitleProviderError('The subtitle provider could not be reached. Check its connection and try again later.') from None
    except ValueError:raise SubtitleProviderError('The subtitle provider returned an invalid address.') from None


def document(method,url,**kwargs):
    try:
        value=json.loads(remote(method,url,**kwargs))
        if not isinstance(value,dict):raise ValueError()
        return value
    except (ValueError,UnicodeError):raise SubtitleProviderError('The subtitle provider returned an unreadable response.') from None


def movie_hash(stream,size):
    """OpenSubtitles' public file-hash protocol, from an already verified fd."""
    if size<131072:return None
    stream.seek(0);first=stream.read(65536);stream.seek(size-65536);last=stream.read(65536)
    if len(first)!=65536 or len(last)!=65536:raise SubtitleProviderError('The video changed while checking its subtitle identity.')
    return f'{(size+sum(struct.unpack("<8192Q",first))+sum(struct.unpack("<8192Q",last)))&0xffffffffffffffff:016x}'


def release_key(value):
    # Preserve scripts and combining marks. Distinct titles may share the same
    # episode number and encoding tags, or have no ASCII letters whatsoever.
    stem = re.sub(r'\.(?:mkv|mp4|avi|srt)$', '', str(value or ''), flags=re.I)
    text = unicodedata.normalize('NFKC', stem).casefold()
    return ''.join(c for c in text if c.isalnum() or unicodedata.category(c).startswith('M'))


def release_matches(expected, actual):
    key = release_key(expected)
    return bool(key and any(c.isalnum() for c in key) and key == release_key(actual))


def variant_tags(release):
    text = str(release or '').casefold()
    source = set()
    for label, pattern in (('web', r'web(?:[ ._-]?(?:dl|rip))?'), ('disc', r'blu[ ._-]?ray|bd(?:rip|remux)'), ('tv', 'hdtv')):
        if re.search(r'(?<![a-z0-9])(?:'+pattern+r')(?![a-z0-9])', text):
            source.add(label)
    resolution = set(re.findall(r'(?<!\d)(480|576|720|1080|2160)p(?!\d)', text))
    return source, resolution


def match_evidence(row, identity):
    """Review points only. A score alone never authorizes a download."""
    expected = variant_tags(identity.get('release'))
    tags = variant_tags(row.get('release'))
    points = 30
    reasons = []
    for name, weight, left, right in zip(('source', 'resolution'), (20, 10), expected, tags):
        if left and right:
            same = len(left) == 1 and left == right
            points += weight if same else -weight
            reasons.append(('Same ' if same else 'Check ') + name)
    if row.get('exact'):
        points = 100 if row.get('hashMatch') is True else 80
    return {'matchScore': points, 'matchReasons': reasons}


def rank_matches(results, identity, hearing):
    def order(row):
        score = match_evidence(row, identity)['matchScore']
        return (not row['exact'], not row['hashMatch'], row['hearingImpaired']!=(hearing=='prefer'),
                -score, -row['downloads'])
    results.sort(key=order)


def clean_srt(content):
    if not content or len(content)>MAX_FILE:raise SubtitleProviderError('The subtitle file is empty or too large.')
    try:text=content.decode('utf-8-sig')
    except UnicodeError:raise SubtitleProviderError('This subtitle is not a supported UTF-8 SRT file. Choose another result.') from None
    text=text.replace('\r\n','\n').replace('\r','\n').strip()
    if '\0' in text or re.search(r'<\s*(?:html|script|iframe|svg|body)\b',text,re.I):raise SubtitleProviderError('The provider returned a webpage instead of a subtitle file.')
    blocks=re.split(r'\n\s*\n',text);output=[];previous=-1
    if len(blocks)>20000:raise SubtitleProviderError('This subtitle contains too many cues.')
    def stamp(value):
        hour,minute,second,milli=map(int,re.split('[:,]',value))
        if hour>47 or minute>59 or second>59:raise ValueError()
        return ((hour*60+minute)*60+second)*1000+milli
    try:
        for block in blocks:
            if len(block)>11000:raise ValueError()
            lines=block.split('\n')
            if len(lines)<3 or not lines[0].strip().isdigit():raise ValueError()
            match=re.fullmatch(r'(\d{2}:\d{2}:\d{2},\d{3})\s+-->\s+(\d{2}:\d{2}:\d{2},\d{3})',lines[1].strip())
            if not match:raise ValueError()
            start,end=map(stamp,match.groups())
            if start<previous or end<=start:raise ValueError()
            previous=start
            # Keep timing, discard active/renderer-specific markup and controls.
            raw_caption='\n'.join(lines[2:])
            if len(raw_caption)>10000:raise ValueError()
            caption=re.sub(r'<[^<>]*>','',raw_caption)
            caption=''.join(c for c in caption if c in '\n\t' or ord(c)>=32).strip()
            # Removing a markup-only line must not introduce an SRT cue separator.
            caption='\n'.join(line for line in caption.split('\n') if line.strip())
            if not caption or len(caption)>10000:raise ValueError()
            output.append(f'{len(output)+1}\n{match[1]} --> {match[2]}\n{caption}')
    except (ValueError,TypeError):raise SubtitleProviderError('The subtitle timing or text is invalid. Choose another result.') from None
    return ('\n\n'.join(output)+'\n').encode('utf-8')


class SubtitleProviders:
    def __init__(self,config):
        self.config=config;self.language_catalog=SubtitleLanguages(lambda:document('GET',API+'/infos/languages',limit=65536))

    def search(self,identity,language,*,hearing='any',forced=False):
        if not isinstance(language,str) or not re.fullmatch(r'[a-z]{2,3}(?:-[a-z]{2,3})?',language):raise ValueError('Choose a supported subtitle language.')
        settings=self.config.get('services',{}).get('opensubtitles',{})
        results=[];errors=[];responded=False
        if settings.get('api_key'):
            try:results.extend(self.opensubtitles(identity,language,settings,hearing=hearing,forced=forced));responded=True
            except SubtitleProviderError as error:errors.append(error)
        subdl=self.config.get('services',{}).get('subdl',{})
        # SubDL cannot identify forced tracks. A skipped adapter must not
        # count as a successful response from a capable provider.
        if not forced and subdl.get('api_key') and language in LANGUAGES:
            from .subdl import search
            try:results.extend(search(identity,language,subdl,hearing=hearing,forced=forced));responded=True
            except SubtitleProviderError as error:errors.append(error)
        if identity.get('tvdbId') and not forced and language in LANGUAGES:
            try:results.extend(self.gestdown(identity,language,hearing=hearing));responded=True
            except SubtitleProviderError as error:errors.append(error)
        longest=max(errors,key=lambda error:error.retry_after,default=None)
        if not responded and longest:raise longest
        if forced and not responded:raise SubtitleProviderError('Connect OpenSubtitles to search for missing forced tracks.',retry_after=86400)
        if not responded:raise SubtitleProviderError('Connect OpenSubtitles or SubDL for movie subtitles, or use a show with a verified TVDB identity.',retry_after=86400)
        rank_matches(results, identity, hearing)
        return results,longest.retry_after if longest else 0

    @staticmethod
    def opensubtitles(identity,language,settings,*,hearing,forced):
        params={'languages':language,'type':'episode' if identity.get('episode') else 'movie','foreign_parts_only':'only' if forced else 'exclude'}
        if hearing=='exclude':params['hearing_impaired']='exclude'
        imdb=identity.get('imdbId');tmdb=identity.get('tmdbId')
        if imdb and re.fullmatch(r'tt\d{5,12}',str(imdb)):params['parent_imdb_id' if identity.get('episode') else 'imdb_id']=int(str(imdb)[2:])
        elif type(tmdb) is int and tmdb>0:params['parent_tmdb_id' if identity.get('episode') else 'tmdb_id']=tmdb
        else:return []
        if identity.get('episode'):params.update(season_number=identity['season'],episode_number=identity['episode'])
        if identity.get('hash'):params['moviehash']=identity['hash']
        headers={'Api-Key':settings['api_key'],'User-Agent':'StoriesOnHand/0.3','Accept':'application/json'}
        data=document('GET',API+'/subtitles',headers=headers,params=params)
        rows=data.get('data',[])
        if type(data.get('total_pages')) is int and data['total_pages']>1 and isinstance(rows,list):
            second=document('GET',API+'/subtitles',headers=headers,params=dict(params,page=2)).get('data',[])
            if isinstance(second,list):rows=rows[:100]+second[:100]
        if not isinstance(rows,list):raise SubtitleProviderError('The subtitle provider returned an invalid result list.')
        results=[]
        for row in rows[:200]:
            if not isinstance(row,dict) or not isinstance(row.get('attributes'),dict):continue
            a=row['attributes']
            feature=a.get('feature_details')
            if not isinstance(feature,dict):continue
            if any(k in a and type(a[k]) is not bool for k in ('foreign_parts_only','hearing_impaired')):continue
            if a.get('language')!=language or bool(a.get('foreign_parts_only'))!=forced or (hearing=='exclude' and a.get('hearing_impaired')):continue
            expected=identity.get('episode')
            if expected:
                if feature.get('season_number')!=identity['season'] or feature.get('episode_number')!=expected:continue
                matches=(params.get('parent_tmdb_id') and feature.get('parent_tmdb_id')==params['parent_tmdb_id']) or (params.get('parent_imdb_id') and feature.get('parent_imdb_id')==params['parent_imdb_id'])
            else:matches=(params.get('tmdb_id') and feature.get('tmdb_id')==params['tmdb_id']) or (params.get('imdb_id') and feature.get('imdb_id')==params['imdb_id'])
            if not matches:continue
            files=a.get('files',[])
            # One SRT alongside one video; multipart subtitles require review elsewhere.
            if not isinstance(files,list) or len(files)!=1 or not isinstance(files[0],dict) or type(files[0].get('file_id')) is not int or not 0<files[0]['file_id']<2**63:continue
            release=a.get('release') or files[0].get('file_name') or ''
            if not isinstance(release,str):continue
            release=release[:500]
            count=a.get('download_count')
            if type(count) is not int:count=0
            exact=release_matches(identity.get('release'),release)
            hashed=bool(identity.get('hash') and a.get('moviehash_match') is True)
            results.append(dict(provider='opensubtitles',fileId=files[0]['file_id'],release=release,language=language,
                hearingImpaired=bool(a.get('hearing_impaired')),forced=forced,exact=exact or hashed,hashMatch=hashed,downloads=min(10**9,max(0,count))))
        return results

    @staticmethod
    def gestdown(identity,language,*,hearing):
        tvdb=identity['tvdbId'];season=identity.get('season');episode=identity.get('episode')
        if type(tvdb) is not int or tvdb<1 or type(season) is not int or type(episode) is not int or episode<1:return []
        shows=document('GET',GEST+'/shows/external/tvdb/'+str(tvdb)).get('shows',[])
        results=[]
        if not isinstance(shows,list):raise SubtitleProviderError('The subtitle provider returned an invalid show list.')
        for show in shows[:3]:
            if not isinstance(show,dict):continue
            sid=show.get('id')
            if show.get('tvDbId')!=tvdb or not isinstance(sid,str) or not re.fullmatch(r'[A-Za-z0-9-]{1,80}',sid):continue
            data=document('GET',f'{GEST}/subtitles/get/{sid}/{season}/{episode}/'+quote(LANGUAGES[language],safe=''))
            matches=data.get('matchingSubtitles',[])
            if not isinstance(matches,list):raise SubtitleProviderError('The subtitle provider returned an invalid subtitle list.')
            for row in matches[:200]:
                if not isinstance(row,dict):continue
                from .subtitle_languages import subtitle_language
                declared=[row[k] for k in ('language','languageCode') if row.get(k)]
                if any(not isinstance(v,str) or (v.casefold()!=LANGUAGES[language].casefold() and subtitle_language(v)!=language) for v in declared):continue
                if row.get('forced') or row.get('foreignPartsOnly'):continue
                uri=row.get('downloadUri');rid=row.get('subtitleId')
                if row.get('completed') is not True or not isinstance(uri,str) or not re.fullmatch('/subtitles/download/'+GEST_FILE_ID,uri):continue
                if not isinstance(rid,str) or not re.fullmatch(GEST_FILE_ID,rid):continue
                if uri!='/subtitles/download/'+rid:continue
                if hearing=='exclude' and row.get('hearingImpaired'):continue
                release=str(row.get('version') or '')[:500]
                exact=any(release_matches(identity.get('release'),v) for v in release.split(','))
                results.append(dict(provider='gestdown',fileId=rid,uri=uri,release=release,language=language,hearingImpaired=bool(row.get('hearingImpaired')),forced=False,exact=exact,hashMatch=False,downloads=0))
        return results

    def download(self,candidate):
        if candidate['provider']=='subdl':
            from .subdl import download
            if not self.config.get('services',{}).get('subdl',{}).get('api_key'):raise SubtitleProviderError('Connect SubDL before downloading this result.')
            return download(candidate)
        if candidate['provider']=='gestdown':
            uri=candidate.get('uri','')
            if not re.fullmatch('/subtitles/download/'+GEST_FILE_ID,uri):raise ValueError('Search again before downloading this subtitle.')
            return clean_srt(remote('GET',GEST+uri,limit=MAX_FILE))
        if candidate['provider']!='opensubtitles' or type(candidate.get('fileId')) is not int:raise ValueError('Choose a supported subtitle result.')
        settings=self.config.get('services',{}).get('opensubtitles',{})
        if not settings.get('api_key'):raise SubtitleProviderError('Connect OpenSubtitles before downloading this result.')
        data=document('POST',API+'/download',headers={'Api-Key':settings['api_key'],'User-Agent':'StoriesOnHand/0.3','Accept':'application/json'},body={'file_id':candidate['fileId'],'sub_format':'srt'})
        link=data.get('link','');parsed=urlsplit(link)
        if parsed.scheme!='https' or parsed.hostname not in FILE_HOSTS or parsed.port not in (None,443) or parsed.username or parsed.password:raise SubtitleProviderError('The provider returned an unsupported download address. Existing files were kept.')
        # Credentials are sent to the API only, never to the file download host.
        return clean_srt(remote('GET',link,limit=MAX_FILE,file_download=True))
