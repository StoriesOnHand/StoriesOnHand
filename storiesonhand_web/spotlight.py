"""Bounded public chart lookups. Apply household rules before persisting any card."""
from datetime import date,timedelta
from .catalog import CatalogUnavailable
from .keyless import discover,GENRES


def display_genres(items):
    # A lightweight chart must never replace a detailed title's stored genre list.
    for item in items:
        if item.get('genres') or not item.get('genreIds'):continue
        slot=1 if item['kind']=='movie' else 2
        item['genres']=[v[0] for v in GENRES.values() if v[slot] and v[slot] in item['genreIds']]
    return items


def ranked(catalog,chart,kinds):
    if chart not in ('top','trending','recent'):
        raise ValueError('Choose a discovery chart.')
    today=date.today()
    start=today-timedelta(days=90)
    result=[]
    seen=set()
    sources=sorted({'movie' if k=='movie' else 'tv' for k in kinds})

    def add(item,score):
        if item and item['kind'] in kinds and item['ref'] not in seen:
            result.append((score,item))
            seen.add(item['ref'])

    if (catalog.tmdb_key or getattr(catalog,"shared_catalog",False)):
        if chart=='trending':
            target=sources[0] if len(sources)==1 else 'all'
            data=catalog.cached(('trending-day',target),lambda:catalog.tmdb('trending/'+target+'/day'),ttl=900)
            for row in data.get('results',[])[:20]:
                if row.get('media_type',target) in sources:
                    add(catalog.video(row,row.get('media_type',target)),0)
        else:
            for page in range(1,4 if chart=='top' else 2):
                for source in sources:
                    args=dict(include_adult='false',page=page,sort_by='popularity.desc')
                    if source=='tv' and 'tv' not in kinds:
                        args.update(with_original_language='ja',with_genres=16)
                    if chart=='recent':
                        field='primary_release_date' if source=='movie' else 'first_air_date'
                        args[field+'.gte']=start.isoformat()
                        args[field+'.lte']=today.isoformat()
                    try:
                        data=catalog.cached(('spotlight',source,tuple(sorted(args.items()))),
                            lambda:catalog.tmdb('discover/'+source,**args),ttl=1800)
                    except CatalogUnavailable:
                        if not result:raise
                        continue
                    for row in data.get('results',[])[:20]:
                        add(catalog.video(row,source),float(row.get('popularity') or 0))
        result.sort(key=lambda pair:pair[0],reverse=True)
        return [item for _,item in result],'tmdb'
    # Preserve per-kind provider order. Do not label a popularity chart a daily trend.
    for kind in sorted(kinds):
        pool=catalog.cached(('quick',kind,'',False,1),lambda:discover(catalog,kind,'',1),ttl=1800)
        for pos,item in enumerate(pool):
            if chart=='recent' and str(item.get('year'))!=str(today.year):continue
            add(item,-pos)
    result.sort(key=lambda pair:pair[0],reverse=True)
    return [item for _,item in result],'cinemeta'
