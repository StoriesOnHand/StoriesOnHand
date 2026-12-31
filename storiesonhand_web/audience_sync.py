"""Explicit, previewed audience handoffs to fixed media-server connections."""
from contextlib import closing
from hashlib import sha256
import json
import re

import requests

from storiesonhand_core.content_policy import MOVIE, TV, VIDEO, video_certification
from .addresses import valid_url
from .media_auth import MediaAuth
from .plex_inventory import PlexInventory
from .services import ServiceError


SERVER_LABELS = {'plex':'Plex','emby':'Emby','jellyfin':'Jellyfin'}
LIMIT = 2_000_000
JELLYFIN_WARNING = (
    'Jellyfin playback is unverified. In a 12.4.0 test, hidden videos could still play. '
    'Do not rely on ratings alone. Keep restricted viewers away from mixed libraries '
    'until access has been independently checked.'
)


def digest(value):
    return sha256(json.dumps(value,sort_keys=True,separators=(',',':')).encode()).hexdigest()


class Server:
    def __init__(self,config,provider):
        self.config = config
        self.provider = provider
        self.profile = config.get('media_providers',{}).get(provider,{})
        self.directory = config.get('user_directory',{}).get(provider,{})
        self.identity = self.profile.get('server_id')
        self.token = self.directory.get('token' if provider=='plex' else 'api_key')
        if not self.identity or not self.token:
            raise ValueError('Connect the media server and configure its administrator credential first.')
        cfg = config.get('services',{}).get('plex',{}) if provider=='plex' else {}
        self.base = valid_url(cfg.get('url') or self.profile.get('url'))
        if not self.base:
            raise ValueError('The media-server address is not configured.')
        auth = MediaAuth(config)
        self.headers = auth.plex_headers(self.token) if provider=='plex' else auth.header('storiesonhand-ratings',self.token)
        self.http = requests.Session()
        self.http.trust_env = False

    def __enter__(self):
        return self

    def __exit__(self,*args):
        self.http.close()

    def request(self,path,*,method='GET',body=None,params=None,authenticated=True):
        headers={'Accept':'application/json',**(self.headers if authenticated else {})}
        try:
            with self.http.request(method,self.base+path,headers=headers,json=body,
                                   params=params,stream=True,allow_redirects=False,timeout=(3,8)) as response:
                if response.status_code not in (200,204):
                    raise ServiceError('The media server rejected the operation. Check its connection and permissions.')
                if method!='GET':
                    return None
                raw=bytearray()
                for chunk in response.iter_content(65536):
                    raw.extend(chunk)
                    if len(raw)>LIMIT:
                        raise ServiceError('The media server returned too much data.')
                if self.provider=='plex' and raw.lstrip().startswith(b'<'):
                    from defusedxml import ElementTree
                    return {'MediaContainer':PlexInventory.xml_container(ElementTree.fromstring(bytes(raw)))}
                return json.loads(raw)
        except (requests.RequestException,ValueError,SyntaxError) as error:
            raise ServiceError('The media server did not return a usable response.') from None

    def verify(self):
        if self.provider=='plex':
            response=self.request('/identity',authenticated=False)
            observed=(response.get('MediaContainer') or {}).get('machineIdentifier')
        else:
            response=self.request('/System/Info/Public',authenticated=False)
            observed=response.get('Id')
        if observed!=self.identity:
            raise ServiceError('The configured media server no longer matches its saved identity.')


def plex_candidates(inventory,item):
    with closing(inventory.connection()) as db:
        rows=db.execute("""SELECT identity,payload FROM inventory_item i
            WHERE source='plex' AND EXISTS (SELECT 1 FROM json_each(i.payload,'$.refs') WHERE value=?)
            ORDER BY identity LIMIT 1001""",(item['ref'],)).fetchall()
    if len(rows)>1000:
        raise ValueError('Too many Plex records match this title. Review the title in Plex.')
    matches=set()
    for identity,payload in rows:
        data=json.loads(payload)
        target=data.get('ratingItemId') or (identity if item['kind']=='movie' else None)
        if isinstance(target,str) and re.fullmatch(r'[1-9][0-9]{0,19}',target):
            matches.add(target)
    if len(matches)!=1:
        raise ValueError('Exactly one Plex title must match. Refresh the Plex library inventory or resolve duplicate editions.')
    return matches.pop()


