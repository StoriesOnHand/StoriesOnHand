"""Original SubDL v2 adapter: exact title IDs and individual UTF-8 SRT files."""
import re
from .subtitle_providers import document,remote,release_key,clean_srt,SubtitleProviderError,MAX_FILE

API='https://api.subdl.com'
FILES='https://dl.subdl.com'
FILE_PATH=r'/subtitle/([A-Za-z0-9_-]{1,100})/([A-Za-z0-9_-]{1,100})'


def search(identity,language,settings,*,hearing,forced):
    # This API has no documented forced-only marker. Never infer it from a name.
    if forced:return []
    params={'type':'tv' if identity.get('episode') else 'movie','languages':language,'unpack':1,'subs_per_page':30}
    imdb=identity.get('imdbId');tmdb=identity.get('tmdbId')
    if isinstance(imdb,str) and re.fullmatch(r'tt\d{5,12}',imdb):params['imdb_id']=imdb
    elif type(tmdb) is int and tmdb>0:params['tmdb_id']=tmdb
    else:return []
    if identity.get('episode'):params.update(season=identity['season'],episode=identity['episode'])
    if hearing=='exclude':params['hi']=0
    data=document('GET',API+'/api/v2/subtitles/search',headers={'Authorization':'Bearer '+settings['api_key'],'Accept':'application/json'},params=params)
    if data.get('status') is not True:raise SubtitleProviderError('SubDL could not complete the search. Check its connection and allowance.')
    titles=data.get('results');rows=data.get('subtitles')
    if not isinstance(titles,list) or not isinstance(rows,list):raise SubtitleProviderError('SubDL returned an invalid result list.')
    # The documented subtitles array belongs to the FIRST resolved title only.
    first=titles[0] if titles and isinstance(titles[0],dict) else {}
    if first.get('type')!=params['type']:return []
    if ('imdb_id' in params and first.get('imdb_id')!=params['imdb_id']) or ('tmdb_id' in params and str(first.get('tmdb_id'))!=str(params['tmdb_id'])):return []
    result=[];seen=set()
    for row in rows[:100]:
        if not isinstance(row,dict) or not isinstance(row.get('unpack_files'),list):continue
        parent=row.get('n_id')
        archive=re.fullmatch(r'/subtitle/([A-Za-z0-9_-]{1,100})\.zip',str(row.get('url','')))
        if parent is None and archive:parent=archive[1]
        if not isinstance(parent,str) or not re.fullmatch(r'[A-Za-z0-9_-]{1,100}',parent):continue
        for file in row['unpack_files'][:300]:
            if not isinstance(file,dict) or str(file.get('format','')).lower()!='srt' or str(file.get('language','')).lower()!=language:continue
            uri=file.get('url');match=re.fullmatch(FILE_PATH,uri) if isinstance(uri,str) else None
            if not match or match[1]!=parent or match[2]!=file.get('file_n_id') or uri in seen:continue
            if type(file.get('size')) is not int or not 0<file['size']<=MAX_FILE:continue
            if identity.get('episode') and (type(file.get('season')) is not int or type(file.get('episode')) is not int or file.get('season')!=identity['season'] or file.get('episode')!=identity['episode']):continue
            if type(file.get('hi')) is not bool or (hearing=='exclude' and file['hi']):continue
            release=str(file.get('release_name') or file.get('name') or '')[:500]
            exact=bool(identity.get('release') and release_key(identity['release'])==release_key(release))
            seen.add(uri)
            result.append(dict(provider='subdl',fileId=file['file_n_id'],uri=uri,release=release,language=language,hearingImpaired=file['hi'],forced=False,exact=exact,hashMatch=False,downloads=0))
            if len(result)>=100:return result
    return result


def download(candidate):
    uri=candidate.get('uri');match=re.fullmatch(FILE_PATH,uri) if isinstance(uri,str) else None
    if not match or match[2]!=candidate.get('fileId'):raise ValueError('Search again before downloading this subtitle.')
    # Public individual-file endpoint. No account key, query, archive or off-host redirect.
    return clean_srt(remote('GET',FILES+uri,limit=MAX_FILE))
