"""Admin-managed connections. Write-only secrets, encrypted overrides, safe probes."""
import base64
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import threading
from contextlib import nullcontext

from cryptography.fernet import Fernet
from defusedxml import ElementTree
import requests

from .services import Services, ServiceError
from .media_auth import MediaAuth
from .reader_accounts import NativeReader
from .addresses import valid_url


CONNECTIONS = {
    'prowlarr': ('Prowlarr', 'Search', 'api_key'),
    'sabnzbd': ('SABnzbd', 'Downloads', 'api_key'),
    'qbittorrent': ('qBittorrent', 'Downloads', 'password'),
    'tmdb': ('TMDB', 'Catalogs', 'api_key'),
    'hardcover': ('Hardcover', 'Catalogs', 'api_key'),
    'opensubtitles': ('OpenSubtitles', 'Subtitles', 'api_key'),
    'subdl': ('SubDL', 'Subtitles', 'api_key'),
    'libretranslate': ('LibreTranslate', 'Subtitles', 'api_key'),
    'speech': ('Speech transcription', 'Subtitles', 'api_key'),
    'plex': ('Plex', 'Accounts & libraries', 'api_key'),
    'emby': ('Emby', 'Accounts & libraries', 'api_key'),
    'jellyfin': ('Jellyfin', 'Accounts & libraries', 'api_key'),
    'suwayomi': ('Suwayomi', 'Reading sources', None),
    'grimmory': ('Grimmory', 'Library apps', 'password'),
    'kavita': ('Kavita', 'Library apps', 'api_key'),
    'audiobookshelf': ('Audiobookshelf', 'Library apps', 'api_key'),
    'bazarr': ('Bazarr', 'Library apps', None),
}
COMPANIONS={'tracearr':('Tracearr','/health'),'wizarr':('Wizarr','/health'),'dispatcharr':('Dispatcharr','/api/core/version/')}
if os.getenv('STORIESONHAND_VIDEO_ONLY')=='1':
    CONNECTIONS.update({k:(name,'Service status',None) for k,(name,_) in COMPANIONS.items()})
    for service in ('prowlarr','hardcover','suwayomi','kavita','grimmory','audiobookshelf'):
        CONNECTIONS.pop(service,None)

OVERRIDE_KEYS = ('indexer_connector','download_clients','tmdb_key','hardcover_key','services','media_providers','user_directory','illustrated_sources')

class TmdbProbeError(ServiceError):
    def __init__(self,rejected=False):
        super().__init__('TMDB rejected the saved credential. Use its API key or API Read Access Token from your TMDB account settings.' if rejected else 'TMDB could not be verified. Check the credential and the server’s connection to TMDB.')