def plex_title(server,inventory,item):
    if item['kind'] not in VIDEO or item.get('provider')!='tmdb' or not item.get('usRatingChecked'):
        raise ValueError('Only titles with a verified TMDB video rating can be sent.')
    target=video_certification(item)
    if not target:
        raise ValueError('This title does not have a verified US video certificate.')
    pk=plex_candidates(inventory,item)
    endpoint='/library/metadata/'+pk
    def read():
        container=server.request(endpoint,params={'includeGuids':1,'includeFields':1}).get('MediaContainer',{})
        rows=container.get('Metadata',[])
        kind='movie' if item['kind']=='movie' else 'show'
        if len(rows)!=1 or str(rows[0].get('ratingKey'))!=pk or rows[0].get('type')!=kind or PlexInventory.tmdb(rows[0])!=str(item['providerId']):
            raise ServiceError('Plex did not verify the exact title identity.')
        return rows[0]
    remote=read()
    existing=remote.get('contentRating') or None
    if existing and existing!=target:
        raise ValueError('Plex already has a different rating. Review it in Plex instead of overwriting it.')
    if any(f.get('name')=='contentRating' and str(f.get('locked')).lower() in ('1','true')
           for f in (remote.get('Field') or []) if isinstance(f,dict)) and existing!=target:
        raise ValueError('Plex has locked this title’s rating.')
    projection={'currentRating':existing,'rating':target,'alreadyApplied':existing==target}
    return projection,digest([server.base,server.identity,pk,existing,target]),endpoint,read


def apply_plex_title(server,plan):
    projection,_,endpoint,read=plan
    if not projection['alreadyApplied']:
        current=read()
        rating=current.get('contentRating') or None
        locked=any(f.get('name')=='contentRating' and str(f.get('locked')).lower() in ('1','true')
                   for f in (current.get('Field') or []) if isinstance(f,dict))
        if rating!=projection['currentRating'] or locked:
            raise ServiceError('Plex changed the rating or lock state after review. Preview again; nothing was sent.')
        server.request(endpoint,method='PUT',params={'contentRating':projection['rating']})
    if read().get('contentRating')!=projection['rating']:
        raise ServiceError('Plex has not confirmed the new rating. Check the title in Plex before retrying.')
    return 'Plex confirmed the title rating. This did not change any Plex user restrictions.'


def conservative_score(policy,ratings):
    # One server ceiling must be no higher than either separate SOH ceiling.
    # Also handle server schemes with ties between allowed and disallowed labels.
    if not isinstance(ratings,list) or len(ratings)>5000:
        raise ValueError('The server did not report a usable US rating map.')
    valid={}
    for row in ratings:
        if not isinstance(row,dict):continue
        name,score=row.get('Name'),row.get('Value')
        if not isinstance(name,str) or type(score) is not int or not 0<=score<=1000:continue
        if name.startswith('US-'):name=name[3:]
        if name in valid and valid[name]!=score:
            raise ValueError('This server reports conflicting rating scores.')
        valid[name]=score
    ceilings=[]
    for key,scale in (('movieRating',MOVIE),('tvRating',TV)):
        cap=policy.get(key)
        if not cap:
            continue
        required=set(scale)-{'TV-Y7-FV'}
        if cap not in valid or not required<=set(valid):
            raise ValueError('The server did not report a complete US movie and TV rating map.')
        allowed=valid[cap]
        higher=[valid[label] for label in scale if label in valid and scale[label]>scale[cap]]
        ceilings.append(min([allowed,*[score-1 for score in higher]]))
    if not ceilings or min(ceilings)<0:
        raise ValueError('Set a movie or TV rating cap in Stories on Hand first.')
    return min(ceilings)


def linked_account(server,db,identity):
    accounts=db.execute('SELECT remote_id FROM media_identity WHERE user_id=? AND provider=? AND server_id=?',
                        (identity,server.provider,server.identity)).fetchall()
    if len(accounts)!=1:
        raise ValueError('Link exactly one account on this server before sending a policy.')
    remote=str(accounts[0][0])
    if not re.fullmatch(r'[A-Za-z0-9-]{1,80}',remote):
        raise ValueError('The linked account identifier is not supported.')
    path='/Users/'+remote
    def read():
        row=server.request(path)
        current=row.get('Policy')
        if str(row.get('Id'))!=remote or (row.get('ServerId') and row['ServerId']!=server.identity) or not isinstance(current,dict):
            raise ServiceError('The server did not verify the linked account.')
        if current.get('IsAdministrator') is not False or current.get('IsDisabled') is not False:
            raise ValueError('Administrator or disabled accounts cannot receive restrictions.')
        return current
    return path,read


