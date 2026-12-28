"""Authenticated Audiobookshelf library integration; never proxy an admin session."""
from contextlib import closing
from pathlib import Path
import hashlib
import json
import re
import sqlite3
import time
import requests

from .addresses import valid_url
from .services import ServiceError

AUDIO={'.m4b','.mp3','.m4a','.flac','.ogg','.opus','.aac','.wav'}
POLICY={'enabled':False,'libraries':[],'notifyImports':False}


def identifier(value):
    if not isinstance(value,str) or not re.fullmatch(r'[A-Za-z0-9_-]{1,100}',value):raise ValueError('Choose an existing Audiobookshelf library or book.')
    return value


def policy(config):return dict(POLICY,**config.get('_audiobookshelf',{}))


def load_policy(config,database):
    with closing(sqlite3.connect(database)) as db:
        if db.execute("SELECT 1 FROM sqlite_master WHERE name='engine_setting'").fetchone():
            row=db.execute("SELECT value FROM engine_setting WHERE key='audiobookshelf-policy'").fetchone()
            if row:config['_audiobookshelf']=json.loads(row[0])


def signature(config):
    setting=config.get('services',{}).get('audiobookshelf',{})
    return hashlib.sha256(json.dumps([setting,policy(config),config.get('library_inventory',{}).get('path_mappings',{}).get('audiobookshelf',{})],sort_keys=True).encode()).hexdigest()


def active(config):
    setting=config.get('services',{}).get('audiobookshelf',{});selected=policy(config)
    return bool(selected['enabled'] and selected['libraries'] and setting.get('url') and setting.get('api_key'))


