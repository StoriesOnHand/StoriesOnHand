"""Fixed-server media authentication with provider credentials kept server-side."""
import re
import uuid
from urllib.parse import urlencode,urlsplit

import requests


class MediaAuthError(Exception):
    def __init__(self,message='Unable to sign in. Check your account and server access.',status=401):
        self.message=message
        self.status=status


class MediaAuth:
    def __init__(self,config):
        self.providers=config.get('media_providers',{})
        self.client_id=config.get('plex_client_id','')
        self.public_url=config['public_url'].rstrip('/')
        for key,value in self.providers.items():
            if key in ('emby','jellyfin'):
                url=urlsplit(value['url'])
                if url.scheme not in ('https','http') or url.username or url.password or url.query or url.fragment:
                    raise ValueError('Invalid fixed media server configuration')

    def enabled(self):
        return [provider for provider in ('plex','emby','jellyfin') if self.providers.get(provider,{}).get('server_id')]

    def call(self,url,*,method='GET',body=None,headers=None,params=None):
        try:
            result=requests.request(method,url,json=body,headers={'Accept':'application/json',**(headers or {})},
                                    params=params,timeout=(3,8),allow_redirects=False)
            if result.status_code in (401,403):raise MediaAuthError()
            if result.status_code not in (200,201) or len(result.content)>2_000_000:
                raise MediaAuthError('The media server is temporarily unavailable.',503)
            return result.json()
        except (requests.RequestException,ValueError):
            raise MediaAuthError('The media server is temporarily unavailable.',503) from None

    def header(self,device_id,token=None):
        auth=f'MediaBrowser Client="Stories on Hand", Device="Stories on Hand Web", DeviceId="{device_id}", Version="0.1"'
        if token:auth+=f', Token="{token}"'
        return {'Authorization':auth,'X-Emby-Authorization':auth,**({'X-Emby-Token':token} if token else {})}

    def authenticate(self,provider,username,password):
        if provider not in ('jellyfin','emby') or provider not in self.enabled():
            raise MediaAuthError('This sign-in option is unavailable.',404)
        if not isinstance(username,str) or not 1<=len(username.strip())<=128 or not isinstance(password,str) or not 1<=len(password)<=1024:
            raise MediaAuthError('Enter your media-server username and password.',400)
        server=self.providers[provider]
        device=str(uuid.uuid4())
        headers=self.header(device)
        # Verify the configured server before ever transmitting a password.
        public=self.call(server['url']+'/System/Info/Public',headers=headers)
        if public.get('Id')!=server['server_id']:
            raise MediaAuthError('The media server identity has changed. Administrator review is required.',503)
        result=self.call(server['url']+'/Users/AuthenticateByName',method='POST',body={'Username':username.strip(),'Pw':password},headers=headers)
        user=result.get('User') or {}
        policy=user.get('Policy') or {}
        token=result.get('AccessToken')
        if (result.get('ServerId')!=server['server_id'] or not user.get('Id') or policy.get('IsDisabled') is not False
                or policy.get('EnableRemoteAccess') is False or not isinstance(token,str)
                or not re.fullmatch(r'[A-Za-z0-9._~-]{16,4096}',token)):
            raise MediaAuthError()
        return {'provider':provider,'server_id':server['server_id'],'remote_id':str(user['Id']),
                'name':str(user.get('Name') or username)[:150],'token':token,'device_id':device}

    def plex_headers(self,token=None):
        return {'X-Plex-Client-Identifier':self.client_id,'X-Plex-Product':'Stories on Hand','X-Plex-Version':'0.1',
                **({'X-Plex-Token':token} if token else {})}

    def start_plex(self):
        if 'plex' not in self.enabled():raise MediaAuthError('Plex sign-in is unavailable.',404)
        pin=self.call('https://plex.tv/api/v2/pins',method='POST',headers=self.plex_headers(),params={'strong':'true'})
        if type(pin.get('id')) is not int or not isinstance(pin.get('code'),str):raise MediaAuthError(status=503)
        url='https://app.plex.tv/auth#?'+urlencode({'clientID':self.client_id,'code':pin['code'],
            'context[device][product]':'Stories on Hand','forwardUrl':self.public_url+'/?auth=plex'})
        return {'pin_id':pin['id'],'authorization_url':url}

    def finish_plex(self,pin_id):
        pin=self.call('https://plex.tv/api/v2/pins/'+str(pin_id),headers=self.plex_headers())
        token=pin.get('authToken')
        if not token:return None
        resources=self.call('https://plex.tv/api/v2/resources',headers=self.plex_headers(token),params={'includeHttps':'1','includeRelay':'0'})
        server_id=self.providers['plex']['server_id']
        if not any(resource.get('clientIdentifier')==server_id and 'server' in resource.get('provides','') for resource in resources):
            raise MediaAuthError('This Plex account does not have access to this media server.',403)
        user=self.call('https://plex.tv/api/v2/user',headers=self.plex_headers(token))
        user=user.get('user',user)
        if not user.get('id'):raise MediaAuthError()
        return {'provider':'plex','server_id':server_id,'remote_id':str(user['id']),
                'name':str(user.get('username') or user.get('title') or 'Plex user')[:150],
                'token':token,'device_id':self.client_id}

    def validate(self,identity):
        provider=identity['provider']
        if provider=='plex':
            resources=self.call('https://plex.tv/api/v2/resources',headers=self.plex_headers(identity['token']))
            return any(value.get('clientIdentifier')==identity['server_id'] for value in resources)
        server=self.providers.get(provider)
        if not server or server['server_id']!=identity['server_id']:return False
        user=self.call(server['url']+'/Users/Me',headers=self.header(identity['device_id'],identity['token']))
        policy=user.get('Policy') or {}
        return str(user.get('Id'))==identity['remote_id'] and policy.get('IsDisabled') is False and policy.get('EnableRemoteAccess') is not False