def jellyfin_access(server,db,identity):
    # This review never applies a policy or tests playback. Expose only scope.
    if server.provider!='jellyfin':
        raise ValueError('Choose a linked Jellyfin account.')
    _,read=linked_account(server,db,identity)
    current=read()
    def flag(key):
        value=current.get(key)
        return value if type(value) is bool else None
    folders=current.get('EnabledFolders')
    scope='unknown'
    if flag('EnableAllFolders') is True:
        scope='all'
    elif (flag('EnableAllFolders') is False and isinstance(folders,list)
          and all(isinstance(item,str) and item.strip() for item in folders)):
        scope='selected' if folders else 'none'
    return dict(playbackVerified=False,libraryAccess=scope,
                mediaPlayback=flag('EnableMediaPlayback'),liveTV=flag('EnableLiveTvAccess'),
                downloads=flag('EnableContentDownloading'))


def linked_policy(server,db,identity,policy):
    path,read_account=linked_account(server,db,identity)
    remote=path.rsplit('/',1)[-1]
    def read():
        current=read_account()
        has_allow_tags=current.get('IncludeTags') or current.get('AllowedTags') or (current.get('IsTagBlockingModeInclusive') and current.get('BlockedTags'))
        if has_allow_tags:
            raise ValueError('This account has a tag-based exception. Review its parental controls on the server first.')
        return current
    current=read()
    configuration=server.request('/System/Configuration')
    if not isinstance(configuration,dict) or str(configuration.get('MetadataCountryCode','')).upper()!='US':
        raise ValueError('This handoff requires a US rating scheme explicitly configured on the server.')
    score=conservative_score(policy,server.request('/Localization/ParentalRatings'))
    existing=current.get('MaxParentalRating')
    if existing is not None and (type(existing) is not int or existing<0):
        raise ValueError('The server returned an unsupported current rating ceiling.')
    unknown=current.get('BlockUnratedItems',[])
    if not isinstance(unknown,list) or any(not isinstance(value,str) for value in unknown):
        raise ValueError('This server’s unrated settings require manual review.')
    target=min(existing,score) if existing is not None else score
    additions=[kind for kind,key in (('Movie','movieRating'),('Series','tvRating')) if policy.get(key) and kind not in unknown]
    updated=dict(current,MaxParentalRating=target,BlockUnratedItems=unknown+additions)
    details={'currentCeiling':existing,'ceiling':target,'blockUnrated':updated['BlockUnratedItems'],
             'alreadyApplied':updated==current}
    details['playbackVerified'] = False
    if server.provider == 'jellyfin':
        details['playbackWarning'] = JELLYFIN_WARNING
    return details,digest([server.base,server.identity,remote,current,updated]),path,updated,read


def apply_linked_policy(server,plan):
    details,proof,path,updated,read=plan
    if not details['alreadyApplied']:
        if digest([server.base,server.identity,path.rsplit('/',1)[-1],read(),updated])!=proof:
            raise ServiceError('The linked account changed after review. Preview again; nothing was sent.')
        server.request(path+'/Policy',method='POST',body=updated)
    observed=read()
    blocks=observed.get('BlockUnratedItems')
    if (type(observed.get('MaxParentalRating')) is not int
            or observed['MaxParentalRating']!=updated['MaxParentalRating']
            or not isinstance(blocks,list) or any(not isinstance(value,str) for value in blocks)
            or sorted(blocks)!=sorted(updated['BlockUnratedItems'])):
        raise ServiceError('The server did not confirm these settings. Review its parental controls before retrying.')
    # Do not call a policy save successful if it silently touched unrelated access.
    def other_settings(policy):
        return digest({k:v for k,v in policy.items() if k not in ('MaxParentalRating','BlockUnratedItems')})
    if other_settings(observed)!=other_settings(updated):
        raise ServiceError('The server changed additional policy settings. Review the linked account before retrying.')
    if server.provider == 'jellyfin':
        return 'Jellyfin confirmed the catalog settings only. ' + JELLYFIN_WARNING
    return f'{SERVER_LABELS[server.provider]} confirmed the rating ceiling and unrated-item settings. Playback restrictions are unverified. Check rated and unrated titles with the member account.'
