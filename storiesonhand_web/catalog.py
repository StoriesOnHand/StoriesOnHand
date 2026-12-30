"""Direct catalog adapters. No Seerr, Shelfmark or Servarr service is called."""
from concurrent.futures import Future, ThreadPoolExecutor, as_completed
from html.parser import HTMLParser
import json
import hashlib
import secrets
import re
import threading
import time

import requests

VIDEO_KINDS = {'movie', 'tv', 'anime'}
READING_KINDS = {'book', 'audiobook', 'manga', 'manhwa', 'comic', 'webtoon'}
ALL_KINDS = VIDEO_KINDS | READING_KINDS


class CatalogUnavailable(Exception):
    def __init__(self,reason=None):
        self.reason=reason if reason in ('tmdb_missing','tmdb_rejected','tmdb_busy','tmdb_unreachable') else None
        super().__init__()


class PlainText(HTMLParser):
    def __init__(self):
        super().__init__()
        self.parts = []

    def handle_data(self, data):
        self.parts.append(data)


def plain(value):
    parser = PlainText()
    parser.feed(str(value or '')[:15000])
    return ' '.join(' '.join(parser.parts).split())[:5000]


def destination(item):
    kind = item['kind']
    if kind in READING_KINDS:
        return {'book': 'Books', 'audiobook': 'Audiobooks', 'manga': 'Manga', 'manhwa': 'Manhwa',
                'comic': 'Comics', 'webtoon': 'Webtoons'}[kind]
    from storiesonhand_core.catalog_tags import video_destination
    return video_destination(item)


def ref(item):
    return f"{item['provider']}:{item['kind']}:{item['providerId']}"


def is_western_comic(document):
    """A loose subject mention is insufficient to relabel a prose work."""
    subjects = [str(value).casefold() for value in document.get('subject', [])
                if not str(value).casefold().startswith('nyt:')]
    classifications = [str(value).strip() for value in document.get('ddc', [])]
    if any(value.startswith('741.5952') for value in classifications):
        return False
    if any(re.search(r'\b(?:manga|manhwa|manhua)\b', value) for value in subjects):
        return False
    # Graphic adaptations sometimes share a work with the original novel. An
    # ambiguous prose/graphic record cannot prove the displayed edition is a comic.
    if any(value.startswith('8') for value in classifications):
        return False
    graphic_class = any(value.startswith('741.5') for value in classifications)
    graphic_subject = any(re.search(r'\b(?:graphic novels?|comic books?|comic strips?|comics)\b', value)
                          for value in subjects)
    return graphic_class and graphic_subject


