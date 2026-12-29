"""Keyless video metadata. Keep identifiers distinct from native TMDB records."""
import re
from urllib.parse import quote
import requests
from .provider_response import read_json

SHELVES={'asian-movies','asian-tv','k-drama','family','documentary','animation','horror','comedy','action','sci-fi'}
GENRES={'family':('Family',10751),'documentary':('Documentary',99),'animation':('Animation',16),'horror':('Horror',27),'comedy':('Comedy',35),'action':('Action',28),'sci-fi':('Sci-Fi',878)}
ASIA={'Japan','China','South Korea','Hong Kong','Taiwan','Thailand','Vietnam','Philippines','Indonesia','Malaysia','Singapore','India'}

def fetch(path):
    from .catalog import CatalogUnavailable
    try:
        with requests.get('https://v3-cinemeta.strem.io/'+path+'.json',timeout=(2,5),stream=True,allow_redirects=False) as r:
            if r.status_code in (301,302,307,308):
                target=r.headers.get('Location','')
                if not target.startswith('https://cinemeta-catalogs.strem.io/top/catalog/'):raise ValueError()
                with requests.get(target,timeout=(2,6),stream=True,allow_redirects=False) as result:
                    if result.status_code!=200:raise ValueError()
                    return read_json(result,10000000)
            if r.status_code!=200:raise ValueError()
            return read_json(r,10000000)
    except Exception:raise CatalogUnavailable() from None

def card(row,source):
    from .catalog import plain,ref,destination
    identity=row.get('id')
    if not isinstance(identity,str) or not re.fullmatch(r'tt[0-9]{6,12}',identity) or not row.get('name'):return
    genres=row.get('genres') or row.get('genre') or []
    if not isinstance(genres,list) or 'Adult' in genres:return
    country=str(row.get('country') or '').split(',')[0].strip()
    kind='movie' if source=='movie' else 'anime' if ('Anime' in genres or country=='Japan' and 'Animation' in genres) else 'tv'
    def art(field):
        v=row.get(field) or ''
        return v if isinstance(v,str) and v.startswith('https://images.metahub.space/') else None
    runtime=re.match(r'(\d+) min',str(row.get('runtime')))
    date=str(row.get('released') or '')[:10]
    score=str(row.get('imdbRating',''))
    item=dict(provider='cinemeta',providerId=identity,imdbId=identity,kind=kind,sourceKind='movie' if kind=='movie' else 'tv',
        title=plain(str(row['name']))[:300],description=plain(str(row.get('description') or ''))[:4000],
        year=str(row.get('year') or row.get('releaseInfo') or '')[:4],genres=genres,genreIds=[],aliases=[],
        cover=art('poster'),backdrop=art('background'),country=country,rating=float(score) if re.fullmatch(r'\d{1,2}(\.\d+)?',score) else 0,
        runtime=int(runtime[1]) if runtime else None)
    if re.fullmatch(r'\d{4}-\d\d-\d\d',date):item['releaseDate' if kind=='movie' else 'firstAirDate']=date
    seasons={}
    for v in (row.get('videos') or [])[:5000]:
        n=v.get('season')
        if type(n)==int and n>0:seasons[n]=seasons.get(n,0)+1
    if seasons:item['seasonList']=[dict(number=n,name=f'Season {n}',episodeCount=count) for n,count in sorted(seasons.items())]
    return dict(item,ref=ref(item),destination=destination(item))

# Seed regional shelves even when no regional title is in the global top page.
REGIONAL={'asian-movies':['tt6751668','tt0364569','tt0245429','tt5311514','tt4016934','tt1954470','tt5700672'],
          'asian-tv':['tt10919420','tt10850932','tt20869502','tt12451520','tt13666800','tt26315488'],
          'k-drama':['tt10850932','tt10919420','tt20869502','tt13666800','tt26315488','tt5182866']}
