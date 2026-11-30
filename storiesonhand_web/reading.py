"""Bounded catalog searches through the configured reading-source connector."""
import contextlib
import threading
from concurrent.futures import ThreadPoolExecutor

from storiesonhand_core.acquisition import normalize
from .services import Services,ServiceError

# Suwayomi stores source preferences per source, not per user, so a transient
# mature-mode window is serialized per source to avoid leaking mature results
# to a request that is not allowed to see them.
_source_locks={}
_lock_registry=threading.Lock()


def _source_lock(source_id):
    with _lock_registry:return _source_locks.setdefault(str(source_id),threading.Lock())


def family_switch(service,source):
    """Return the Toonily mature-content (position, value) pair, or (None, None)."""
    base=service.config['services']['suwayomi']['url'].rstrip('/')
    preferences=service.call('GET',base+'/api/v1/source/'+str(source['id'])+'/preferences').json()
    for index,row in enumerate(preferences):
        props=row.get('props',{})
        if props.get('key')=='pref_show_mature':return row.get('position',index),props.get('currentValue')
    return None,None


def set_family_preference(service,source,position,value):
    """Toggle a family-only source's mature filter through the connector."""
    service.illustrated_graphql('mutation($source:LongString!,$pos:Int!,$on:Boolean!){updateSourcePreference(input:{source:$source,change:{position:$pos,switchState:$on}}){clientMutationId}}',
                                {'source':str(source['id']),'pos':position,'on':bool(value)})


def family_safe(service,source):
    if not source.get('familyOnly'):return True
    _,current=family_switch(service,source)
    return current is False


@contextlib.contextmanager
def family_access(service,source):
    """Temporarily lift a family-only source's mature filter, then restore it.

    The resting state always returns to family-safe so accounts without the
    mature-reading grant keep working; non-permitted searches take the same
    lock and therefore never observe the transient window.
    """
    with _source_lock(source['id']):
        position,current=family_switch(service,source)
        if position is None:raise ServiceError('Toonily family mode is unavailable for this connection.')
        if current is not True:
            set_family_preference(service,source,position,True)
            _,confirmed=family_switch(service,source)
            if confirmed is not True:raise ServiceError('Mature reading access could not be enabled for this source.')
        try:yield
        finally:
            if current is not True:
                try:set_family_preference(service,source,position,False)
                except ServiceError:pass


def _search(service,source,query,page):
    data=service.illustrated_graphql('''mutation($source:LongString!,$query:String,$mode:FetchSourceMangaType!,$page:Int!){
      fetchSourceManga(input:{source:$source,type:$mode,page:$page,query:$query}){
        hasNextPage mangas{id title url}}}''',{'source':str(source['id']),'query':query,
                                            'mode':'SEARCH' if query else 'POPULAR','page':page})
    result=data.get('fetchSourceManga') or {};rows=result.get('mangas',[])
    # Some sources mix recommendation cards into search results. They are not matches.
    terms=normalize(query).split()
    # Live search is called before the final word is finished. Match completed
    # words exactly, but let the last token be a prefix of a title word.
    def matches(row):
        words=normalize(row.get('title','')).split()
        return not terms or (all(term in words for term in terms[:-1]) and
                             any(word.startswith(terms[-1]) for word in words))
    return [row for row in rows if matches(row)]


def search_source(service,source,query='',page=1,allow_mature=False):
    if not source.get('familyOnly'):return _search(service,source,query,page)
    if allow_mature:
        with family_access(service,source):return _search(service,source,query,page)
    with _source_lock(source['id']):
        if not family_safe(service,source):raise ServiceError('Toonily family mode must remain enabled for this connection.')
        return _search(service,source,query,page)


class ReadingCatalog:
    def __init__(self,config):self.config=config;self.service=Services(config);self.statuses=[]

    def sources(self,kind):
        from .native_reading import NativeReading
        return [row for row in self.config.get('services',{}).get('suwayomi',{}).get('catalog_sources',[])
                if row.get('kind') in ('manhwa','webtoon') and (kind=='illustrated' or row['kind']==kind)]+NativeReading(self.config).sources(kind)

    def search(self,query,kind,allow_mature=False):
        sources=self.sources(kind)
        if not sources:return []
        def load(source):
            if source.get('native'):
                from .native_reading import NativeReading
                try:items=NativeReading(self.config).search(query,source['native'],allow_mature)
                except (ServiceError,ValueError,PermissionError):return [],{'name':source['name'],'available':False}
                return items,{'name':source['name'],'available':True,'filter':'mature-grant' if source['native']=='toonily' and not allow_mature else None}
            try:rows=search_source(self.service,source,query,allow_mature=allow_mature)
            except (ServiceError,ValueError):return [],{'name':source['name'],'available':False,'filter':'family' if source.get('familyOnly') and not allow_mature else None}
            items=[]
            for row in rows[:24]:
                if type(row.get('id')) is not int or not row.get('title'):continue
                binding={'sourceId':str(source['id']),'mangaId':row['id'],'name':source['name'],
                         'familyOnly':bool(source.get('familyOnly')),'requiresMature':bool(source.get('familyOnly') and allow_mature)}
                item={'kind':source['kind'],'provider':'suwayomi','providerId':str(row['id']),
                      'title':row['title'],'authors':[],'description':'','cover':None,'year':'','rating':0,
                      'language':'en','subjects':[],'sourceBindings':[binding],'categories':[source['kind']],
                      'readingFormat':'Vertical scroll' if source['kind']=='webtoon' else None,
                      'catalogComplete':False,'publicationStatus':'UNKNOWN','requiresMature':bool(source.get('familyOnly') and allow_mature)}
                item['ref']=f"suwayomi:{item['kind']}:{row['id']}"
                item['destination']='Webtoons' if item['kind']=='webtoon' else 'Manhwa'
                items.append(item)
            return items,{'name':source['name'],'available':True,'filter':'family' if source.get('familyOnly') and not allow_mature else None}
        with ThreadPoolExecutor(max_workers=2) as pool:results=list(pool.map(load,sources))
        self.statuses=[status for items,status in results]
        return [item for items,status in results for item in items]


def merge_sources(items,supplement):
    """Attach a unique same-title source to metadata; never merge ambiguous matches."""
    result=list(items)
    for incoming in supplement:
        if incoming.get('requiresMature'):
            result.append(incoming);continue
        candidates=[item for item in result if normalize(incoming['title']) in
                    {normalize(value) for value in [item['title'],*item.get('aliases',[])]} and
                    item['kind'] in ('manga','manhwa','webtoon')]
        if len(candidates)==1:
            target=candidates[0];bindings=target.setdefault('sourceBindings',[])
            if incoming.get('nativeSource'):target.setdefault('nativeSource',incoming['nativeSource'])
            for binding in incoming['sourceBindings']:
                if binding not in bindings:bindings.append(binding)
            if incoming['kind']=='webtoon':
                categories=target.setdefault('categories',[target['kind']])
                if 'webtoon' not in categories:categories.append('webtoon')
                target['readingFormat']='Vertical scroll'
        else:result.append(incoming)
    return result