class Catalog:
    def __init__(self, config):
        self.config=config
        self.tmdb_key = config.get('tmdb_key', '')
        self.shared_catalog=config.get('_shared_catalog',False)
        self.client_id=secrets.token_hex(16)
        self.shared_pause=0.
        self.cache = {}
        self.lock = threading.Lock()
        self.pending_cache = {}
        self.cache_generation = 0

    def clear_cache(self):
        with self.lock:
            self.cache.clear()
            self.pending_cache.clear()
            self.cache_generation += 1

    def cached(self, key, operation, ttl=None,negative_ttl=None):
        if ttl is None:ttl=self.config.get('instance_settings',{}).get('cacheSeconds',600)
        with self.lock:
            previous = self.cache.get(key)
            if previous and previous[0] > time.monotonic():
                return json.loads(previous[1])
            pending = self.pending_cache.get(key)
            owner = pending is None
            generation = self.cache_generation
            if owner:
                pending = self.pending_cache[key] = Future()
        if not owner:
            return json.loads(pending.result())
        try:
            value=operation();encoded = json.dumps(value)
            with self.lock:
                if generation == self.cache_generation:
                    if len(self.cache) >= 512:
                        self.cache.pop(next(iter(self.cache)))
                    self.cache[key] = (time.monotonic() + (negative_ttl if value is None and negative_ttl is not None else ttl), encoded)
            pending.set_result(encoded)
            return json.loads(encoded)
        except Exception as error:
            pending.set_exception(error)
            raise
        finally:
            with self.lock:
                if self.pending_cache.get(key) is pending:
                    self.pending_cache.pop(key, None)

    def remote(self, url, *, params=None, body=None, headers=None, provider=None):
        import time as _time
        deadline=_time.monotonic()+25
        for attempt in range(3):
            try:
                with requests.Session() as client:
                    client.headers['User-Agent'] = 'Stories on Hand/0.1 private-test catalog'
                    client.headers.update(headers or {})
                    instance=self.config.get('instance_settings',{});timeout=(instance.get('connectTimeout',3),instance.get('readTimeout',8))
                    if attempt and _time.monotonic()+sum(timeout)>deadline:raise CatalogUnavailable()
                    proxy=instance.get('outboundProxy',{})
                    if proxy.get('url'):
                        from urllib.parse import urlsplit,quote
                        parsed=urlsplit(proxy['url']);authority=parsed.netloc
                        if proxy.get('username'):authority=quote(proxy['username'],safe='')+':'+quote(proxy.get('password',''),safe='')+'@'+authority
                        proxy_url=parsed.scheme+'://'+authority;client.proxies.update(http=proxy_url,https=proxy_url)
                        client.trust_env=False
                    response = client.post(url, json=body, timeout=timeout) if body is not None else client.get(url, params=params, timeout=timeout, allow_redirects=provider!='tmdb')
                    if provider=='tmdb' and 300<=response.status_code<400:raise CatalogUnavailable('tmdb_unreachable')
                    # Transient provider throttling (OpenLibrary, TMDB, AniList) and
                    # 5xx are worth a bounded retry; a definitive 4xx is not.
                    if response.status_code in (429, 500, 502, 503, 504):
                        if attempt < 2:
                            _time.sleep(0.6 * (attempt + 1))
                            continue
                        raise CatalogUnavailable('tmdb_busy' if provider=='tmdb' and response.status_code==429 else 'tmdb_unreachable' if provider=='tmdb' else None)
                    if provider=='tmdb' and response.status_code in (401,403):raise CatalogUnavailable('tmdb_rejected')
                    response.raise_for_status()
                    if len(response.content) > 4_000_000:
                        raise CatalogUnavailable()
                    return response.json()
            except requests.HTTPError:
                # Any other HTTP status (e.g. definitive 404/403) is final; do not retry.
                raise CatalogUnavailable() from None
            except CatalogUnavailable:
                raise
            except (requests.RequestException, ValueError):
                if attempt < 2:
                    _time.sleep(0.6 * (attempt + 1))
        raise CatalogUnavailable('tmdb_unreachable' if provider=='tmdb' else None) from None

    def shared_metadata(self,path,params):
        if time.monotonic()<self.shared_pause:raise CatalogUnavailable('tmdb_busy')
        settings=self.config.get('instance_settings',{})
        body={'path':path,'params':{'language':settings.get('metadataLanguage','en-US'),
                                   'region':settings.get('metadataRegion','US'),**params}}
        try:
            with requests.post('https://storiesonhand.com/metadata/v1',json=body,
                               headers={'X-SOH-Client':self.client_id},timeout=(3,8),
                               allow_redirects=False,stream=True) as response:
                if response.status_code==429:
                    self.shared_pause=time.monotonic()+10
                    raise CatalogUnavailable('tmdb_busy')
                if response.status_code!=200:raise ValueError()
                buf=bytearray()
                for chunk in response.iter_content(65536):
                    buf.extend(chunk)
                    if len(buf)>3900000:raise ValueError()
                result=json.loads(buf)
                if not isinstance(result,(dict,list)):raise ValueError()
                return result
        except (requests.RequestException,ValueError):
            raise CatalogUnavailable('tmdb_unreachable') from None

    def tmdb(self, path, **params):
        if not self.tmdb_key and self.shared_catalog:
            return self.shared_metadata(path,params)
        if not self.tmdb_key:
            raise CatalogUnavailable('tmdb_missing')
        from .tmdb_auth import authentication
        try:auth=authentication(self.tmdb_key)
        except ValueError:raise CatalogUnavailable('tmdb_rejected') from None
        return self.remote('https://api.themoviedb.org/3/' + path,provider='tmdb',headers=auth['headers'],
                           params={**auth['params'],'language': self.config.get('instance_settings',{}).get('metadataLanguage','en-US'),
                                   'region':self.config.get('instance_settings',{}).get('metadataRegion','US'), **params})

    def video(self, row, forced_kind=None):
        source_kind = forced_kind or row.get('media_type')
        if source_kind not in ('movie', 'tv') or row.get('adult'):
            return None
        kind = 'anime' if source_kind == 'tv' and row.get('original_language') == 'ja' and 16 in row.get('genre_ids', []) else source_kind
        item = {'provider': 'tmdb', 'providerId': str(row['id']), 'kind': kind,
                'title': row.get('title') or row.get('name') or 'Untitled',
                'year': (row.get('release_date') or row.get('first_air_date') or '')[:4],
                'cover': 'https://image.tmdb.org/t/p/w342' + row['poster_path'] if row.get('poster_path') else None,
                'backdrop': 'https://image.tmdb.org/t/p/w1280' + row['backdrop_path'] if row.get('backdrop_path') else None,
                'description': plain(row.get('overview')), 'rating': row.get('vote_average') or 0,
                'language': row.get('original_language'), 'genreIds': row.get('genre_ids', []),
                'aliases': list(dict.fromkeys(value for value in (row.get('original_title'),row.get('original_name')) if value)),
                'sourceKind': source_kind}
        if source_kind == 'tv' and row.get('first_air_date'):
            item['firstAirDate'] = row['first_air_date']
        from storiesonhand_core.catalog_tags import tmdb_fields
        item=tmdb_fields(item,row)
        return dict(item, ref=ref(item), destination=destination(item))

    def video_search(self, query, kind):
        term = re.sub("[‘’ʼ＇]", "'", query).strip()
        plain = term.replace("'", "").strip()
        if not plain:
            return []
        results = self._video_search_once(term, kind)
        if not results and plain != term and len(plain) >= 2:
            return self._video_search_once(plain, kind)
        return results

    def _video_search_once(self, query, kind):
        if self.config.get('_video_only'):
            if self.tmdb_key or self.shared_catalog:
                try:return self._tmdb_search(query,kind)
                except CatalogUnavailable:pass
            from .keyless import feed
            scope=['movie','tv'] if kind=='all' else [kind]
            with ThreadPoolExecutor(max_workers=2) as pool:
                return [item for group in pool.map(lambda k:feed(k,term=query),scope) for item in group if kind=='all' or item['kind']==kind]
        return self._tmdb_search(query,kind)

    def _tmdb_search(self,query,kind):
        path = 'search/' + (kind if kind in ('movie', 'tv') else 'multi')
        result = self.tmdb(path, query=query, include_adult='false')
        items = [self.video(row, kind if kind in ('movie', 'tv') else None) for row in result.get('results', [])]
        return [item for item in items if item and (kind != 'anime' or item['kind'] == 'anime')]

    def book(self, row, kind='book'):
        identity = str(row.get('key', '')).removeprefix('/works/')
        if not re.fullmatch(r'OL[1-9]\d*W', identity):
            return None
        editions = row.get('editions', {}).get('docs', [])
        edition = next((item for item in editions if 'eng' in item.get('language', [])), {})
        cover = edition.get('cover_i') or row.get('cover_i')
        item = {'provider': 'openlibrary', 'providerId': identity, 'kind': kind,
                'title': edition.get('title') or row.get('title') or 'Untitled',
                'authors': row.get('author_name', [])[:5], 'year': str(row.get('first_publish_year') or ''),
                'cover': f'https://covers.openlibrary.org/b/id/{cover}-M.jpg' if cover else None,
                'description': '', 'rating': 0, 'language': 'en', 'subjects': row.get('subject', [])[:40],
                'editionId': edition.get('key'), 'isbn': (edition.get('isbn') or [])[:4]}
        item['aliases']=list(dict.fromkeys(value for value in (row.get('title'),edition.get('title')) if value and value!=item['title']))
        return dict(item, ref=ref(item), destination=destination(item))

    def book_search(self, query, kind='book'):
        if self.config.get('hardcover_key'):
            from .books import Books
            try:return Books(self.config,self).search(query,kind)
            except CatalogUnavailable:pass
        return self.openlibrary_search(query,kind)

    def openlibrary_search(self, query, kind='book'):
        if kind == 'comic':
            query = 'subject:comics' if query == 'subject:comics' else '(' + query + ') AND subject:comics'
        result = self.remote('https://openlibrary.org/search.json', params={
            'q': query, 'lang': 'en', 'limit': 48 if kind == 'comic' else 24,
            'fields': 'key,title,author_name,cover_i,first_publish_year,subject,ddc,editions,editions.key,editions.title,editions.language,editions.cover_i,editions.isbn'})
        return [item for row in result.get('docs', [])
                if (kind != 'comic' or is_western_comic(row)) and (item := self.book(row, kind))]

    def illustrated_search(self, query, kind='manga',genres=None):
        country = ',countryOfOrigin:JP' if kind == 'manga' else ',countryOfOrigin:KR' if kind == 'manhwa' else ',tag_in:["Long Strip"]' if kind=='webtoon' else ''
        arguments='search:$q' if query else 'genre_in:$genres,sort:POPULARITY_DESC' if genres else 'sort:POPULARITY_DESC'
        declaration='($q:String!)' if query else '($genres:[String])' if genres else ''
        result = self.remote('https://graphql.anilist.co', body={
            'query': 'query'+declaration+'{Page(perPage:24){media('+arguments+',type:MANGA,format_in:[MANGA,ONE_SHOT],isAdult:false' + country +
                     '){id countryOfOrigin isAdult tags{name} title{english romaji} synonyms coverImage{large} description startDate{year} averageScore genres status chapters volumes}}}',
            'variables': {'q': query} if query else {'genres':genres} if genres else {}})
        if result.get('errors'):raise CatalogUnavailable()
        items = []
        for row in result.get('data', {}).get('Page', {}).get('media', []):
            if row.get('isAdult'):continue
            origin=row.get('countryOfOrigin');scroll=any(tag.get('name')=='Long Strip' for tag in row.get('tags',[]))
            actual_kind='manhwa' if origin=='KR' else 'manga' if origin=='JP' else 'webtoon' if scroll else None
            if actual_kind is None:continue
            categories=[actual_kind]+(['webtoon'] if scroll and actual_kind!='webtoon' else [])
            if kind!='illustrated' and kind not in categories:continue
            item = {'provider': 'anilist', 'providerId': str(row['id']), 'kind': actual_kind,
                    'title': row['title'].get('english') or row['title'].get('romaji'),
                    'cover': row.get('coverImage', {}).get('large'), 'description': plain(row.get('description')),
                    'year': str(row.get('startDate', {}).get('year') or ''),
                    'rating': (row.get('averageScore') or 0) / 10, 'subjects': row.get('genres', []),
                    'language': 'en', 'chapters': row.get('chapters'), 'volumes': row.get('volumes'),
                    'publicationStatus': row.get('status'), 'catalogComplete': False}
            item.update(categories=categories,countryOfOrigin=origin,readingFormat='Vertical scroll' if scroll else 'Pages',isAdult=False)
            item['aliases']=list(dict.fromkeys(value for value in [*row['title'].values(),*row.get('synonyms',[])] if value and value!=item['title']))[:12]
            items.append(dict(item, ref=ref(item), destination=destination(item)))
        return items

    def illustrated_catalog(self,query,kind='illustrated',genres=None,allow_mature=False):
        from .reading import ReadingCatalog,merge_sources
        items=[];failures=0
        def metadata():return self.illustrated_search(query,kind,genres)
        source=ReadingCatalog(self.config)
        operations=[metadata]
        if source.sources(kind):operations.append(lambda:source.search(query,kind,allow_mature=allow_mature))
        with ThreadPoolExecutor(max_workers=2) as pool:
            futures=[pool.submit(operation) for operation in operations]
            for index,future in enumerate(futures):
                try:rows=future.result()
                except CatalogUnavailable:failures+=1;continue
                items=merge_sources(items,rows) if index else rows
        if failures==len(operations):raise CatalogUnavailable()
        with self.lock:self.cache[('reading-status',kind,query.casefold(),allow_mature)]=(time.monotonic()+600,json.dumps(source.statuses))
        return [item for item in items if kind=='illustrated' or kind in item.get('categories',[item['kind']])]

    def search(self, query, kind='all', allow_mature=False,enabled_kinds=None):
        from storiesonhand_core.media_types import type_visible
        if kind != 'all' and kind not in ALL_KINDS:
            raise ValueError('Choose a supported media type')
        enabled=set(ALL_KINDS if enabled_kinds is None else enabled_kinds)&ALL_KINDS
        if kind!='all' and kind not in enabled:return {'items':[],'providers':[]}
        reading=next((category for category in ('book','audiobook','comic') if category in enabled),'book')
        illustrated=enabled&{'manga','manhwa','webtoon'}
        illustrated_kind=next(iter(illustrated)) if len(illustrated)==1 else 'illustrated'
        tasks = []
        if (kind == 'all' and enabled&VIDEO_KINDS) or kind in VIDEO_KINDS:
            tasks.append(('Movies and shows', lambda: self.video_search(query, kind)))
        if (kind == 'all' and enabled&{'book','audiobook','comic'}) or kind in ('book', 'audiobook', 'comic'):
            tasks.append(('Books', lambda: self.book_search(query, reading if kind == 'all' else kind)))
        if kind in ('manga', 'manhwa', 'webtoon'):
            tasks.append(('Illustrated series', lambda: self.illustrated_catalog(query, kind, allow_mature=allow_mature)))
        elif kind == 'all' and enabled&{'manga','manhwa','webtoon'}:
            tasks.append(('Manga, manhwa and webtoons', lambda: self.illustrated_catalog(query, illustrated_kind, allow_mature=allow_mature)))
        items, providers = [], []
        with ThreadPoolExecutor(max_workers=3) as pool:
            futures = {pool.submit(self.cached, ('search', name, kind, query.casefold(), allow_mature,tuple(sorted(enabled))), task): name for name, task in tasks}
            for future in as_completed(futures):
                try:
                    items.extend(future.result())
                    providers.append({'name': futures[future], 'available': True})
                except CatalogUnavailable:
                    providers.append({'name': futures[future], 'available': False})
        # Interleave different kinds instead of burying books after movie results.
        groups = {}
        for item in items:
            if not type_visible(item,enabled):continue
            groups.setdefault(item['kind'], []).append(item)
        ordered = []
        while any(groups.values()):
            for group in groups.values():
                if group:
                    ordered.append(group.pop(0))
        if kind in ('manga','manhwa','webtoon') or kind=='all' and enabled&{'manga','manhwa','webtoon'}:
            providers.extend(self.cached(('reading-status',illustrated_kind if kind=='all' else kind,query.casefold(),allow_mature),lambda:[],ttl=600))
        return {'items': ordered, 'providers': providers}

    def details(self, item, *, allow_mature=False):
        item = dict(item)
        if item['provider']=='cinemeta':
            from .keyless import details
            return self.cached(('cinemeta',item['ref']),lambda:details(item),ttl=3600)
        if item['provider'] == 'tmdb':
            def fetch_details():
                checked = time.time()
                data = self.tmdb(f"{item['sourceKind']}/{item['providerId']}",
                                 append_to_response='release_dates,content_ratings,alternative_titles,credits,videos,keywords'+(',watch/providers' if item['kind']=='movie' and self.tmdb_key else ''))
                return dict(data, _releaseCheckedAt=checked)
            row = self.cached(('details', item['ref']), fetch_details)
            from storiesonhand_core.catalog_tags import tmdb_fields
            item=tmdb_fields(item,row,detailed=True)
            if item['kind'] in ('tv', 'anime') and row.get('first_air_date'):
                item['firstAirDate'] = row['first_air_date']
            alternatives=row.get('alternative_titles',{})
            names=[row.get('original_title'),row.get('original_name'),*[value.get('title') for value in alternatives.get('titles',alternatives.get('results',[]))]]
            item['aliases']=list(dict.fromkeys(value for value in [*item.get('aliases',[]),*names] if isinstance(value,str) and value and value!=item['title']))[:12]
            if item['kind'] == 'movie':
                # Search may use a regional date; release names use the original.
                if (str(row.get('id'))==str(item.get('providerId')) and
                        re.fullmatch(r'tt\d{5,12}',str(row.get('imdb_id') or ''))):
                    item['imdbId']=row['imdb_id']
                # Only this movie's verified dates may expand its identity years.
                original=str(row.get('release_date') or '')[:4]
                if re.fullmatch(r'[12]\d{3}',original):
                    item['originalYear']=original
                    dates=[str(release.get('release_date') or '')[:4]
                        for country in row.get('release_dates',{}).get('results',[]) if country.get('iso_3166_1')=='US'
                        for release in country.get('release_dates',[]) if release.get('type') in (2,3)]
                    regional=min((year for year in dates if re.fullmatch(r'[12]\d{3}',year)),default=original)
                    years={original,regional} if 0<=int(regional)-int(original)<=2 else {original}
                    # Festival premieres can predate the primary theatrical year.
                    # Never infer an alternate year from age or from a home release.
                    if str(row.get('id'))==str(item['providerId']):
                        from datetime import date
                        for country in row.get('release_dates',{}).get('results',[]):
                            for release in country.get('release_dates',[]):
                                if release.get('type')!=1:continue
                                try:premiere=date.fromisoformat(str(release.get('release_date'))[:10])
                                except ValueError:continue
                                if premiere.year==int(original)-1:years.add(str(premiere.year))
                    item['releaseYears']=sorted(years)
                from storiesonhand_core.movie_availability import regional_dates,record_streaming
                item['regionalReleaseDates'] = regional_dates(row.get('release_dates', {}).get('results', []))
                item['releaseDatesCheckedAt'] = row.get('_releaseCheckedAt', 0)
                record_streaming(item['regionalReleaseDates'],row,item['providerId'],item['releaseDatesCheckedAt'])
                american = next((country for country in row.get('release_dates', {}).get('results', []) if country.get('iso_3166_1') == 'US'), {})
                ratings = [release.get('certification') for release in american.get('release_dates', []) if release.get('certification')]
                from storiesonhand_core.content_policy import MOVIE
                item['usRatings']=list(dict.fromkeys(value for value in ratings if value in MOVIE))
                item['certification']=max(item['usRatings'],key=MOVIE.get) if item['usRatings'] else None
            else:
                from storiesonhand_core.content_policy import TV
                item['usRatings']=list(dict.fromkeys(value.get('rating') for value in row.get('content_ratings',{}).get('results',[]) if value.get('iso_3166_1')=='US' and value.get('rating') in TV))
                item['certification']=max(item['usRatings'],key=TV.get) if item['usRatings'] else None
            item['usRatingChecked']=True
            item['usRatingCheckedAt']=time.time()
            item['description'] = plain(row.get('overview'))
            item['genres'] = [genre['name'] for genre in row.get('genres', [])]
            item['genreIds'] = [genre['id'] for genre in row.get('genres', [])]
            item['runtime'] = row.get('runtime')
            item['seasons'] = row.get('number_of_seasons')
            item['status']=plain(row.get('status'))
            item['tagline']=plain(row.get('tagline'))
            item['backdrop']='https://image.tmdb.org/t/p/w1280'+row['backdrop_path'] if isinstance(row.get('backdrop_path'),str) and re.fullmatch(r'/[A-Za-z0-9_.-]+',row['backdrop_path']) else None
            group=row.get('belongs_to_collection')
            item['movieCollection']={'id':group['id'],'name':plain(group.get('name')),'cover':'https://image.tmdb.org/t/p/w342'+group['poster_path'] if isinstance(group.get('poster_path'),str) and re.fullmatch(r'/[A-Za-z0-9_.-]+',group['poster_path']) else None} if isinstance(group,dict) and type(group.get('id')) is int else None
            item['seasonList']=[{'number':s['season_number'],'name':plain(s.get('name')),'episodeCount':s['episode_count'],'airDate':s.get('air_date'),'description':plain(s.get('overview')),
                'cover':'https://image.tmdb.org/t/p/w185'+s['poster_path'] if isinstance(s.get('poster_path'),str) and re.fullmatch(r'/[A-Za-z0-9_.-]+',s['poster_path']) else None}
                for s in row.get('seasons',[]) if type(s.get('season_number')) is int and 0<=s['season_number']<=1000 and type(s.get('episode_count')) is int and 0<s['episode_count']<=10000]
            item['cast']=[{'id':p.get('id'),'name':plain(p.get('name')),'character':plain(p.get('character')),'image':'https://image.tmdb.org/t/p/w185'+p['profile_path'] if isinstance(p.get('profile_path'),str) and re.fullmatch(r'/[A-Za-z0-9_.-]+',p['profile_path']) else None} for p in row.get('credits',{}).get('cast',[])[:8]]
            item['trailer']=next(('https://www.youtube.com/watch?v='+v['key'] for v in row.get('videos',{}).get('results',[]) if v.get('site')=='YouTube' and v.get('type')=='Trailer' and isinstance(v.get('key'),str) and re.fullmatch(r'[A-Za-z0-9_-]{11}',v['key'])),None)
        elif item['provider'] == 'openlibrary' and item.get('metadataSource',{}).get('provider')!='hardcover':
            row = self.cached(('details', item['ref']), lambda: self.remote('https://openlibrary.org/works/' + item['providerId'] + '.json'))
            description = row.get('description', '')
            item['description'] = plain(description.get('value', '') if isinstance(description, dict) else description)
        elif item.get('nativeMigration'):
            from .native_reading import NativeReading
            from .services import ServiceError
            reader=NativeReading(self.config)
            binding=item['nativeSource']
            if reader.enabled(binding['source']):
                try:
                    fresh=self.cached(('native-series-details',binding['key'],allow_mature),
                                      lambda:reader.resolve(binding['url'],allow_mature=allow_mature),ttl=300)
                except (ServiceError,ValueError,PermissionError):raise CatalogUnavailable() from None
                if fresh['nativeSource']!=binding:raise CatalogUnavailable()
                for field in ('description','authors','subjects','publicationStatus','chapters'):
                    if fresh.get(field) is not None:item[field]=fresh[field]
                item['requiresMature']=bool(item.get('requiresMature') or fresh.get('requiresMature'))
        elif item['provider']=='native-reading':
            from .native_reading import NativeReading
            from .services import ServiceError
            if item['nativeSource'].get('source')=='toonily' and not allow_mature:raise CatalogUnavailable()
            try:item.update(self.cached(('native-series-details',item['providerId'],allow_mature),lambda:NativeReading(self.config).resolve(item['nativeSource']['url'],allow_mature=allow_mature),ttl=300))
            except (ServiceError,ValueError,PermissionError):raise CatalogUnavailable() from None
        elif item['provider']=='suwayomi':
            from .services import Services,ServiceError
            base=self.config.get('services',{}).get('suwayomi',{}).get('url','').rstrip('/')
            try:
                row=self.cached(('source-details',base,item['providerId']),lambda:Services(self.config).call('GET',base+'/api/v1/manga/'+item['providerId'],params={'onlineFetch':'true'}).json(),ttl=300)
            except (ServiceError,ValueError):raise CatalogUnavailable() from None
            if str(row.get('id'))!=item['providerId']:raise CatalogUnavailable()
            item.update(description=plain(row.get('description')),authors=[name for name in [row.get('author')] if name],subjects=row.get('genre') or [])
        item['destination'] = destination(item)
        return item

    def discover(self, kind='movie', allow_mature=False):
        if kind in ('book', 'audiobook', 'comic'):
            return self.cached(('discover', kind, allow_mature), lambda: self.book_search('subject:comics' if kind == 'comic' else 'subject:fiction', kind), ttl=3600)
        if kind in ('manga', 'manhwa', 'webtoon'):
            return self.cached(('discover', kind, allow_mature), lambda: self.illustrated_catalog('',kind,allow_mature=allow_mature), ttl=900)
        source = 'movie' if kind == 'movie' else 'tv'
        params = {'include_adult': 'false', 'sort_by': 'popularity.desc'}
        if kind == 'anime':
            params.update(with_original_language='ja', with_genres=16)
        rows = self.tmdb('discover/' + source, **params).get('results', [])
        return [item for row in rows if (item := self.video(row, source))]

    def recommend(self,user_id,history,kind,*,hide_requested=True,allow_mature=False):
        from storiesonhand_core.taste import profile,rank
        weights=profile(history)
        if not weights:return self.discover(kind,allow_mature),False
        fingerprint=hashlib.sha256(json.dumps(history,sort_keys=True).encode()).hexdigest()
        def generate():
            if kind in VIDEO_KINDS:
                source='movie' if kind=='movie' else 'tv'
                from collections import Counter
                adjusted=Counter()
                mapping={28:10759,12:10759,878:10765,14:10765,10749:18,53:9648,27:9648,36:99,10752:10768} if source=='tv' else {10759:28,10765:878,10762:10751,10768:10752}
                for genre,weight in weights.items():adjusted[mapping.get(genre,genre)]+=weight
                interests=[str(genre) for genre in sorted(adjusted,key=adjusted.get,reverse=True)[:6]]
                params={'include_adult':'false','with_genres':'|'.join(interests),'sort_by':'popularity.desc'}
                if kind=='anime':
                    preferred=next((genre for genre in interests if genre!='16'),None)
                    params.update(with_original_language='ja',with_genres='16,'+preferred if preferred else '16')
                results=[]
                for page in (1,2):
                    rows=self.tmdb('discover/'+source,page=page,**params).get('results',[])
                    results.extend(item for row in rows if (item:=self.video(row,source)))
            elif kind in ('book','audiobook','comic'):
                from storiesonhand_core.taste import SUBJECT_GENRES
                topics=[word for genre in sorted(weights,key=weights.get,reverse=True) for word,identity in SUBJECT_GENRES if genre==identity][:3] or ['fiction']
                if kind=='comic':topics=['comics']
                with ThreadPoolExecutor(max_workers=3) as pool:
                    results=[item for group in pool.map(lambda topic:self.cached(('reading-topic',kind,topic),lambda:self.book_search('subject:"'+topic+'"',kind),ttl=900),topics) for item in group]
            else:
                names={28:'Action',12:'Adventure',16:'Fantasy',35:'Comedy',18:'Drama',14:'Fantasy',27:'Horror',
                       9648:'Mystery',10749:'Romance',878:'Sci-Fi',53:'Thriller',10759:'Action',10765:'Fantasy'}
                topics=list(dict.fromkeys(names[genre] for genre in sorted(weights,key=weights.get,reverse=True) if genre in names))[:3]
                # Do not require every taste genre simultaneously; that produced
                # tiny, obscure intersections instead of useful recommendations.
                def topic_candidates(topic):
                    try:return self.cached(('illustrated-topic',kind,topic),lambda:self.illustrated_search('',kind,genres=[topic] if topic else None),ttl=900)
                    except CatalogUnavailable:return []
                with ThreadPoolExecutor(max_workers=3) as pool:results=[item for group in pool.map(topic_candidates,topics or [None]) for item in group]
                from .reading import ReadingCatalog,merge_sources
                source=ReadingCatalog(self.config)
                if source.sources(kind):
                    results=merge_sources(results,self.cached(('reading-popular',kind,allow_mature),lambda:source.search('',kind,allow_mature=allow_mature),ttl=900))
                if not results:results=self.discover(kind,allow_mature)
            return rank(results,history,hide_requested=hide_requested)[:24]
        return self.cached(('recommendations-v1',user_id,kind,fingerprint,hide_requested,allow_mature),generate,ttl=900),True