def regional(kind,shelf):
    from concurrent.futures import ThreadPoolExecutor
    from .catalog import CatalogUnavailable
    source='movie' if kind=='movie' else 'series'
    def get(ident):
        try:return card(fetch('meta/'+source+'/'+ident).get('meta',{}),source)
        except (CatalogUnavailable,ValueError,TypeError):return None
    with ThreadPoolExecutor(max_workers=4) as pool:
        return [x for x in pool.map(get,REGIONAL[shelf]) if x and x['kind']==kind and x['country'] in ASIA and
                (shelf!='k-drama' or x['country']=='South Korea' and 'Drama' in x['genres'])]

def feed(kind,shelf='',term=''):
    if shelf in REGIONAL:return regional(kind,shelf)
    source='movie' if kind=='movie' else 'series'
    genre='Anime' if kind=='anime' else GENRES.get(shelf,('',))[0]
    ext='/search='+quote(term,safe='') if term else '/genre='+quote(genre,safe='') if genre else ''
    result=[]
    for row in fetch('catalog/'+source+'/top'+ext).get('metas',[])[:100]:
        x=card(row,source)
        if not x or not term and x['kind']!=kind:continue
        if shelf.startswith('asian-') and x['country'] not in ASIA:continue
        if shelf=='k-drama' and (x['country']!='South Korea' or 'Drama' not in x['genres']):continue
        if shelf in GENRES and GENRES[shelf][0] not in x['genres']:continue
        result.append(x)
    return result

def episode_schedule(catalog, identity):
    """Use only dated, unambiguous episode records from the requested series."""
    from datetime import date, datetime, timezone
    from .catalog import CatalogUnavailable
    if not isinstance(identity, str) or not re.fullmatch(r'tt[0-9]{6,12}', identity):
        raise CatalogUnavailable()
    meta = catalog.cached(('airings','series',identity),
                          lambda:fetch('meta/series/'+identity).get('meta',{}),ttl=21600)
    if not isinstance(meta,dict) or meta.get('id') != identity or not isinstance(meta.get('videos'),list):
        raise CatalogUnavailable()
    by_number = {}
    for row in meta['videos'][:10000]:
        if not isinstance(row,dict):
            continue
        season, episode = row.get('season'), row.get('episode')
        if type(season)!=int or type(episode)!=int or not (0<=season<=1000 and 1<=episode<=10000):
            continue
        key = season,episode
        if key in by_number:
            by_number[key] = None
            continue
        by_number[key] = None
        raw = row.get('released') or row.get('firstAired')
        if not isinstance(raw,str):
            continue
        try:
            if len(raw)==10:
                day = date.fromisoformat(raw)
            else:
                stamp = datetime.fromisoformat(raw)
                if stamp.tzinfo is None or stamp > datetime.now(timezone.utc):
                    continue
                day = stamp.date()
        except ValueError:
            continue
        by_number[key] = dict(episode_number=episode, air_date=day.isoformat(),
                              name=str(row.get('name') or '')[:300])
    groups = {}
    for (season,_), row in sorted(by_number.items()):
        if row:
            groups.setdefault(season,[]).append(row)
    # This feed has no independent total for proving a whole season pack.
    return groups


def details(item):
    source='movie' if item['kind']=='movie' else 'series'
    if not re.fullmatch(r'tt[0-9]{6,12}',item['providerId']):return item
    value=card(fetch('meta/'+source+'/'+item['providerId']).get('meta',{}),source)
    return {**item,**value} if value and value['ref']==item['ref'] else item

def discover(catalog,kind,shelf,page=1):
    from .catalog import CatalogUnavailable
    if catalog.tmdb_key:
        source='movie' if kind=='movie' else 'tv'
        args={'page':page,'include_adult':'false','sort_by':'popularity.desc'}
        if shelf.startswith('asian-'):args['with_origin_country']='KR|CN|TW|JP|HK|TH|VN|IN|PH|ID|MY|SG'
        if shelf=='k-drama':args.update(with_origin_country='KR',with_genres=18)
        if shelf in GENRES:args['with_genres']=GENRES[shelf][1]
        if kind=='anime':args.update(with_original_language='ja',with_genres=16)
        try:
            data=catalog.tmdb('discover/'+source,**args)
            return [x for row in data.get('results',[]) if (x:=catalog.video(row,source)) and x['kind']==kind]
        except CatalogUnavailable:pass
    return feed(kind,shelf)
