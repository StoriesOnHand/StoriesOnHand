"""Private, direct Newznab and Torznab endpoints. No redirects or public credential fields."""
import hashlib, base64, os, json, tempfile, threading, secrets
from pathlib import Path
from urllib.parse import urlsplit
from email.utils import parsedate_to_datetime
import requests
from cryptography.fernet import Fernet
from defusedxml import ElementTree as ET
from flask import request, jsonify
from .addresses import valid_url

TRACKERS={'avistaz':'avistaz.to','privatehd':'privatehd.to','animez':'animez.to'}
PRESETS=[
    ('NZBGeek','newznab','https://api.nzbgeek.info/api'),
    ('DrunkenSlug','newznab','https://drunkenslug.com/api'),
    ('altHUB','newznab','https://api.althub.co.za/api'),
    ('AnimeTosho','newznab','https://feed.animetosho.org/api'),
    ('Nyaa','nyaa','https://nyaa.si/'),
    *[(name,name.lower(),'https://'+TRACKERS[name.lower()]+'/') for name in ('AvistaZ','PrivateHD','AnimeZ')],
]
def presets():
    return [dict(name=n,type=t,url=u) for n,t,u in PRESETS]

def legacy():
    "Only read known providers from the local migration mount, never a remote service."
    import sqlite3
    from contextlib import closing
    path=Path('/legacy/prowlarr/prowlarr.db')
    if not path.is_file():return {}
    result={}
    try:
        with closing(sqlite3.connect(path.as_uri()+'?mode=ro',uri=True,timeout=1)) as db:
            db.execute('PRAGMA trusted_schema=off')
            for ident,impl,active,raw in db.execute('SELECT Id,Implementation,Enable,Settings FROM Indexers ORDER BY Priority LIMIT 500'):
                info=json.loads(raw)
                kind=impl.lower()
                if kind=='cardigann' and info.get('definitionFile')=='nyaasi':kind='nyaa'
                base=urlsplit(info.get('baseUrl',''))
                for name,proto,url in PRESETS:
                    if proto!=kind or base.scheme!='https' or base.hostname!=urlsplit(url).hostname:continue
                    if kind in TRACKERS and info.get('freeleechOnly'):continue
                    result[str(ident)]=dict(name=name,type=kind,url=url,key=info.get('apiKey') or info.get('token') or '',enabled=bool(active))
    except (sqlite3.Error,ValueError,TypeError,AttributeError):return {}
    return result

def native(row,title):
    kind=row['type']
    if kind in TRACKERS:
        url='https://'+TRACKERS[kind]+'/api/v1/jackett/torrents'
        raw=get_bytes(url,{'search':title,'limit':25},{'Authorization':'Bearer '+row['key']})
        data=json.loads(raw)['data']
        if not isinstance(data,list):raise ValueError()
        return [dict(title=x.get('file_name') or x.get('release_title'),downloadUrl=x.get('download'),
                     size=x.get('file_size'),seeders=x.get('seed'),infoHash=x.get('info_hash'),
                     publishDate=x.get('created_at_iso'),guid=x.get('url')) for x in data[:100]]
    if kind=='nyaa':
        root=ET.fromstring(get_bytes('https://nyaa.si/',{'page':'rss','q':title,'c':'1_0'}))
        if root.tag!='rss':raise ValueError()
        import re
        rows=[]
        for item in root.findall('./channel/item')[:100]:
            fields={x.tag.split('}')[-1]:x.text for x in item}
            size=re.fullmatch(r'([\d.]+) ([KMGT]?)i?B',fields.get('size',''))
            if not size:continue
            rows.append(dict(title=fields.get('title'),downloadUrl=fields.get('link'),guid=fields.get('guid'),
              size=int(float(size[1])*1024**' KMGT'.index(size[2] or ' ')),seeders=int(fields.get('seeders',0)),
              infoHash=fields.get('infoHash'),publishDate=parsedate_to_datetime(fields['pubDate']).isoformat()))
        return rows
    raise ValueError()

