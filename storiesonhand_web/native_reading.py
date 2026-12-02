"""Original, bounded adapters for publicly accessible reading-source pages.

No authentication/challenge bypass, browser automation, paid episode access or
third-party extension service. Source restrictions are reported, never bypassed.
"""
from html.parser import HTMLParser
from urllib.parse import urlsplit,urljoin,parse_qs,urlencode
import hashlib,json,re,time
import requests
from .catalog import plain,destination
from .services import ServiceError
from .public_imports import allowed_url
from storiesonhand_core.acquisition import normalize

SOURCES={'webtoon':{'name':'WEBTOON','kind':'webtoon','base':'https://www.webtoons.com','hosts':['www.webtoons.com','m.webtoons.com'],
                    'images':['webtoon-phinf.pstatic.net','webtoon-phinf.pstatic.net.nheos.com','www.webtoons.com']},
         'toonily':{'name':'Toonily','kind':'manhwa','base':'https://toonily.com','hosts':['toonily.com','www.toonily.com'],
                    'images':['toonily.com','www.toonily.com','static.tnlycdn.com','data.tnlycdn.com']},
         'mangadex':{'name':'MangaDex','kind':'manga','base':'https://mangadex.org','api':'https://api.mangadex.org',
                     'hosts':['mangadex.org','api.mangadex.org'],
                     # MangaDex@Home nodes are dynamic subdomains; port 443 is forced when requesting them.
                     'images':['uploads.mangadex.org','*.mangadex.network']}}
MANGADEX_ID=r'[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}'


class Node:
    def __init__(self,tag='',attrs=(),parent=None):self.tag=tag;self.attrs=dict(attrs);self.parent=parent;self.children=[];self.parts=[]
    def has(self,value):return value in self.attrs.get('class','').split() or self.attrs.get('id')==value
    def descendants(self):
        for child in self.children:yield child;yield from child.descendants()
    def text(self):return ' '.join(' '.join(value.text() if isinstance(value,Node) else value for value in self.parts).split())
    def inside(self,*names):
        node=self
        while node:
            if any(node.has(name) for name in names):return True
            node=node.parent
        return False


class Document(HTMLParser):
    def __init__(self,text):
        super().__init__(convert_charrefs=True);self.root=Node();self.current=self.root;self.count=0;self.depth=0;self.feed(text)
    def handle_starttag(self,tag,attrs):
        self.count+=1
        if self.count>100000 or self.depth>200:raise ServiceError('This source page exceeds the parsing limit.')
        node=Node(tag,attrs,self.current);self.current.children.append(node);self.current.parts.append(node)
        if tag not in ('area','base','br','col','embed','hr','img','input','link','meta','param','source','track','wbr'):self.current=node;self.depth+=1
    def handle_startendtag(self,tag,attrs):self.handle_starttag(tag,attrs);self.handle_endtag(tag)
    def handle_endtag(self,tag):
        node=self.current;closed=0
        while node.parent:
            closed+=1
            if node.tag==tag:self.current=node.parent;self.depth=max(0,self.depth-closed);return
            node=node.parent
    def handle_data(self,text):
        if self.current.tag not in ('script','style'):self.current.parts.append(text)
    def nodes(self):return self.root.descendants()
    def meta(self,key):return next((n.attrs.get('content','') for n in self.nodes() if n.tag=='meta' and (n.attrs.get('property')==key or n.attrs.get('name')==key)),'')


def source_document(text,*,viewer=False):
    document=Document(text)
    challenge=('challenge-form','cf-challenge-running','cf-chl-widget','login_required','age_gate','age-gate','ageGate')
    paywall=('episode_paywall','paywall','viewer_locked')
    viewer_restrictions=('fast_pass','daily_pass') if viewer else ()
    title=next((plain(node.text()).strip().casefold() for node in document.nodes() if node.tag=='title'),'')
    def visible(node):
        while node:
            if 'hidden' in node.attrs or node.attrs.get('aria-hidden')=='true' or re.search(r'display\s*:\s*none',node.attrs.get('style',''),re.I):return False
            node=node.parent
        return True
    if (title in ('just a moment...','just a moment…','access denied','attention required! | cloudflare','verify you are human','login required')
            or any(node.has(value) and visible(node) for node in document.nodes() for value in (*challenge,*paywall,*viewer_restrictions))):
        raise ServiceError('This source requires a sign-in, age verification, payment or browser challenge. The native adapter cannot bypass it.')
    return document


