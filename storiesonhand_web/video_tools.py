"""Bounded video discovery and episode metadata; normal content policies still apply."""
import re
from datetime import date
from .catalog import plain,CatalogUnavailable


SORTS={'popular':'popularity.desc','rating':'vote_average.desc','newest':'primary_release_date.desc','oldest':'primary_release_date.asc'}


def integer(value,name,minimum=1,maximum=10000000):
    try:
        if isinstance(value,bool) or not re.fullmatch(r'\d{1,8}',str(value)):raise ValueError()
        number=int(value)
        if not minimum<=number<=maximum:raise ValueError()
        return number
    except (TypeError,ValueError):raise ValueError('Choose a valid '+name+'.') from None


def region(value):
    if not isinstance(value,str) or not re.fullmatch('[A-Z]{2}',value):raise ValueError('Choose a two-letter country code.')
    return value


class VideoTools:
    def __init__(self,catalog):self.catalog=catalog

    def cached(self,key,operation):return self.catalog.cached(('video-tools-v1',key),operation,ttl=1800)

    def options(self,kind,country):
        if kind not in ('movie','tv','anime'):raise ValueError('Choose movies, television or anime.')
        source='movie' if kind=='movie' else 'tv';country=region(country)
        genres=self.cached(('genres',source),lambda:self.catalog.tmdb('genre/'+source+'/list')).get('genres',[])
        providers=self.cached(('providers',source,country),lambda:self.catalog.tmdb('watch/providers/'+source,watch_region=country)).get('results',[])
        return {'genres':[{'id':g['id'],'name':plain(g.get('name'))} for g in genres if type(g.get('id')) is int][:100],
                'providers':[{'id':p['provider_id'],'name':plain(p.get('provider_name'))} for p in providers if type(p.get('provider_id')) is int][:300],
                'sorts':list(SORTS),'region':country}

    def discover(self,args):
        if set(args)-{'kind','page','genre','language','yearFrom','yearTo','sort','region','provider','company','network'}:raise ValueError('Choose supported discovery filters.')
        kind=args.get('kind','movie');source='movie' if kind=='movie' else 'tv'
        if kind not in ('movie','tv','anime'):raise ValueError('Choose a video category.')
        page=integer(args.get('page',1),'page',maximum=100);sort=args.get('sort','popular');country=region(args.get('region','US'))
        if sort not in SORTS:raise ValueError('Choose a supported sort order.')
        sort_by=SORTS[sort]
        if source=='tv':sort_by=sort_by.replace('primary_release_date','first_air_date')
        params={'include_adult':'false','include_video':'false','sort_by':sort_by,'page':page}
        if sort=='rating':params['vote_count.gte']=100
        for key,target in [('genre','with_genres'),('provider','with_watch_providers'),('company','with_companies'),('network','with_networks')]:
            if args.get(key):
                if key=='network' and source=='movie':raise ValueError('Networks apply to television.')
                params[target]=integer(args[key],key)
        if args.get('language'):
            if not re.fullmatch('[a-z]{2}',args['language']):raise ValueError('Choose a two-letter language code.')
            params['with_original_language']=args['language']
        start=integer(args['yearFrom'],'start year',1870,2100) if args.get('yearFrom') else None
        end=integer(args['yearTo'],'end year',1870,2100) if args.get('yearTo') else None
        if start and end and start>end:raise ValueError('Start year must precede end year.')
        key='primary_release_date' if source=='movie' else 'first_air_date'
        if start:params[key+'.gte']=str(start)+'-01-01'
        if end:params[key+'.lte']=str(end)+'-12-31'
        if params.get('with_watch_providers'):params['watch_region']=country
        if kind=='anime':
            if params.get('with_original_language') not in (None,'ja'):raise ValueError('Anime discovery uses Japanese animation.')
            params['with_original_language']='ja';params['with_genres']='16'+(','+str(params['with_genres']) if params.get('with_genres')!=16 and params.get('with_genres') else '')
        data=self.cached(('discover',kind,tuple(sorted(params.items()))),lambda:self.catalog.tmdb('discover/'+source,**params))
        items=[item for row in data.get('results',[])[:20] if (item:=self.catalog.video(row,source)) and item['kind']==kind]
        return {'items':items,'page':page,'hasMore':page<min(100,data.get('total_pages',0)),'source':'TMDB','region':country}

    def episodes(self,item,season,page):
        if item.get('provider') not in ('tmdb','cinemeta') or item.get('kind') not in ('tv','anime'):raise ValueError('Choose a catalog television series.')
        season=integer(season,'season',0,1000);page=integer(page,'episode page',maximum=200)
        if item['provider']=='cinemeta':
            from .keyless import browse_seasons
            groups=browse_seasons(self.catalog,item['providerId'])
            if season not in groups:raise ValueError('Choose a listed season.')
            data={'episodes':list(groups[season].values())}
        else:
            if season not in {s['number'] for s in item.get('seasonList',[])}:raise ValueError('Choose a listed season.')
            provider=integer(item['providerId'],'series identifier')
            data=self.cached(('season',provider,season),lambda:self.catalog.tmdb(f'tv/{provider}/season/{season}'))
            if data.get('season_number')!=season:raise CatalogUnavailable()
        rows=[];seen=set()
        for row in data.get('episodes',[])[:10000]:
            number=row.get('episode_number')
            if type(number) is not int or not 1<=number<=10000 or number in seen or row.get('season_number')!=season:continue
            seen.add(number);air=row.get('air_date');air=air if isinstance(air,str) and re.fullmatch(r'\d{4}-\d{2}-\d{2}',air) else None
            rows.append({'number':number,'season':season,'name':plain(row.get('name')),'description':plain(row.get('overview')),
                         'airDate':air,'aired':bool(air and air<=date.today().isoformat()),'runtime':row.get('runtime') if type(row.get('runtime')) is int else None})
        rows.sort(key=lambda row:row['number']);offset=(page-1)*50
        return {'items':rows[offset:offset+50],'page':page,'hasMore':offset+50<len(rows),'season':season,'total':len(rows)}

    def providers(self,item,country):
        if item.get('provider')!='tmdb' or item.get('kind') not in ('movie','tv','anime'):raise ValueError('Choose a video title.')
        source='movie' if item['kind']=='movie' else 'tv';identity=integer(item['providerId'],'title identifier');country=region(country)
        data=self.cached(('watch',source,identity),lambda:self.catalog.tmdb(f'{source}/{identity}/watch/providers'))
        found=data.get('results',{}).get(country,{})
        groups=[]
        for key,label in [('flatrate','Subscription'),('rent','Rent'),('buy','Buy'),('free','Free'),('ads','With ads')]:
            names=list(dict.fromkeys(plain(p.get('provider_name')) for p in found.get(key,[]) if p.get('provider_name')))[:40]
            if names:groups.append({'type':key,'label':label,'names':names})
        link=found.get('link','')
        if not re.fullmatch(r'https://www\.themoviedb\.org/(?:movie|tv)/[A-Za-z0-9_/?=&.-]+',link):link=None
        return {'groups':groups,'region':country,'link':link,'attribution':'Availability data from JustWatch via TMDB. Offers can change; verify with the provider.'}

    def person(self,identity,page):
        identity=integer(identity,'person identifier');page=integer(page,'credits page',maximum=100)
        profile=self.cached(('person',identity),lambda:self.catalog.tmdb(f'person/{identity}'))
        if profile.get('adult') or profile.get('id')!=identity:raise CatalogUnavailable()
        data=self.cached(('credits',identity),lambda:self.catalog.tmdb(f'person/{identity}/combined_credits'))
        rows=sorted([r for r in [*data.get('cast',[]),*data.get('crew',[])] if r.get('media_type') in ('movie','tv')],key=lambda r:float(r.get('popularity') or 0),reverse=True)
        items=[];seen=set()
        for row in rows[:3000]:
            item=self.catalog.video(row,row['media_type'])
            if not item or item['ref'] in seen:continue
            seen.add(item['ref']);items.append(item)
        offset=(page-1)*40
        return {'name':plain(profile.get('name')),'biography':plain(profile.get('biography')),'items':items[offset:offset+40],'page':page,'hasMore':offset+40<len(items)}
