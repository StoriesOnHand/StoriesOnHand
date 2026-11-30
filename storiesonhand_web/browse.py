"""Larger personal discovery pools and source-labelled charts; no download side effects."""
from collections import OrderedDict
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json

from storiesonhand_core.taste import profile,rank,SUBJECT_GENRES
from .catalog import CatalogUnavailable,plain,ref,destination
from .books import Books

ILLUSTRATED_FIELDS='''id type countryOfOrigin isAdult tags{name} title{english romaji} synonyms coverImage{large}
 description startDate{year} averageScore genres status chapters volumes'''


def unique(items):
    seen=set();result=[]
    for item in items:
        key=(item['kind'],item['title'].casefold(),tuple(str(a).casefold() for a in item.get('authors',[]))) if item['kind'] in ('book','audiobook','comic') else item.get('ref')
        if key in seen:continue
        seen.add(key);result.append(item)
    return result


def variety(items,kind):
    if kind not in ('book','audiobook','comic'):return items
    groups=OrderedDict()
    for item in items:
        author=(item.get('authors') or [item['ref']])[0]
        groups.setdefault(author,[]).append(item)
    result=[]
    while groups:
        for key in list(groups):
            result.append(groups[key].pop(0))
            if not groups[key]:del groups[key]
    return result


class Browse:
    def __init__(self,config,catalog):self.config=config;self.catalog=catalog

    def illustrated(self,kind,*,page=1,limit=50,trending=False):
        country=',countryOfOrigin:JP' if kind=='manga' else ',countryOfOrigin:KR' if kind=='manhwa' else ',tag_in:["Long Strip"]'
        query='query($page:Int!,$limit:Int!){Page(page:$page,perPage:$limit){media(type:MANGA,format_in:[MANGA,ONE_SHOT],isAdult:false,sort:'+('TRENDING_DESC' if trending else 'POPULARITY_DESC')+country+'){'+ILLUSTRATED_FIELDS+'}}}'
        data=self.catalog.remote('https://graphql.anilist.co',body={'query':query,'variables':{'page':page,'limit':limit}})
        if data.get('errors'):raise CatalogUnavailable()
        result=[]
        for row in data.get('data',{}).get('Page',{}).get('media',[]):
            if row.get('isAdult') or row.get('type') not in (None,'MANGA'):continue
            origin=row.get('countryOfOrigin');vertical=any(t.get('name')=='Long Strip' for t in row.get('tags',[]))
            actual='manhwa' if origin=='KR' else 'manga' if origin=='JP' else 'webtoon' if vertical else None
            if not actual:continue
            categories=[actual]+(['webtoon'] if vertical and actual!='webtoon' else [])
            if kind not in categories:continue
            title=row['title'].get('english') or row['title'].get('romaji')
            if not title:continue
            item={'provider':'anilist','providerId':str(row['id']),'kind':actual,'title':title,'categories':categories,
                'countryOfOrigin':origin,'readingFormat':'Vertical scroll' if vertical else 'Pages','isAdult':False,
                'cover':row.get('coverImage',{}).get('large'),'description':plain(row.get('description')),
                'year':str((row.get('startDate') or {}).get('year') or ''),'rating':(row.get('averageScore') or 0)/10,
                'subjects':row.get('genres',[]),'language':'en','chapters':row.get('chapters'),'volumes':row.get('volumes'),
                'publicationStatus':row.get('status'),'catalogComplete':False,'aliases':row.get('synonyms',[])[:12]}
            result.append(dict(item,ref=ref(item),destination=destination(item)))
        return result

    def candidates(self,kind,history):
        weights=profile(history)
        if kind in ('movie','tv','anime'):
            source='movie' if kind=='movie' else 'tv';params={'include_adult':'false','sort_by':'popularity.desc'}
            mapping={28:10759,12:10759,878:10765,14:10765,10751:10762,10752:10768} if source=='tv' else {10759:28,10765:878,10762:10751,10768:10752}
            genres=list(dict.fromkeys(str(mapping.get(g,g)) for g in sorted(weights,key=weights.get,reverse=True)))[:5]
            if genres:params['with_genres']='|'.join(genres)
            if kind=='anime':params.update(with_original_language='ja',with_genres='16')
            def page(number):
                try:data=self.catalog.cached(('browse-videos-v1',kind,tuple(sorted(params.items())),number),lambda:self.catalog.tmdb('discover/'+source,page=number,**params),ttl=1800)
                except CatalogUnavailable:return []
                return [item for row in data.get('results',[]) if (item:=self.catalog.video(row,source)) and item['kind']==kind]
            with ThreadPoolExecutor(max_workers=3) as pool:return [item for rows in pool.map(page,range(1,13)) for item in rows]
        if kind in ('book','audiobook','comic'):
            books=Books(self.config,self.catalog)
            topics=['comics'] if kind=='comic' else list(dict.fromkeys(word for genre in sorted(weights,key=weights.get,reverse=True) for word,identity in SUBJECT_GENRES if identity==genre))[:3] or ['fiction']
            def topic(entry):
                value,page=entry
                try:return books.browse(kind,value,limit=64,page=page)
                except CatalogUnavailable:return []
            with ThreadPoolExecutor(max_workers=3) as pool:return [item for rows in pool.map(topic,[(value,page) for page in range(1,5 if kind=='comic' else 4) for value in topics]) for item in rows]
        def page(number):
            try:return self.catalog.cached(('browse-illustrated-v1',kind,number),lambda:self.illustrated(kind,page=number),ttl=1800)
            except CatalogUnavailable:return []
        with ThreadPoolExecutor(max_workers=2) as pool:return [item for rows in pool.map(page,range(1,4)) for item in rows]

    def expanded(self,kind,history,user_id,seed,*,hide_requested=True,allow_mature=False):
        fingerprint=hashlib.sha256(json.dumps(history,sort_keys=True).encode()).hexdigest()
        def generate():
            try:items=unique([*seed,*self.candidates(kind,history)])
            except CatalogUnavailable:items=unique(seed)
            if history:items=rank(items,history,hide_requested=hide_requested)
            return variety(items,kind)
        return self.catalog.cached(('expanded-browse-v2',user_id,kind,fingerprint,hide_requested,allow_mature),generate,ttl=900)

    def regions(self):
        def load():
            rows=self.catalog.tmdb('configuration/countries')
            return [{'code':r['iso_3166_1'],'name':r.get('english_name') or r.get('native_name')} for r in rows]
        try:return sorted(self.catalog.cached(('chart-regions-v1',),load,ttl=86400),key=lambda r:r['name'])
        except CatalogUnavailable:return [{'code':code,'name':name} for code,name in [('US','United States'),('GB','United Kingdom'),('CA','Canada'),('AU','Australia'),('JP','Japan'),('KR','South Korea'),('IN','India')]]

    def chart(self,kind,region='world'):
        if region!='world' and region not in {r['code'] for r in self.regions()}:raise ValueError('Choose a supported country.')
        def generate():
            note='';scope=region;period='week';source='TMDB'
            if kind in ('movie','tv','anime'):
                category='movie' if kind=='movie' else 'tv'
                path='trending/'+category+'/week';params={}
                if region!='world':
                    path='discover/'+category;params={'with_origin_country':region,'sort_by':'popularity.desc','include_adult':'false'}
                    if kind=='anime':params.update(with_genres=16,with_original_language='ja')
                    period='current';note='Country views rank current popularity of titles produced there. Weekly trends are worldwide, not country viewing charts.'
                pages=range(1,21) if kind=='anime' and region=='world' else range(1,5)
                def page(number):return self.catalog.cached(('chart-page-v1',path,number,tuple(sorted(params.items()))),lambda:self.catalog.tmdb(path,page=number,**params),ttl=3600).get('results',[])
                with ThreadPoolExecutor(max_workers=3) as pool:rows=[row for group in pool.map(page,pages) for row in group]
                items=[item for row in rows if (item:=self.catalog.video(row,category)) and item['kind']==kind]
            elif kind in ('book','audiobook','comic'):
                books=Books(self.config,self.catalog);source='Hardcover';scope='world'
                if kind=='comic':
                    period='popular'
                    with ThreadPoolExecutor(max_workers=3) as pool:items=[item for rows in pool.map(lambda page:books.browse(kind,'comics',limit=80,page=page),(1,2,3)) for item in rows]
                    note='Worldwide comic popularity. This source does not provide a separate weekly or country comic chart.'
                else:
                    data=books.api.hardcover('query{books_trending(duration:week,limit:150,offset:0){ids error}}',{}).get('books_trending') or {}
                    ids=data.get('ids') or []
                    if data.get('error') or not ids:raise CatalogUnavailable()
                    where={'id':{'_in':ids}}
                    if kind=='audiobook':
                        formats=books.api.hardcover('query{reading_formats{id format}}',{}).get('reading_formats',[])
                        audio=next((r['id'] for r in formats if 'audio' in r['format'].casefold() or r['format'].casefold()=='listened'),None)
                        if audio is None:raise CatalogUnavailable()
                        where['editions']={'reading_format_id':{'_eq':audio}}
                    rows=books.records(where,150);order={identity:i for i,identity in enumerate(ids)}
                    items=books.items(sorted(rows,key=lambda r:order.get(r['id'],9999)),kind)
                    note='Worldwide weekly reading activity on Hardcover.'+(' Only titles with a catalogued audio edition are included.' if kind=='audiobook' else '')
                if region!='world':note+=' Country-specific reading charts are not available from this source; showing worldwide results.'
            else:
                source='AniList';period='current';scope='world'
                items=self.illustrated(kind,limit=50,trending=True)
                if region!='world':items=[item for item in items if item.get('countryOfOrigin')==region];scope=region
                note='Current illustrated-series trends on AniList. A verified weekly ranking is not supplied by this source.'
            return {'items':unique(items),'source':source,'region':scope,'requestedRegion':region,'period':period,'note':note}
        return self.catalog.cached(('top-chart-v2',kind,region),generate,ttl=3600)
