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

def cipher(config):
    return Fernet(base64.urlsafe_b64encode(hashlib.sha256((config['session_secret']+'\0video-indexers-v1').encode()).digest()))

def get_bytes(url, params=None):
    with requests.get(url,params=params,timeout=(3,10),stream=True,allow_redirects=False) as response:
        if response.status_code!=200:raise ValueError()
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
        return jsonify(items=[{k:x[k] for k in ('name','url','id','type','enabled')} for x in config['_direct']])
    @app.post('/api/admin/video-indexers/<action>')
    @admin
    def edit_indexer(action):
        body=request.json
        with lock:
            items=config['_direct']
            old=next((i for i in items if i['id']==body.get('id')),None)
            if (body.get('id') and not old) or action not in ('test','save','remove','toggle'):raise ValueError('Refresh the indexer list.')
            if action in ('toggle','remove'):
                if not old:raise ValueError('Choose an indexer.')
                updated=[dict(i,enabled=not i['enabled']) if i==old else i for i in items if action!='remove' or i!=old]
            else:
                url=valid_url(body.get('url',''))
                if urlsplit(url).scheme!='https' or urlsplit(url).fragment or len(url)>500:raise ValueError('Enter an HTTPS API endpoint without credentials.')
                key=body.get('credential') or (old['key'] if old and old['url']==url else '')
                name=body.get('name','').strip()
                if not key or not name or len(name)>64 or body.get('type') not in ('newznab','torznab'):raise ValueError('Enter a name, protocol and API key. Changing the endpoint needs a new key.')
                if any(x!=old and x['name'].casefold()==name.casefold() for x in items):raise ValueError('That name is already in use.')
                row=dict(name=name,url=url,type=body['type'],key=key,id=old['id'] if old else secrets.token_hex(8),enabled=old['enabled'] if old else True)
                try:
                    caps=query(row,{'t':'caps'})
                    if caps.tag!='caps' or caps.find(".//search[@available='yes']") is None:raise ValueError()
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
