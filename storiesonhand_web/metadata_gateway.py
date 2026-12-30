"""Server-only Stories on Hand video metadata service. One process per socket."""
import json
import re
import threading
import time
from collections import OrderedDict
from pathlib import Path

import requests
from flask import Flask, request

from .tmdb_auth import authentication

PATH = re.compile(
    r'(?:search/(?:multi|movie|tv)|discover/(?:movie|tv)|configuration/countries|'
    r'trending/(?:movie|tv|all)/(?:day|week)|collection/[1-9]\d{0,9}|'
    r'watch/providers/(?:tv|movie)|find/tt[0-9]{7,10}|list/[1-9][0-9]{0,9}|'
    r'(?:movie|tv)/[1-9][0-9]{0,9}/external_ids|movie/[1-9]\d{0,9}|tv/episode_group/[0-9a-f]{24}|'
    r'tv/[1-9]\d{0,9}(?:/episode_groups|/season/\d{1,4}(?:/episode/\d{1,5})?)?)', re.ASCII)
OPTIONS = {
    'language':r'[a-z]{2,3}(?:-[A-Z]{2})?', 'region':r'[A-Z]{2}',
    'page':r'(?:[1-9][0-9]?|[1-4][0-9]{2}|500)', 'include_adult':'false',
    'sort_by':r'popularity\.desc', 'with_original_language':'[a-z]{2}',
    'with_genres':r'[0-9]{1,6}(?:[|,][0-9]{1,6}){0,20}',
    'with_origin_country':r'[A-Z]{2}(?:[|,][A-Z]{2}){0,20}',
    'watch_region':r'[A-Z]{2}', 'external_source':'imdb_id',
    **{field+'.'+bound:r'[0-9]{4}-[0-9]{2}-[0-9]{2}'
       for field in ('primary_release_date','first_air_date') for bound in ('gte','lte')},
    'append_to_response':r'external_ids|release_dates,content_ratings(?:,alternative_titles,credits,videos,keywords)?',
    'query':r'[^\x00-\x1f\x7f]{1,160}',
}
LIMIT = 3_900_000


def validate(body):
    if not isinstance(body,dict) or set(body)!={'path','params'}:
        raise ValueError()
    path,params=body['path'],body['params']
    if not isinstance(path,str) or not PATH.fullmatch(path) or not isinstance(params,dict):
        raise ValueError()
    allowed={'language','region'}
    if path.startswith('search/'):
        allowed.update(('query','include_adult','page'))
        if not str(params.get('query','')).strip():raise ValueError()
    elif path.startswith('discover/'):
        allowed.update(('page','sort_by','include_adult','with_original_language','with_genres','with_origin_country'))
        field='primary_release_date' if path.endswith('movie') else 'first_air_date'
        allowed.update((field+'.gte',field+'.lte'))
    elif path.startswith(('trending/','list/')):allowed.add('page')
    elif path.startswith('watch/providers/'):allowed.add('watch_region')
    elif path.startswith('find/'):allowed.add('external_source')
    elif re.fullmatch(r'(?:movie|tv)/[0-9]+',path):allowed.add('append_to_response')
    if not set(params)<=allowed:raise ValueError()
    for k,v in params.items():
        if type(v) not in (str,int) or not re.fullmatch(OPTIONS[k],str(v)):raise ValueError()
    if path.startswith(('search/','discover/')):params['include_adult']='false'
    return path,tuple(sorted((k,str(v)) for k,v in params.items()))


def fetch(key,path,params):
    auth=authentication(key)
    with requests.get('https://api.themoviedb.org/3/'+path,headers=auth['headers'],
                      params={**dict(params),**auth['params']},allow_redirects=False,
                      stream=True,timeout=(2,4)) as r:
        if r.status_code!=200:
            return b'{}',r.status_code if r.status_code in (404,429) else 503
        buf=bytearray()
        for chunk in r.iter_content(65536):
            buf.extend(chunk)
            if len(buf)>LIMIT:raise ValueError()
        obj=json.loads(buf)
        if not isinstance(obj,(dict,list)) or isinstance(obj,dict) and 'status_message' in obj:
            raise ValueError()
        output=json.dumps(obj,ensure_ascii=False,separators=(',',':')).encode()
        if len(output)>LIMIT or key.encode() in output:raise ValueError()
        return output,200


def create_gateway(key,lookup=fetch):
    authentication(key)
    app=Flask(__name__,static_folder=None)
    app.config['MAX_CONTENT_LENGTH']=2048
    guard=threading.Lock()
    cache=OrderedDict()
    size=0
    last=time.monotonic()
    tokens=12.
    paused=0.
    active=set()

    @app.post('/lookup')
    def lookup_title():
        nonlocal size,last,tokens,paused
        try:
            ident=validate(request.get_json(silent=True))
        except ValueError:return {},400
        with guard:
            now=time.monotonic()
            if ident in cache:
                expires,raw=cache.pop(ident)
                if expires>now:
                    cache[ident]=(expires,raw)
                    return app.response_class(raw,mimetype='application/json')
                size-=len(raw)
            tokens=min(12.,tokens+(now-last)*5)
            last=now
            if paused>now or tokens<1 or ident in active or len(active)>=6:return {},429
            active.add(ident)
            tokens-=1
        try:
            raw,status=lookup(key,*ident)
            with guard:
                if status==429:paused=time.monotonic()+30
                if status==200:
                    cache[ident]=(now+(120 if ident[0].startswith('search/') else 900),raw)
                    size+=len(raw)
                    while len(cache)>512 or size>24_000_000:
                        size-=len(cache.popitem(last=False)[1][1])
            return app.response_class(raw,status=status,mimetype='application/json')
        except Exception:
            # Never log upstream URLs, query parameters, or exception text.
            return {},503
        finally:
            with guard:active.discard(ident)
    return app


def production():
    return create_gateway(Path('/run/secrets/soh_tmdb').read_text().strip())