def cipher(config):
    return Fernet(base64.urlsafe_b64encode(hashlib.sha256((config['session_secret']+'\0video-indexers-v1').encode()).digest()))

class IndexerNotice(ValueError):
    """Only fixed, safe messages may reach the administrator."""


def get_bytes(url, params=None, headers=None):
    with requests.get(url,params=params,headers={'User-Agent':'StoriesOnHand (+https://storiesonhand.com)',**(headers or {})},timeout=(3,10),stream=True,allow_redirects=False) as response:
        if response.status_code == 429:
            raise IndexerNotice('Indexer rate limit reached. Wait for the provider limit to reset before testing again.')
        if response.headers.get('cf-mitigated', '').lower() == 'challenge':
            raise IndexerNotice('The indexer requires a browser security check. Use its supported API endpoint or contact the provider about API access.')
        if response.status_code in (401, 403):
            raise IndexerNotice('Indexer access denied. Check your API permissions and account status.')
        if response.status_code!=200:raise ValueError()
        if response.headers.get('Content-Type', '').lower().startswith('text/html'):
            raise IndexerNotice('The indexer returned a web page. Check that the address is the provider API endpoint, not its website.')
        buf=bytearray()
        for part in response.iter_content(65536):
            buf.extend(part)
            if len(buf)>8000000:raise ValueError()
        return bytes(buf)

def query(row, params):
    root=ET.fromstring(get_bytes(row['url'],dict(params,apikey=row['key'])))
    if root.tag.split('}')[-1] not in ('caps','rss') or root.find('.//error') is not None:raise ValueError()
    return root

def register(app,config,admin):
    path=Path(config['data_dir'])/'video-indexers.enc'
    lock=threading.Lock()
    box=cipher(config)
    config['_direct']=json.loads(box.decrypt(path.read_bytes())) if path.exists() else []
    @app.get('/api/admin/video-indexers')
    @admin
    def indexer_list():
        local=[dict(source=k,name=v['name'],enabled=v['enabled']) for k,v in legacy().items() if not any(row['url'].rstrip('/')==v['url'].rstrip('/') for row in config['_direct'])]
        return jsonify(legacyConnected=bool(config.get('indexer_connector')),catalogActive=bool(config.get('_builtin')),presets=presets(),available=local,items=[{k:x[k] for k in ('name','url','id','type','enabled')} for x in config['_direct']])
    @app.post('/api/admin/video-indexers/<action>')
    @admin
    def edit_indexer(action):
        body=request.json
        with lock:
            items=config['_direct']
            old=next((i for i in items if i['id']==body.get('id')),None)
            imported=None
            if action=='import':
                imported=legacy().get(str(body.get('source')))
                if not imported:raise ValueError('Refresh the local indexer list.')
                body=dict(name=imported['name'],url=imported['url'],type=imported['type'],credential=imported['key'])
                action='save'
            if (body.get('id') and not old) or action not in ('test','save','remove','toggle'):raise ValueError('Refresh the indexer list.')
            if action in ('toggle','remove'):
                if not old:raise ValueError('Choose an indexer.')
                updated=[dict(i,enabled=not i['enabled']) if i==old else i for i in items if action!='remove' or i!=old]
            else:
                url=valid_url(body.get('url',''))
                if urlsplit(url).scheme!='https' or urlsplit(url).fragment or len(url)>500:raise ValueError('Enter an HTTPS API endpoint without credentials.')
                key=body.get('credential') or (old['key'] if old and old['url']==url else '')
                name=body.get('name','').strip()
                kind=body.get('type')
                if kind in (*TRACKERS,'nyaa') and not any(kind==t and u.rstrip('/')==url.rstrip('/') for n,t,u in PRESETS):raise ValueError('Choose the official tracker endpoint.')
                if (not key and kind!='nyaa' and url!='https://feed.animetosho.org/api') or not name or len(name)>64 or kind not in ('newznab','torznab','nyaa',*TRACKERS):raise ValueError('Enter a name, protocol and API key. Changing the endpoint needs a new key.')
                if any(x!=old and x['name'].casefold()==name.casefold() for x in items):raise ValueError('That name is already in use.')
                row=dict(name=name,url=url,type=body['type'],key=key,id=old['id'] if old else secrets.token_hex(8),enabled=old['enabled'] if old else imported['enabled'] if imported else True)
                try:
                    if imported and not imported['enabled']:
                        pass
                    elif kind in TRACKERS or kind=='nyaa':
                        native(row,'test')
                    else:
                        caps=query(row,{'t':'caps'})
                        if caps.tag!='caps' or caps.find(".//search[@available='yes']") is None:raise ValueError()
                except IndexerNotice as notice:return jsonify(message=str(notice)),400
                except Exception:raise ValueError('Could not verify search capabilities. Check the API endpoint and key.') from None
                if action=='test':return jsonify(ok=True,message='Search capability verified.')
                updated=[i for i in items if i!=old]+[row]
                if len(updated)>12:raise ValueError('Maximum 12 direct indexers.')
            with tempfile.NamedTemporaryFile(dir=path.parent,delete=False) as f:
                f.write(box.encrypt(json.dumps(updated).encode()))
                f.flush()
                os.fsync(f.fileno())
            os.replace(f.name,path)
            config['_direct']=updated
            return jsonify(ok=True,message='Indexer settings updated.')