class Audiobookshelf:
    def __init__(self,config):
        self.config=config;self.setting=dict(config.get('services',{}).get('audiobookshelf',{}))
        self.base=valid_url(self.setting.get('url','')) if self.setting.get('url') else ''
        self.key=self.setting.get('api_key','')

    def request(self,method,path,*,params=None,body=None,json_response=True):
        if not self.base or not self.key:raise ServiceError('Connect Audiobookshelf with its address and API key first.')
        if not path.startswith('/api/') or '..' in path or '?' in path:raise ValueError('Choose a supported Audiobookshelf action.')
        try:
            with requests.Session() as session:
                session.trust_env=False
                with session.request(method,self.base+path,headers={'Authorization':'Bearer '+self.key,'Accept':'application/json'},params=params,json=body,
                    timeout=(3,15),allow_redirects=False,stream=True) as response:
                    if response.status_code in (401,403):raise ServiceError('Audiobookshelf denied this action. Check the API key and its library permissions.')
                    if response.status_code not in (200,201,202,204):raise ServiceError('Audiobookshelf could not complete this action. Check its status and retry.')
                    chunks=[];size=0;started=time.monotonic()
                    for chunk in response.iter_content(65536):
                        size+=len(chunk)
                        if size>8_000_000 or time.monotonic()-started>25:raise ServiceError('Audiobookshelf returned too much data or took too long. Use a smaller library selection.')
                        chunks.append(chunk)
                    if not json_response:return True
                    value=json.loads(b''.join(chunks))
                    if not isinstance(value,dict):raise ValueError()
                    return value
        except requests.RequestException:raise ServiceError('Audiobookshelf could not be reached. Check its connection and retry.') from None
        except (ValueError,TypeError):raise ServiceError('Audiobookshelf returned an unreadable response. Check its version and retry.') from None

    def libraries(self):
        rows=self.request('GET','/api/libraries').get('libraries',[])
        if not isinstance(rows,list) or len(rows)>200:raise ServiceError('Audiobookshelf returned an invalid library list.')
        return [{'id':identifier(row.get('id')),'name':str(row.get('name') or 'Audiobooks')[:200]}
            for row in rows if isinstance(row,dict) and row.get('mediaType')=='book']

    def rescan(self,library_id):
        return self.request('POST','/api/libraries/'+identifier(library_id)+'/scan',json_response=False)

    def inventory(self,inventory):
        """Paged catalog reads plus bounded local-file checks, no audio decoding."""
        selected=policy(self.config);key=signature(self.config);started=time.monotonic();result=[];seen=set();payload_size=0
        allowed={r['id'] for r in self.libraries()}
        if not set(selected['libraries']).issubset(allowed):raise ServiceError('An approved Audiobookshelf library is no longer accessible. Review its selection.')
        for library_id in selected['libraries']:
            page=0;count=0;expected_total=None
            while True:
                if time.monotonic()-started>120 or len(seen)>=20000:raise ServiceError('The selected audiobook libraries exceed this sync budget. Select fewer libraries; the previous index was kept.')
                data=self.request('GET','/api/libraries/'+identifier(library_id)+'/items',params={'limit':100,'page':page,'minified':1,'sort':'media.metadata.title','desc':0})
                rows=data.get('results');total=data.get('total')
                if not isinstance(rows,list) or len(rows)>100 or type(total) is not int or total<0:raise ServiceError('Audiobookshelf returned invalid pagination. The previous index was kept.')
                if expected_total is None:expected_total=total
                if total!=expected_total:raise ServiceError('Audiobookshelf changed during pagination. Retry after its scan finishes.')
                if not rows and count<total:raise ServiceError('Audiobookshelf returned an incomplete library page. Retry after its scan finishes.')
                candidates=[]
                for row in rows:
                    item_id=identifier(row.get('id'))
                    if item_id in seen:raise ServiceError('Audiobookshelf changed during pagination. Retry after its scan finishes.')
                    if len(seen)>=20000:raise ServiceError('The selected libraries exceed the 20,000-item scan budget. Select fewer libraries; the previous index was kept.')
                    seen.add(item_id)
                    media=row.get('media') or {}
                    if row.get('mediaType')=='book' and not row.get('isMissing') and not row.get('isInvalid') and type(media.get('numTracks')) is int and media['numTracks']>0:candidates.append(item_id)
                for offset in range(0,len(candidates),20):
                    if time.monotonic()-started>120 or key!=signature(self.config):raise ServiceError('Audiobook sync exceeded its budget or its settings changed. The previous index was kept.')
                    requested=candidates[offset:offset+20]
                    expanded=self.request('POST','/api/items/batch/get',body={'libraryItemIds':requested}).get('libraryItems')
                    if not isinstance(expanded,list) or len(expanded)!=len(requested):raise ServiceError('Audiobookshelf returned incomplete book metadata. The previous index was kept.')
                    returned=set()
                    for row in expanded:
                        item_id=identifier(row.get('id'))
                        if item_id not in requested or item_id in returned or row.get('libraryId')!=library_id:raise ServiceError('Audiobookshelf returned metadata for a different book or library. The previous index was kept.')
                        returned.add(item_id)
                        record=self.record(row,library_id,inventory,key,deadline=started+120)
                        if record:
                            payload_size+=len(json.dumps(record).encode())
                            if payload_size>32_000_000:raise ServiceError('The selected audiobook index exceeds its memory budget. Select fewer libraries; the previous index was kept.')
                            result.append((item_id,record))
                count+=len(rows);page+=1
                if count>=total:break
        if key!=signature(self.config):raise ServiceError('The Audiobookshelf connection or selected libraries changed during sync. Retry.')
        return result

    @staticmethod
    def record(row,library_id,inventory,key,*,deadline=None):
        media=row.get('media') or {};metadata=media.get('metadata') or {}
        tracks=media.get('numAudioFiles');playable=media.get('numTracks')
        if row.get('mediaType')!='book' or row.get('isMissing') or row.get('isInvalid') or type(tracks) is not int or not 0<tracks<=500 or type(playable) is not int or not 0<playable<=tracks:return None
        title=metadata.get('title')
        if not isinstance(title,str) or not title.strip():return None
        authors=metadata.get('authors')
        if isinstance(authors,list):authors=[a.get('name') if isinstance(a,dict) else a for a in authors]
        else:authors=[metadata.get('authorName')] if metadata.get('authorName') else []
        authors=[a[:200] for a in authors[:20] if isinstance(a,str) and a.strip()]
        narrators=metadata.get('narrators') or ([metadata['narratorName']] if metadata.get('narratorName') else [])
        narrators=[n[:200] for n in narrators[:20] if isinstance(n,str)] if isinstance(narrators,list) else []
        paths=[];files=media.get('audioFiles');mapped=True;seen_paths=set()
        if not isinstance(files,list) or len(files)!=tracks:mapped=False;files=[]
        for audio in files:
            if deadline is not None and time.monotonic()>deadline:raise ServiceError('Audiobook file checks exceeded the sync budget. The previous index was kept.')
            if audio.get('exclude') is True:continue
            file_meta=audio.get('metadata') or {};remote=file_meta.get('path')
            path=inventory.local_path('audiobookshelf',remote)
            try:
                size=file_meta.get('size')
                if audio.get('error') or not path or Path(path).suffix.lower() not in AUDIO or type(size) is not int or size<=0 or Path(path).stat().st_size!=size or path in seen_paths:
                    mapped=False;continue
            except OSError:mapped=False;continue
            seen_paths.add(path);paths.append(path)
        if not mapped or len(paths)!=playable:paths=[]
        from storiesonhand_core.reading_identity import identifiers as valid_isbns
        isbn=sorted(valid_isbns([str(metadata.get('isbn') or '')]))
        duration=media.get('duration')
        return {'kind':'audiobook','title':title[:500],'authors':authors,'isbn':isbn,'refs':[],'paths':paths,
            'narrators':narrators,'asin':str(metadata.get('asin') or '')[:40],'duration':duration if type(duration) in (int,float) and 0<duration<10**8 else None,
            'sourceKey':key,'reader':{'provider':'audiobookshelf','itemId':identifier(row['id']),'libraryId':library_id,'title':title[:500]},
            'source':'audiobookshelf','ref':'audiobookshelf:audiobook:'+identifier(row['id']),'isAdult':metadata.get('explicit') is True,'audioTracks':tracks,'playableTracks':playable,'mapped':bool(paths)}