class ConnectionSettings:
    def __init__(self,config,data):
        self.config=config;self.lock=threading.RLock();self.path=Path(data)/'connections.enc'
        self.cipher=Fernet(base64.urlsafe_b64encode(hashlib.sha256((config['session_secret']+'\0storiesonhand-connections-v1').encode()).digest()))
        self.overrides={}
        if self.path.exists():
            self.overrides=json.loads(self.cipher.decrypt(self.path.read_bytes()))
            if set(self.overrides)-set(OVERRIDE_KEYS):raise ValueError('Invalid saved connection settings')
            config.update(self.overrides)
        self.mounted_tmdb=False
        if not config.get('tmdb_key'):
            try:
                with Path('/run/secrets/soh_tmdb').open(encoding='utf-8') as source:
                    value=source.read(4097)
            except FileNotFoundError:
                return
            except (OSError,UnicodeError):
                raise ValueError('Could not read the mounted TMDB secret.') from None
            from .tmdb_auth import authentication
            if len(value)>4096:raise ValueError('Invalid TMDB secret length.')
            value=value.strip()
            authentication(value)
            config['tmdb_key']=value
            self.mounted_tmdb=True

    def current(self,key):
        if key not in CONNECTIONS:raise ValueError('Choose a supported connection.')
        if key=='prowlarr':return dict(self.config.get('indexer_connector',{}))
        if key in ('sabnzbd','qbittorrent'):return dict(self.config.get('download_clients',{}).get(key,{}))
        if key=='tmdb':return {'url':'https://api.themoviedb.org','api_key':self.config.get('tmdb_key','')}
        if key=='hardcover':return {'url':'https://api.hardcover.app','api_key':self.config.get('hardcover_key','')}
        if key=='opensubtitles':return dict({'url':'https://api.opensubtitles.com'},**self.config.get('services',{}).get(key,{}))
        if key=='subdl':return dict({'url':'https://api.subdl.com'},**self.config.get('services',{}).get(key,{}))
        value=dict(self.config.get('services',{}).get(key,{}))
        if key in ('plex','emby','jellyfin'):
            directory=self.config.get('user_directory',{}).get(key,{})
            value['api_key']=directory.get('token' if key=='plex' else 'api_key','')
        return value

    def describe(self):
        items=[]
        for key,(name,group,secret) in CONNECTIONS.items():
            current=self.current(key)
            fields={'url':current.get('url','')}
            if key in ('kavita','grimmory','audiobookshelf'):
                fields['public_url']=current.get('public_url',current.get('url',''))
            if key=='speech':fields['model']=current.get('model','whisper-1')
            if key=='grimmory':fields['username']=current.get('username','')
            if key=='qbittorrent':
                fields['username']=current.get('username','')
                fields['save_path']=current.get('save_path',self.config.get('engine',{}).get('client_media_root','/data')+'/downloads/gather')
            if key in ('sabnzbd','qbittorrent'):
                from .download_paths import defaults
                remote,local=defaults(self.config)
                fields['remote_download_root']=current.get('remote_download_root',remote)
                fields['local_download_root']=current.get('local_download_root',local)
            items.append({'id':key,'name':name,'group':group,'fields':fields,'credentialField':secret,
                          'credentialConfigured':bool(secret and current.get(secret)),
                          'invitationLoggingSafe':current.get('invitation_logging_safe') is True if key=='kavita' else None,
                          'configured':bool(current.get('url') and (not secret or key in ('libretranslate','speech') or current.get(secret)))})
        return items

    def candidate(self,key,body):
        current=self.current(key);secret=CONNECTIONS[key][2]
        allowed={'url','username','credential','save_path'}
        if key in ('kavita','grimmory','audiobookshelf'):allowed.add('public_url')
        if key=='kavita':allowed.add('invitation_logging_safe')
        if key=='speech':allowed.add('model')
        if key in ('sabnzbd','qbittorrent'):allowed.update(('remote_download_root','local_download_root'))
        if not isinstance(body,dict) or set(body)-allowed:raise ValueError('Check the connection fields.')
        url=valid_url(body.get('url',current.get('url','')))
        if key=='opensubtitles' and url!='https://api.opensubtitles.com':raise ValueError('OpenSubtitles uses its official API address.')
        if key=='subdl' and url!='https://api.subdl.com':raise ValueError('SubDL uses its official API address.')
        if key=='tmdb' and url!='https://api.themoviedb.org':raise ValueError('TMDB uses its official server address.')
        if key=='hardcover' and url!='https://api.hardcover.app':raise ValueError('Hardcover uses its official server address.')
        credential=body.get('credential','')
        if not isinstance(credential,str) or len(credential)>4096 or any(char in credential for char in ('\n','\r','\0')):
            raise ValueError('The connection credential is invalid.')
        # Blank means keep the existing credential only for the same destination.
        if secret and key not in ('libretranslate','speech') and url!=current.get('url','').rstrip('/') and not credential:
            raise ValueError('Enter the credential again when changing the server address.')
        candidate=dict(current,url=url)
        if secret:candidate[secret]=credential or (current.get(secret,'') if url==current.get('url','').rstrip('/') else '')
        if secret and key not in ('libretranslate','speech') and not candidate[secret]:raise ValueError('Enter the API key or password for this service.')
        if key=='speech':
            from .speech_subtitles import model_id
            candidate['model']=model_id(dict(model=body.get('model',current.get('model','whisper-1'))))
        if key=='hardcover':candidate['api_key']=candidate['api_key'].removeprefix('Bearer ').strip()
        if key in ('kavita','grimmory','audiobookshelf'):
            candidate['public_url']=valid_url(body.get('public_url',current.get('public_url',url)))
        if key=='kavita':
            safe=body.get('invitation_logging_safe',current.get('invitation_logging_safe',False))
            if type(safe) is not bool:raise ValueError('Confirm the reader invitation privacy setting.')
            candidate['invitation_logging_safe']=safe
        if key in ('qbittorrent','grimmory'):
            username=body.get('username',current.get('username',''))
            if not isinstance(username,str) or not 1<=len(username.strip())<=128:raise ValueError('Enter the download-client username.')
            candidate['username']=username.strip()
        if key in ('sabnzbd','qbittorrent'):
            from .download_paths import defaults,validate_mapping,relative_remote,remote_path
            remote,local=defaults(self.config)
            remote,local=validate_mapping(self.config,body.get('remote_download_root',current.get('remote_download_root',remote)),body.get('local_download_root',current.get('local_download_root',local)))
            candidate.update(remote_download_root=remote,local_download_root=local)
        if key=='qbittorrent':
            location=body.get('save_path',current.get('save_path',str(remote_path(remote)[0]/'gather')))
            relative_remote(location,remote)
            candidate['save_path']=location
        return candidate

    def probe(self,key,value):
        try:
            if key in COMPANIONS:
                from .provider_response import read_json
                with requests.get(value['url']+COMPANIONS[key][1],timeout=(2,4),allow_redirects=False,stream=True) as response:
                    if response.status_code!=200:raise ServiceError()
                    data=read_json(response,65536)
                    if not isinstance(data,dict):raise ServiceError()
                    if key=='dispatcharr':
                        if not data.get('version'):raise ServiceError()
                    elif str(data.get('status','')).lower() not in ('ok','healthy','up','success'):raise ServiceError()
                return {}
            if key=='kavita':
                if value.get('api_key'):
                    NativeReader(key,value).libraries();return {}
                result=requests.get(value['url']+'/api/settings/opds-enabled',timeout=(3,8),allow_redirects=False)
                if result.status_code!=200 or type(result.json()) is not bool:raise ServiceError()
                return {}
            if key=='grimmory' and value.get('password'):
                NativeReader(key,value).libraries();return {}
            if key=='prowlarr':
                result=requests.get(value['url']+'/api/v1/system/status',headers={'X-Api-Key':value['api_key']},timeout=(3,8),allow_redirects=False)
                if result.status_code!=200:raise ServiceError()
                result.json();return {}
            if key=='sabnzbd':
                client=Services({'download_clients':{'sabnzbd':value}})
                if not client.sab('version').get('version'):raise ServiceError()
                return {}
            if key=='qbittorrent':
                session,base=Services({'download_clients':{'qbittorrent':value}}).qb()
                with session:
                    response=session.get(base+'/api/v2/app/version',timeout=(3,8),allow_redirects=False)
                    if response.status_code!=200:raise ServiceError()
                return {}
            if key=='tmdb':
                from .tmdb_auth import authentication
                response=requests.get('https://api.themoviedb.org/3/configuration',**authentication(value['api_key']),timeout=(3,8),allow_redirects=False)
                if response.status_code in (401,403):raise TmdbProbeError(True)
                if response.status_code!=200 or 'images' not in response.json():raise TmdbProbeError()
                return {}
            if key=='audiobookshelf':
                from .audiobookshelf import Audiobookshelf
                Audiobookshelf({'services':{'audiobookshelf':value}}).libraries()
                return {}
            if key=='opensubtitles':
                from .subtitle_providers import document,API
                document('GET',API+'/subtitles',params={'imdb_id':1,'languages':'en','type':'movie'},headers={'Api-Key':value['api_key'],'User-Agent':'StoriesOnHand/0.3','Accept':'application/json'})
                return {}
            if key=='speech':
                from .speech_subtitles import verify
                verify(value)
                return {}
            if key=='libretranslate':
                from .subtitle_translation import languages
                languages(value)
                return {}
            if key=='subdl':
                from .subtitle_providers import document
                reply=document('GET','https://api.subdl.com/api/v2/subtitles/search',params={'imdb_id':'tt0000001','type':'movie','languages':'en','unpack':1},headers={'Authorization':'Bearer '+value['api_key'],'Accept':'application/json'})
                if reply.get('status') is not True:raise ServiceError()
                return {}
            if key=='hardcover':
                response=requests.post('https://api.hardcover.app/v1/graphql',headers={'Authorization':'Bearer '+value['api_key']},json={'query':'query { me { id } }'},timeout=(3,8),allow_redirects=False)
                if response.status_code!=200 or response.json().get('errors') or not response.json().get('data',{}).get('me'):raise ServiceError()
                return {}
            if key in ('plex','emby','jellyfin'):
                if key=='plex':
                    response=requests.get(value['url']+'/identity',timeout=(3,8),allow_redirects=False)
                    if response.status_code!=200:raise ServiceError()
                    server=ElementTree.fromstring(response.content).get('machineIdentifier')
                else:
                    response=requests.get(value['url']+'/System/Info/Public',timeout=(3,8),allow_redirects=False)
                    if response.status_code!=200:raise ServiceError()
                    server=response.json().get('Id')
                expected=self.config.get('media_providers',{}).get(key,{}).get('server_id')
                if not server or (expected and expected!=server):raise ValueError('This is a different media server. Existing accounts must be reviewed before replacing it.')
                headers={'X-Plex-Token':value['api_key']} if key=='plex' else MediaAuth(self.config).header('storiesonhand-connection-test',value['api_key'])
                response=requests.get(value['url']+('/library/sections' if key=='plex' else '/Users'),headers=headers,timeout=(3,8),allow_redirects=False)
                if response.status_code!=200:raise ServiceError()
                if key!='plex' and not isinstance(response.json(),list):raise ServiceError()
                return {'server_id':server}
            path='/api/v1/settings/about' if key=='suwayomi' else '/ping' if key=='audiobookshelf' else '/'
            response=requests.get(value['url']+path,timeout=(3,8),allow_redirects=False)
            if response.status_code not in (200,301,302,303,307,308,401):raise ServiceError()
            if key=='suwayomi':
                response=requests.get(value['url']+'/api/v1/source/list',timeout=(3,8),allow_redirects=False)
                if response.status_code!=200:raise ServiceError()
                sources=response.json();catalog_sources=[]
                for row in sources:
                    if row.get('lang')!='en':continue
                    if row.get('name')=='Webtoons.com' and not row.get('isNsfw'):
                        catalog_sources.append({'id':str(row['id']),'name':'WEBTOON','kind':'webtoon','familyOnly':False})
                    if row.get('name')=='Toonily':
                        response=requests.get(value['url']+'/api/v1/source/'+str(row['id'])+'/preferences',timeout=(3,8),allow_redirects=False)
                        if response.status_code!=200:continue
                        # Register whenever Toonily exposes the mature switch, so the
                        # per-user family-mode control can toggle it on demand.
                        if any(p.get('props',{}).get('key')=='pref_show_mature' for p in response.json()):
                            catalog_sources.append({'id':str(row['id']),'name':'Toonily','kind':'manhwa','familyOnly':True})
                identifiers=[str(row['id']) for row in sources if row.get('lang')=='en' and not row.get('isNsfw')]
                return {'illustrated_sources':list(dict.fromkeys(identifiers+[row['id'] for row in catalog_sources])),
                        'catalog_sources':catalog_sources}
            return {}
        except TmdbProbeError:raise
        except ValueError as error:
            if str(error).startswith('This is a different media server'):raise
            raise ServiceError('The service returned an invalid response. Check its address and credential.') from None
        except (requests.RequestException,ServiceError,ElementTree.ParseError):
            raise ServiceError('Could not verify the connection. Check the address, credential and service status.') from None

    def test(self,key,body):
        with self.lock:
            self.probe(key,self.candidate(key,body))

    def save(self,key,body,*,authorize=lambda:None,authorization_guard=nullcontext):
        with self.lock:
            candidate=self.candidate(key,body);verified=self.probe(key,candidate)
            authorize()
            if key=='sabnzbd':
                client=Services({'download_clients':{'sabnzbd':candidate}})
                categories=client.sab('get_config',section='categories').get('config',{}).get('categories',[])
                if not any(row.get('name')=='gather' for row in categories):
                    authorize()
                    reply=client.sab('set_config',section='categories',name='gather',dir='gather',script='None',pp=3)
                    if reply.get('error'):raise ServiceError('Could not create Stories on Hand’s download category. Existing categories were kept.')
            elif key=='qbittorrent':
                session,base=Services({'download_clients':{'qbittorrent':candidate}}).qb()
                with session:
                    response=session.get(base+'/api/v2/torrents/categories',timeout=(3,8),allow_redirects=False)
                    if response.status_code!=200:raise ServiceError('Could not read download categories.')
                    if 'gather' not in response.json():
                        authorize()
                        response=session.post(base+'/api/v2/torrents/createCategory',data={'category':'gather','savePath':candidate['save_path']},timeout=(3,8),allow_redirects=False)
                        if response.status_code!=200:raise ServiceError('Could not create Stories on Hand’s download category.')
            updated=json.loads(json.dumps({name:self.config.get(name,{}) for name in OVERRIDE_KEYS if name in self.config}))
            if self.mounted_tmdb and 'tmdb_key' not in self.overrides:
                updated.pop('tmdb_key',None)
            if key=='prowlarr':updated['indexer_connector']=candidate
            elif key in ('sabnzbd','qbittorrent'):
                updated.setdefault('download_clients',{})[key]=candidate
            elif key=='tmdb':updated['tmdb_key']=candidate['api_key']
            elif key=='hardcover':updated['hardcover_key']=candidate['api_key']
            else:
                public={k:v for k,v in candidate.items() if k!='api_key' or key in ('kavita','opensubtitles','subdl','audiobookshelf','libretranslate','speech')}
                public.setdefault('name',CONNECTIONS[key][0]);updated.setdefault('services',{})[key]=public
                if key=='suwayomi':
                    updated['illustrated_sources']=verified['illustrated_sources']
                    public['catalog_sources']=verified.get('catalog_sources',[])
                if key in ('plex','emby','jellyfin'):
                    provider=updated.setdefault('media_providers',{}).setdefault(key,{})
                    provider.update(server_id=verified['server_id'])
                    if key!='plex':provider['url']=candidate['url']
                    directory=updated.setdefault('user_directory',{}).setdefault(key,{})
                    directory['token' if key=='plex' else 'api_key']=candidate['api_key']
            with authorization_guard():
                authorize()
                encrypted=self.cipher.encrypt(json.dumps(updated).encode())
                temporary=self.path.with_suffix('.pending')
                fd=os.open(temporary,os.O_WRONLY|os.O_CREAT|os.O_TRUNC,0o600)
                try:
                    with os.fdopen(fd,'wb') as handle:handle.write(encrypted);handle.flush();os.fsync(handle.fileno())
                    os.chmod(temporary,0o600);os.replace(temporary,self.path)
                finally:temporary.unlink(missing_ok=True)
                self.overrides=updated;self.config.update(updated)
