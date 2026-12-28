"""Public reader links from validated library metadata; no credentials or SSO."""
from pathlib import Path
from math import isfinite
from urllib.parse import urlsplit


def public_readers(config):
    links=[]
    for key,label in [('kavita','Kavita'),('grimmory','Grimmory'),('audiobookshelf','Audiobooks')]:
        service=config.get('services',{}).get(key,{})
        if not service.get('url'):continue
        url=service.get('public_url')
        if not isinstance(url,str) or len(url)>500 or any(ord(c)<33 for c in url):continue
        try:
            parsed=urlsplit(url);parsed.port
            if parsed.scheme not in ('http','https') or not parsed.hostname or parsed.username or parsed.password or parsed.query or parsed.fragment:continue
        except ValueError:continue
        links.append({'provider':key,'name':label,'url':url.rstrip('/')})
    return links


def reading_targets(config,inventory,item):
    if item['kind']=='audiobook':
        from .audiobookshelf import active,identifier
        server=next((s for s in public_readers(config) if s['provider']=='audiobookshelf'),None)
        results={}
        if server and active(config):
            for entry in inventory.entries(item):
                reader=entry.get('reader') or {}
                if reader.get('provider')!='audiobookshelf' or not any(Path(p).is_file() for p in entry.get('paths',[])):continue
                try:identity=identifier(reader.get('itemId'))
                except ValueError:continue
                results[identity]={'label':str(reader.get('title') or item['title'])[:500],'url':server['url']+'/item/'+identity,'position':None,'progressId':identity}
        if results:return list(results.values())
    server=next((s for s in public_readers(config) if s['provider']=='grimmory'),None)
    if not server or item['kind'] in ('movie','tv','anime'):return []
    results={}
    for entry in inventory.entries(item):
        reader=entry.get('reader') or {};identity=reader.get('bookId')
        if reader.get('provider')!='grimmory' or type(identity) is not int or identity<1:continue
        paths=[Path(p) for p in entry.get('paths',[]) if Path(p).is_file()]
        if not paths:continue
        extension=paths[0].suffix.lower()
        route='cbx-reader/book' if extension in ('.cbz','.cbr','.cb7') else 'ebook-reader/book' if extension=='.epub' else 'pdf-reader/book' if extension=='.pdf' else 'book'
        position=reader.get('position')
        if type(position) not in (int,float) or not isfinite(position):position=None
        label=('Chapter' if item['kind'] in ('manhwa','webtoon') else 'Volume')+' '+f'{position:g}' if position is not None and item['kind'] in ('manga','manhwa','webtoon') else reader.get('title') or item['title']
        results[identity]={'label':str(label)[:500],'url':server['url']+'/'+route+'/'+str(identity),'position':position}
    return sorted(results.values(),key=lambda r:(r['position'] is None,r['position'] or 0,r['label']))