def search(config,title,category,safe):
    results=[]
    responded=False
    for source in config.get('_direct',[]):
        if not source['enabled']:continue
        try:
            if source['type'] in TRACKERS or source['type']=='nyaa':
                for entry in native(source,title):
                    link=entry['downloadUrl']
                    if not link or not safe(dict(protocol='torrent',url=source['url']),link):continue
                    sealed=cipher(config).encrypt(json.dumps([source['id'],link]).encode()).decode()
                    entry.update(indexer=source['name'],indexerId=-1,protocol='torrent',downloadUrl='direct:'+sealed,
                        guid=hashlib.sha256((source['id']+str(entry.get('guid') or link)).encode()).hexdigest())
                    results.append(entry)
                responded=True
                continue
            root=query(source,{'t':'search','q':title,'cat':category,'limit':100})
            if root.tag!='rss':continue
            responded=True
        except Exception:continue
        for item in root.findall('./channel/item')[:100]:
            try:
                attrs={a.get('name'):a.get('value') for a in item if a.tag.endswith('}attr')}
                enc=item.find('enclosure')
                link=(enc.get('url') if enc is not None else None) or item.findtext('link','')
                proto='torrent' if source['type']=='torznab' else 'usenet'
                if not safe({'protocol':proto,'url':source['url']},link):continue
                sealed=cipher(config).encrypt(json.dumps([source['id'],link]).encode()).decode()
                date=item.findtext('pubDate')
                results.append(dict(indexer=source['name'],indexerId=-1,protocol=proto,title=item.findtext('title'),size=int(attrs.get('size') or (enc.get('length') if enc is not None else 0) or 0),
                    seeders=int(attrs.get('seeders',0)),downloadUrl='direct:'+sealed,
                    guid=hashlib.sha256((source['id']+str(item.findtext('guid') or link)).encode()).hexdigest(),
                    publishDate=parsedate_to_datetime(date).isoformat() if date else None,infoHash=attrs.get('infohash')))
            except (ValueError,TypeError,OverflowError):continue
    return results,responded

def resolve(config,token):
    identity,link=json.loads(cipher(config).decrypt(token[7:].encode()))
    source=next((x for x in config['_direct'] if x['id']==identity and x['enabled']),None)
    if not source:raise ValueError('The indexer is no longer enabled.')
    return source['url'],link