def series_url(value):
    if not isinstance(value,str) or len(value)>1000:raise ServiceError('Use a supported series or chapter address.')
    for source,settings in SOURCES.items():
        if not allowed_url(value,settings['hosts']):continue
        parsed=urlsplit(value)
        if source=='mangadex':
            match=re.fullmatch(r'/title/('+MANGADEX_ID+r')(?:/[^/]{0,200})?/?',parsed.path)
            if not match or parsed.hostname!='mangadex.org':break
            return source,settings['base']+'/title/'+match[1]
        if source=='toonily':
            # The publisher's older /webtoon/ links refer to the same /serie/
            # identity. Normalize them without adding a host or access bypass.
            match=re.fullmatch(r'/(?:serie|webtoon)/([A-Za-z0-9_-]{1,200})(?:/(?:chapter-[A-Za-z0-9_.-]+)?)?/?',parsed.path)
            if not match:break
            return source,settings['base']+'/serie/'+match[1]+'/'
        match=re.fullmatch(r'/en/([a-z0-9_-]{1,80})/([a-z0-9_-]{1,200})/(?:[A-Za-z0-9_-]{1,200}/)?(?:list|viewer)/?',parsed.path)
        number=parse_qs(parsed.query).get('title_no',[])
        if match and len(number)==1 and re.fullmatch(r'[1-9]\d{0,9}',number[0]):return source,settings['base']+'/en/'+match[1]+'/'+match[2]+'/list?title_no='+number[0]
    raise ServiceError('Use a WEBTOON English, Toonily or MangaDex series address.')


def series_key(source,url):return source+'-'+hashlib.sha256(url.encode()).hexdigest()[:24]


