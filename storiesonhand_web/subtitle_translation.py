"""Opt-in text-only caption translation through an administrator's LibreTranslate."""
import json
import re
import time

import requests

from .addresses import valid_url
from .services import ServiceError

LANGUAGE=re.compile(r'[a-z]{2,3}(?:-[a-z0-9]{2,8})?',re.ASCII)
MAX_CUES=48
MAX_CHARS=4500


def call(settings,method,path,*,payload=None):
    if not settings.get('url'):
        raise ValueError('Connect your LibreTranslate instance under Connections first.')
    base=valid_url(settings['url'])
    try:
        deadline=time.monotonic()+22
        with requests.Session() as client:
            client.trust_env=False
            with client.request(method,base+path,json=payload,timeout=(3,18),
                                allow_redirects=False,stream=True,headers={'Accept':'application/json'}) as response:
                if response.status_code!=200:raise ServiceError('The translator rejected this request. Check its languages, limits and access.')
                data=bytearray()
                for block in response.iter_content(8192):
                    data.extend(block)
                    if len(data)>150000 or time.monotonic()>deadline:raise ServiceError('The translator returned too much data.')
                return json.loads(data)
    except (requests.RequestException,ValueError,RecursionError):
        raise ServiceError('The configured translator did not return a valid response.') from None


def languages(settings):
    rows=call(settings,'GET','/languages')
    if not isinstance(rows,list) or not 1<=len(rows)<=250:raise ServiceError('The translator language list is invalid.')
    result={}
    for row in rows:
        if not isinstance(row,dict):continue
        code,name=row.get('code'),row.get('name')
        if not isinstance(code,str) or not LANGUAGE.fullmatch(code) or not isinstance(name,str) or not 1<=len(name)<=80 or not name.isprintable():
            continue
        targets=row.get('targets')
        if isinstance(targets,list) and len(targets)<=250:
            targets=[target for target in targets if isinstance(target,str) and LANGUAGE.fullmatch(target)]
        else:targets=None
        result[code]={'code':code,'name':name,'targets':targets}
    if not result:raise ServiceError('No supported translation languages were returned.')
    return list(result.values())


def translate(settings,body):
    if not isinstance(body,dict) or set(body)!={'source','target','cues'}:
        raise ValueError('Choose a source language, a target language, and caption text.')
    source,target,cues=body['source'],body['target'],body['cues']
    if (not all(isinstance(value,str) and LANGUAGE.fullmatch(value) for value in (source,target))
            or source==target or not isinstance(cues,list) or not 1<=len(cues)<=MAX_CUES
            or any(not isinstance(text,str) or not text.strip() or len(text)>3000 or '\0' in text for text in cues)
            or sum(map(len,cues))>MAX_CHARS):
        raise ValueError('Choose different languages and a supported caption batch.')
    payload={'source':source,'target':target,'q':cues,'format':'text'}
    if settings.get('api_key'):payload['api_key']=settings['api_key']
    result=call(settings,'POST','/translate',payload=payload)
    rows=result.get('translatedText') if isinstance(result,dict) else None
    if (not isinstance(rows,list) or len(rows)!=len(cues)
            or any(not isinstance(text,str) or not text.strip() or len(text)>10000 for text in rows)):
        raise ServiceError('The translator did not return one caption per cue.')
    clean=[' '.join(re.sub(r'<[^<>]*>','',text).split()) for text in rows]
    if any(not text or not text.isprintable() for text in clean):
        raise ServiceError('The translator returned an unusable caption.')
    return clean