class NativeReading:
    def __init__(self,config):self.config=config
    def enabled(self,source):return source in self.config.get('native_reading_sources',[])
    def sources(self,kind):
        return [dict(id='native-'+key,native=key,**value) for key,value in SOURCES.items()
                if self.enabled(key) and (kind in ('illustrated',value['kind']) or key=='mangadex' and kind=='manhwa')]

    def fetch(self,url,hosts,*,maximum=4*1024**2,binary=False,referer=None,cancelled=None,allow_mature=False,post=False):
        started=time.monotonic();headers={'User-Agent':'Stories on Hand/0.1 (permitted reading source access)'}
        if referer:headers['Referer']=referer
        try:
            for _ in range(4):
                if not allowed_url(url,hosts):raise ServiceError('The source redirected outside its approved hosts.')
                scoped_headers=dict(headers)
                if allow_mature and urlsplit(url).hostname in SOURCES['toonily']['hosts']:scoped_headers['Cookie']='toonily-mature=1'
                operation=requests.post if post else requests.get
                with operation(url,headers=scoped_headers,stream=True,timeout=(3,12),allow_redirects=False) as response:
                    if response.status_code in (301,302,303,307,308):url=urljoin(url,response.headers.get('Location',''));continue
                    if response.status_code!=200:raise ServiceError('This source is unavailable or requires access that the native adapter cannot provide.')
                    content=bytearray()
                    for chunk in response.iter_content(65536):
                        if time.monotonic()-started>45 or len(content)+len(chunk)>maximum or cancelled and cancelled():raise ServiceError('The source transfer was stopped or exceeded its limits.')
                        content.extend(chunk)
                    return bytes(content) if binary else content.decode('utf-8',errors='replace')
        except requests.RequestException:raise ServiceError('This reading source did not respond. Existing files were kept.') from None
        raise ServiceError('Too many source redirects.')

    # ------------------------------------------------------------ MangaDex (official JSON API)
    @staticmethod
    def mangadex_ratings(allow_mature):
        # Explicit sexual content ('pornographic') is never requested.
        return ['safe','suggestive',*(['erotica'] if allow_mature else [])]

    def mangadex_api(self,path,params=(),cancelled=None):
        settings=SOURCES['mangadex']
        try:data=json.loads(self.fetch(settings['api']+path+('?'+urlencode(list(params)) if params else ''),settings['hosts'],cancelled=cancelled))
        except ValueError:raise ServiceError('MangaDex returned an unreadable response.') from None
        if not isinstance(data,dict) or data.get('result')=='error':raise ServiceError('MangaDex did not accept this request.')
        return data

    def mangadex_item(self,row):
        attributes=row.get('attributes') or {}
        titles=attributes.get('title') or {}
        title=titles.get('en') or next((v for alt in attributes.get('altTitles') or [] for k,v in alt.items() if k=='en'),None) or next(iter(titles.values()),'')
        if not isinstance(title,str) or not title.strip() or not re.fullmatch(MANGADEX_ID,str(row.get('id',''))):return None
        kind='manhwa' if attributes.get('originalLanguage')=='ko' else 'manga'
        url=SOURCES['mangadex']['base']+'/title/'+row['id'];key=series_key('mangadex',url)
        cover=next((rel.get('attributes',{}).get('fileName') for rel in row.get('relationships',[]) if rel.get('type')=='cover_art'),None)
        cover=f"https://uploads.mangadex.org/covers/{row['id']}/{cover}.512.jpg" if isinstance(cover,str) and re.fullmatch(r'[\w.-]{1,200}',cover) else None
        authors=[rel.get('attributes',{}).get('name') for rel in row.get('relationships',[]) if rel.get('type') in ('author','artist') and rel.get('attributes',{}).get('name')]
        item={'provider':'native-reading','providerId':key,'kind':kind,'title':plain(title)[:300],'ref':'native-reading:'+kind+':'+key,
              'description':plain((attributes.get('description') or {}).get('en',''))[:4000],'cover':cover,'authors':list(dict.fromkeys(authors))[:4],
              'year':attributes.get('year') or '','rating':0,'language':'en','categories':[kind],'nativeSource':{'source':'mangadex','url':url,'key':key},
              'sourceBindings':[],'requiresMature':attributes.get('contentRating')=='erotica','readingFormat':'Pages','catalogComplete':False,
              'publicationStatus':str(attributes.get('status') or 'unknown').upper()}
        classification=attributes.get('contentRating')
        if classification in ('safe','suggestive','erotica','pornographic'):
            item.update(sourceMaturity='adult' if classification in ('erotica','pornographic') else classification,
                        sourceMaturityProvider='MangaDex')
        item['destination']=destination(item);return item

    def resolve(self,url,allow_mature=False):
        source,url=series_url(url)
        if not self.enabled(source):raise ServiceError('An administrator must enable this native reading source.')
        if source=='mangadex':
            identity=url.rsplit('/',1)[1]
            row=self.mangadex_api('/manga/'+identity,[('includes[]','cover_art'),('includes[]','author'),('includes[]','artist')]).get('data') or {}
            if row.get('id')!=identity:raise ServiceError('MangaDex did not verify the requested series identity.')
            if (row.get('attributes') or {}).get('contentRating') not in self.mangadex_ratings(allow_mature):raise PermissionError('This series is outside your reading content settings.')
            item=self.mangadex_item(row)
            if not item:raise ServiceError('MangaDex did not return a verified series title.')
            return item
        if source=='toonily' and not allow_mature:raise PermissionError('This source requires the individual mature-reading grant.')
        document=source_document(self.fetch(url,SOURCES[source]['hosts'],allow_mature=allow_mature))
        title=plain(document.meta('og:title')).split(' | ')[0]
        if not title:title=next((plain(n.text()) for n in document.nodes() if n.tag=='h1' or n.has('subj')),'')
        if not title:raise ServiceError('The source did not return a verified series title.')
        canonical=document.meta('og:url') or next((n.attrs.get('href') for n in document.nodes() if n.tag=='link' and 'canonical' in n.attrs.get('rel','').split()),None)
        if not canonical or series_url(urljoin(url,canonical))!=(source,url):raise ServiceError('The source did not verify the requested series identity.')
        settings=SOURCES[source];key=series_key(source,url);cover=document.meta('og:image')
        if not allowed_url(cover,settings['images']):cover=None
        item={'provider':'native-reading','providerId':key,'kind':settings['kind'],'title':title[:300],'ref':'native-reading:'+settings['kind']+':'+key,
              'description':plain(document.meta('og:description') or document.meta('description')),'cover':cover,'authors':[],'year':'','rating':0,'language':'en',
              'categories':[settings['kind']],'nativeSource':{'source':source,'url':url,'key':key},'sourceBindings':[],
              'requiresMature':source=='toonily','readingFormat':'Vertical scroll','catalogComplete':False,'publicationStatus':'UNKNOWN'}
        item['destination']=destination(item);return item

    def search(self,query,source,allow_mature=False):
        if not self.enabled(source):return []
        if source=='toonily' and not allow_mature:return []
        if source=='mangadex' and not query.startswith('https://'):
            params=[('limit','24'),('includes[]','cover_art'),('includes[]','author'),('availableTranslatedLanguage[]','en'),
                    *[('contentRating[]',v) for v in self.mangadex_ratings(allow_mature)],
                    *([('title',query.strip()[:150]),('order[relevance]','desc')] if query.strip() else [('order[followedCount]','desc')])]
            rows=self.mangadex_api('/manga',params).get('data') or []
            allowed=self.mangadex_ratings(allow_mature)
            return [item for row in rows if isinstance(row,dict) and (row.get('attributes') or {}).get('contentRating') in allowed
                    if (item:=self.mangadex_item(row))]
        if query.startswith('https://'):
            selected,url=series_url(query)
            return [self.resolve(url,allow_mature)] if selected==source else []
        settings=SOURCES[source]
        slug=re.sub('[^a-z0-9]+','-',query.lower()).strip('-')
        if source=='toonily' and query.strip() and not slug:return []
        url=settings['base']+(('/en/search?'+urlencode({'keyword':query}) if query.strip() else '/en/ranking/trending') if source=='webtoon' else '/search/'+slug+'/' if slug else '/serie/')
        document=source_document(self.fetch(url,settings['hosts'],allow_mature=allow_mature));found=[];seen=set();terms=normalize(query).split()
        for node in document.nodes():
            if node.tag!='a' or not node.attrs.get('href'):continue
            try:selected,canonical=series_url(urljoin(settings['base'],node.attrs['href']))
            except ServiceError:continue
            if selected!=source or canonical in seen:continue
            # Limit selection to explicit search cards, not recommendation/footer links.
            if not (node.has('_card_item') or node.inside('c-tabs-item__content','post-title','page-item-detail','webtoon_list','challenge_lst')):continue
            title=plain(node.attrs.get('title') or next((n.text() for n in node.descendants() if n.has('subj') or n.has('title')),node.text()))
            words=normalize(title).split()
            if terms and not (all(t in words for t in terms[:-1]) and any(w.startswith(terms[-1]) for w in words)):continue
            seen.add(canonical)
            # Fetch title verification only when opening it; search remains bounded.
            key=series_key(source,canonical);kind=settings['kind']
            item={'provider':'native-reading','providerId':key,'kind':kind,'title':title[:300],'ref':'native-reading:'+kind+':'+key,'nativeSource':{'source':source,'url':canonical,'key':key},
                  'requiresMature':source=='toonily','authors':[],'sourceBindings':[],'categories':[kind],'description':'','cover':None,'language':'en','catalogComplete':False,'publicationStatus':'UNKNOWN','readingFormat':'Vertical scroll'}
            item['destination']=destination(item);found.append(item)
            if len(found)>=24:break
        return found

    def chapters(self,item,page=1,allow_mature=False):
        binding=item.get('nativeSource') or {};source,url=series_url(binding.get('url'))
        if not self.enabled(source) or binding.get('key')!=series_key(source,url):raise ServiceError('The native series binding is unavailable.')
        if source=='toonily' and not allow_mature:raise PermissionError()
        if type(page) is not int or not 1<=page<=1000:raise ValueError('Choose a source chapter page.')
        if source=='toonily' and page>1:return {'items':[],'hasMore':False}
        if source=='mangadex':
            identity=url.rsplit('/',1)[1];limit=100
            data=self.mangadex_api('/manga/'+identity+'/feed',[('translatedLanguage[]','en'),('limit',str(limit)),('offset',str((page-1)*limit)),
                ('order[volume]','asc'),('order[chapter]','asc'),('includeExternalUrl','0'),*[('contentRating[]',v) for v in self.mangadex_ratings(allow_mature)]])
            rows={}
            for row in data.get('data') or []:
                attributes=row.get('attributes') or {}
                number=attributes.get('chapter')
                # Oneshots without a number and externally hosted chapters are skipped, never guessed.
                if attributes.get('externalUrl') or not isinstance(number,str) or not re.fullmatch(r'\d{1,5}(?:\.\d{1,3})?',number) or not re.fullmatch(MANGADEX_ID,str(row.get('id',''))):continue
                if not attributes.get('pages'):continue
                link=SOURCES['mangadex']['base']+'/chapter/'+row['id'];number=float(number)
                # Several groups often translate one chapter; keep the first listing deterministically.
                rows.setdefault(number,{'id':hashlib.sha256(link.encode()).hexdigest()[:24],'number':number,'url':link,'source':'mangadex','series':url,
                                        'name':plain(attributes.get('title') or '')[:250] or 'Chapter '+format(number,'g')})
            total=data.get('total') if type(data.get('total')) is int else 0
            if not rows and page==1:raise ServiceError('MangaDex lists no English chapters hosted on MangaDex for this series.')
            return {'items':sorted(rows.values(),key=lambda r:r['number']),'hasMore':page*limit<total,'page':page}
        page_url=url+('&page='+str(page) if source=='webtoon' else '')
        document=source_document(self.fetch(page_url,SOURCES[source]['hosts'],allow_mature=allow_mature));rows={};has_more=False
        if source=='toonily' and not any(n.inside('wp-manga-chapter') for n in document.nodes()):
            document=source_document(self.fetch(url+'ajax/chapters/',SOURCES[source]['hosts'],allow_mature=allow_mature,post=True))
        if source=='webtoon':
            active_pages=set()
            for node in document.nodes():
                if not node.has('pg_page') or not (node.has('on') or node.has('current') or node.attrs.get('aria-current') in ('true','page')):continue
                values=parse_qs(urlsplit(urljoin(url,node.attrs.get('href',''))).query).get('page',[])
                value=values[0] if len(values)==1 else node.text()
                if re.fullmatch(r'[1-9]\d{0,3}',value):active_pages.add(int(value))
            if active_pages and active_pages!={page}:raise ServiceError('The source returned a different chapter-list page. Later chapters were not assumed complete.')
        for node in document.nodes():
            if node.tag!='a':continue
            link=urljoin(url,node.attrs.get('href',''))
            if source=='webtoon' and (node.has('pg_page') or node.has('pg_next') or 'next' in node.attrs.get('rel','').split()):
                if node.has('disabled') or node.attrs.get('aria-disabled')=='true':continue
                try:parent=series_url(link)
                except ServiceError:parent=None
                pages=parse_qs(urlsplit(link).query).get('page',[])
                if parent==(source,url) and len(pages)==1 and re.fullmatch(r'[1-9]\d{0,3}',pages[0]) and int(pages[0])>page:has_more=True
            if not (node.inside('_episodeItem','detail_list','wp-manga-chapter') or node.has('detail_list_link')):continue
            try:chapter=self.chapter_identity(source,url,link)
            except ServiceError:continue
            name=plain(node.text())[:250] or 'Chapter '+str(chapter['number'])
            previous=rows.get(chapter['number'])
            if previous and previous['id']!=chapter['id']:raise ServiceError('The source lists conflicting chapter identities at one number. No ambiguous chapter was selected.')
            rows.setdefault(chapter['number'],dict(chapter,name=name))
        if not rows:raise ServiceError('No public chapter list was verified. The source may require a reader login or an unsupported page layout.')
        if has_more and page>=1000:raise ServiceError('This series exceeds the native chapter-page limit and needs review.')
        return {'items':sorted(rows.values(),key=lambda r:r['number']),'hasMore':has_more,'page':page}

    @staticmethod
    def chapter_identity(source,series,link):
        settings=SOURCES[source]
        if not allowed_url(link,settings['hosts']):raise ServiceError('Invalid chapter origin.')
        if source=='mangadex':
            # MangaDex chapter numbers come from its API, not the address; callers verify them.
            if not isinstance(link,str) or not re.fullmatch(re.escape(settings['base'])+'/chapter/'+MANGADEX_ID,link):raise ServiceError('Invalid chapter identity.')
            return {'id':hashlib.sha256(link.encode()).hexdigest()[:24],'number':None,'url':link,'source':source,'series':series}
        parsed=urlsplit(link)
        if source=='webtoon':
            if series_url(link)!=(source,series) or not parsed.path.rstrip('/').endswith('/viewer'):raise ServiceError('Invalid chapter parent.')
            values=parse_qs(parsed.query).get('episode_no',[])
            if len(values)!=1 or not re.fullmatch(r'\d{1,6}',values[0]):raise ServiceError('Invalid episode identity.')
            number=int(values[0]);link=settings['base']+parsed.path+'?title_no='+parse_qs(urlsplit(series).query)['title_no'][0]+'&episode_no='+str(number)
        else:
            # Older publisher links are normalized just like their parent page.
            parsed=parsed._replace(path=re.sub(r'^/webtoon/','/serie/',parsed.path))
            prefix=urlsplit(series).path;match=re.fullmatch(re.escape(prefix)+r'chapter-(\d{1,6}(?:\.\d{1,3})?)/?',parsed.path)
            if not match:raise ServiceError('Invalid chapter parent.')
            number=float(match[1]);link=settings['base']+parsed.path.rstrip('/')+'/'
        return {'id':hashlib.sha256(link.encode()).hexdigest()[:24],'number':number,'url':link,'source':source,'series':series}

    def images(self,chapter,cancelled=None,*,allow_mature=False):
        if chapter['source']=='toonily' and not allow_mature:raise PermissionError()
        if chapter['source']=='mangadex':
            match=re.fullmatch(re.escape(SOURCES['mangadex']['base'])+'/chapter/('+MANGADEX_ID+')',chapter.get('url',''))
            if not match or chapter['id']!=hashlib.sha256(chapter['url'].encode()).hexdigest()[:24]:raise ServiceError('The chapter binding changed.')
            # Re-verify the chapter number and parent series before downloading anything.
            row=self.mangadex_api('/chapter/'+match[1],[('includes[]','manga')],cancelled=cancelled).get('data') or {}
            attributes=row.get('attributes') or {}
            parent=next((rel for rel in row.get('relationships',[]) if rel.get('type')=='manga'),{})
            if (row.get('id')!=match[1] or SOURCES['mangadex']['base']+'/title/'+str(parent.get('id'))!=chapter['series']
                    or attributes.get('externalUrl') or attributes.get('translatedLanguage')!='en'):
                raise ServiceError('The chapter binding or translation changed.')
            if (parent.get('attributes') or {}).get('contentRating') not in self.mangadex_ratings(allow_mature):
                raise PermissionError('This series is outside your reading content settings.')
            try:same=float(attributes.get('chapter'))==chapter['number']
            except (TypeError,ValueError):same=False
            if not same:raise ServiceError('The chapter number changed at the source.')
            server=self.mangadex_api('/at-home/server/'+match[1],[('forcePort443','true')],cancelled=cancelled)
            base,info=server.get('baseUrl'),server.get('chapter') or {}
            reduced=self.config.get('mangadex_data_saver') is True
            files=info.get('dataSaver' if reduced else 'data')
            path='data-saver' if reduced else 'data'
            expected=attributes.get('pages')
            if (type(expected) is not int or not 1<=expected<=300 or not isinstance(files,list)
                    or len(files)!=expected or not isinstance(base,str)
                    or not re.fullmatch(r'[0-9a-f]{32}',str(info.get('hash','')))):
                raise ServiceError('The publisher did not return every page at the selected MangaDex image quality.')
            images=[]
            for name in files:
                if not isinstance(name,str) or name in ('.','..') or not re.fullmatch(r'[\w.-]{1,200}',name):raise ServiceError('A chapter image name is invalid.')
                url=base.rstrip('/')+'/'+path+'/'+info['hash']+'/'+name
                if not allowed_url(url,SOURCES['mangadex']['images']):raise ServiceError('A chapter image uses an unsupported host. No partial chapter was published.')
                images.append(url)
            if len(set(images))!=expected:raise ServiceError('The publisher returned duplicate chapter pages.')
            return images
        canonical=self.chapter_identity(chapter['source'],chapter['series'],chapter['url'])
        if any(canonical[k]!=chapter[k] for k in ('id','number','source')):raise ServiceError('The chapter binding changed.')
        document=source_document(self.fetch(canonical['url'],SOURCES[chapter['source']]['hosts'],cancelled=cancelled,allow_mature=allow_mature),viewer=True)
        images=[]
        manga_images=any(n.tag=='img' and n.has('wp-manga-chapter-img') for n in document.nodes())
        for node in document.nodes():
            if node.tag!='img' or not node.inside('_imageList','viewer_lst','reading-content','page-break'):continue
            if chapter['source']=='toonily' and manga_images and not node.has('wp-manga-chapter-img'):continue
            url=urljoin(canonical['url'],(node.attrs.get('data-url') or node.attrs.get('data-src') or node.attrs.get('data-lazy-src') or node.attrs.get('src') or '').strip())
            if not allowed_url(url,SOURCES[chapter['source']]['images']):raise ServiceError('A chapter image uses an unsupported host. No partial chapter was published.')
            if url not in images:images.append(url)
        if not images or len(images)>300:raise ServiceError('A complete public chapter image list could not be verified.')
        return images
