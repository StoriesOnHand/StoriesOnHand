"""Search public-domain/open-license catalogs, never commercial streaming lists."""
from urllib.parse import urlsplit,urljoin,quote
from html.parser import HTMLParser
import re,time
import requests
from defusedxml import ElementTree as ET
from defusedxml.common import DefusedXmlException
from storiesonhand_core.free_sources import catalog as featured
from .catalog import CatalogUnavailable,plain

STANDARD='https://standardebooks.org'
ARCHIVE='https://archive.org'
GUTENDEX='https://gutendex.com'
GUTENBERG='https://www.gutenberg.org'
GUTENBERG_MIRROR='https://gutenberg.pglaf.org'
CC='https://creativecommons.org/'
LICENSES={
    'publicdomain/mark/1.0':'Public Domain Mark',
    'publicdomain/zero/1.0':'CC0 public-domain dedication',
    'licenses/publicdomain':'Public-domain dedication',
    **{'licenses/'+kind+'/'+version:label+' '+version for kind,label in [('by','CC BY'),('by-sa','CC BY-SA')] for version in ('3.0','4.0')},
}


def public_license(value):
    values=value if isinstance(value,list) else [value]
    for text in values:
        if not isinstance(text,str):continue
        try:
            parsed=urlsplit(text)
            if parsed.scheme not in ('http','https') or parsed.hostname!='creativecommons.org' or parsed.username or parsed.password or parsed.port not in (None,80,443) or parsed.query or parsed.fragment:continue
        except ValueError:continue
        key=parsed.path.strip('/')
        if key in LICENSES:return {'url':CC+key+'/','label':LICENSES[key]}
    return None


def fetch(url,params=None,xml=False,text=False):
    stamp=time.monotonic();content=bytearray()
    try:
        with requests.get(url,params=params,timeout=(3,6),stream=True,allow_redirects=False,headers={'User-Agent':'Stories on Hand/0.1 public-catalog browser'}) as response:
            if response.status_code!=200:raise CatalogUnavailable()
            for chunk in response.iter_content(65536):
                content.extend(chunk)
                if len(content)>4_000_000 or time.monotonic()-stamp>9:raise CatalogUnavailable()
        return ET.fromstring(content) if xml else content.decode('utf-8',errors='replace') if text else __import__('json').loads(content)
    except (requests.RequestException,ValueError,ET.ParseError,DefusedXmlException):raise CatalogUnavailable() from None


def standard_books(root):
    rows=[]
    for node in root.iter():
        if node.get('typeof')!='schema:Book':continue
        path=node.get('about','')
        if not re.fullmatch(r'/ebooks/[a-z0-9_-]+(?:/[a-z0-9_-]+){1,6}',path):continue
        author_nodes=[n for n in node.iter() if n.get('property')=='schema:author']
        authors=[plain(''.join(n.itertext())).strip() for n in author_nodes]
        title_node=next((n for n in node.iter() if n.get('property')=='schema:name' and not any(n in list(a.iter()) for a in author_nodes)),None)
        if title_node is None:continue
        title=plain(''.join(title_node.itertext()));image=next((n.get('src') for n in node.iter() if n.tag.endswith('img') and n.get('property')=='schema:image'),None)
        cover=urljoin(STANDARD,image) if isinstance(image,str) and re.fullmatch(r'/images/covers/[a-z0-9_/-]+/[a-f0-9]{40}/cover(?:@2x)?\.jpg',image) else None
        identity='standard:'+path.removeprefix('/ebooks/')
        rows.append({'id':identity,'provider':'free-source','providerId':identity,'ref':'free-source:book:'+identity,
                     'kind':'book','title':title,'authors':authors,'year':'','language':'en','cover':cover,
                     'source':'Standard Ebooks','sourceUrl':STANDARD+path,'rightsUrl':STANDARD+'/uncopyright',
                     'rightsLabel':'Public domain in the United States','rightsRegion':'US','format':'EPUB',
                     'description':'','attribution':'; '.join(authors)+'; ebook edition by Standard Ebooks','actionLabel':'Read ebook'})
    return rows


def gutenberg_format(book):
    """Accept only a catalog-declared EPUB belonging to this Gutenberg ID.

    The main website is a human-facing link, never a transfer destination. Its
    format declaration is corroborated against the mirror directory at resolve.
    """
    identity=book.get('id');formats=book.get('formats')
    if type(identity) is not int or not 1<=identity<=9_999_999_999 or not isinstance(formats,dict):return False
    value=formats.get('application/epub+zip')
    if not isinstance(value,str) or len(value)>1000 or any(ord(c)<33 or ord(c)==127 for c in value):return False
    try:
        parsed=urlsplit(value)
        if parsed.scheme!='https' or parsed.hostname not in ('www.gutenberg.org','gutenberg.org') or parsed.port not in (None,443) or parsed.username or parsed.password or parsed.query or parsed.fragment:return False
    except ValueError:return False
    number=str(identity)
    return bool(re.fullmatch(r'/ebooks/'+number+r'\.epub(?:3)?\.(?:images|noimages)',parsed.path)
                or re.fullmatch(r'/cache/(?:epub|generated)/'+number+r'/pg'+number+r'(?:-images(?:-3)?|-noimages)?\.epub',parsed.path))


def gutenberg_book(book,preferred_language=None):
    if not isinstance(book,dict):return None
    identity=book.get('id');title=book.get('title')
    if type(identity) is not int or not 1<=identity<=9_999_999_999 or book.get('copyright') is not False or book.get('media_type')!='Text' or not isinstance(title,str) or not title.strip():return None
    languages=list(dict.fromkeys(value for value in book.get('languages',[]) if isinstance(value,str) and re.fullmatch('[a-z]{2}',value))) if isinstance(book.get('languages'),list) else []
    language=preferred_language if preferred_language in languages else languages[0] if len(languages)==1 else None
    authors=[plain(a['name']) for a in book.get('authors',[])[:10] if isinstance(a,dict) and isinstance(a.get('name'),str) and a['name'].strip()] if isinstance(book.get('authors'),list) else []
    summaries=[plain(value) for value in book.get('summaries',[])[:1] if isinstance(value,str)] if isinstance(book.get('summaries'),list) else []
    key='gutenberg:'+str(identity)
    return {'id':key,'kind':'book','provider':'free-source','providerId':key,'ref':'free-source:book:'+key,
            'title':plain(title)[:500],'authors':authors,'year':'','language':language,'languages':languages,'cover':None,
            'description':' '.join(summaries)[:3000],'source':'Project Gutenberg',
            'sourceUrl':GUTENBERG+'/ebooks/'+str(identity),'rightsUrl':GUTENBERG+'/policy/permission.html',
            'rightsLabel':'Cataloged as public domain in the United States','rightsRegion':'US',
            'format':'EPUB','attribution':'Project Gutenberg; catalog metadata via Gutendex. The original ebook and its included license are preserved.',
            'actionLabel':'Read ebook','importSupported':bool(len(languages)==1 and language and gutenberg_format(book))}


class MirrorLinks(HTMLParser):
    def __init__(self,html):
        super().__init__(convert_charrefs=True);self.links=[];self.feed(html)
    def handle_starttag(self,tag,attrs):
        if tag=='a':
            value=dict(attrs).get('href')
            if isinstance(value,str) and len(self.links)<1000:self.links.append(value)


def gutenberg_mirror_file(identity,html):
    """Choose an explicitly listed original EPUB; never probe guessed files."""
    number=str(identity);directory='/cache/epub/'+number+'/'
    candidates=[]
    for value in MirrorLinks(html).links:
        if len(value)>1000 or any(ord(c)<33 or ord(c)==127 for c in value):continue
        try:
            parsed=urlsplit(urljoin(GUTENBERG_MIRROR+directory,value))
            if parsed.scheme!='https' or parsed.hostname!='gutenberg.pglaf.org' or parsed.port not in (None,443) or parsed.username or parsed.password or parsed.query or parsed.fragment:continue
        except ValueError:continue
        match=re.fullmatch(re.escape(directory)+'pg'+number+r'(-images-3|-images|-noimages)?\.epub',parsed.path)
        if match:candidates.append(({'-images-3':0,'-images':1,None:2,'-noimages':3}[match[1]],GUTENBERG_MIRROR+parsed.path))
    if not candidates:raise ValueError('The Gutenberg mirror does not list a supported EPUB for this edition. Open its publisher page or try again later.')
    return min(candidates)[1]


class FreeCatalog:
    def __init__(self,catalog):self.catalog=catalog

    def browse(self,source='standard',query='',page=1,language='en'):
        if source not in ('standard','gutenberg','archive','featured'):raise ValueError('Choose a free book or film catalog.')
        if not isinstance(query,str) or len(query)>150 or any(c in query for c in '\0\r\n'):raise ValueError('Keep your search under 150 characters.')
        if type(page) is not int or not 1<=page<=500:raise ValueError('Choose a catalog page from 1 to 500.')
        if not isinstance(language,str) or not re.fullmatch('[a-z]{2}',language):raise ValueError('Choose a two-letter book language.')
        def load():
            if source=='featured':return {'items':featured(query),'hasMore':False,'total':None,'source':'Featured publishers'}
            if source=='standard':
                root=fetch(STANDARD+'/ebooks',{'query':query,'page':page},xml=True)
                rows=standard_books(root)
                more=any(n.tag.endswith('a') and n.get('rel')=='next' for n in root.iter())
                return {'items':rows,'hasMore':more,'total':None,'source':'Standard Ebooks'}
            if source=='gutenberg':return self.gutenberg(query,page,language)
            return self.films(query,page)
        data=self.catalog.cached(('free-catalog-v1',source,query,page,language),load,ttl=900)
        return dict(data,page=page,sourceId=source,advertising=False,subscriptionRequired=False,automaticImports=False,
                    rightsNote='Check the source’s rights statement for your country. Open licenses can require attribution; streaming access alone is never treated as download permission.')

    def gutenberg(self,query,page,language):
        data=fetch(GUTENDEX+'/books/',{'search':query,'page':page,'languages':language,'copyright':'false','mime_type':'application/epub'})
        rows=[]
        for book in data.get('results',[])[:32]:
            item=gutenberg_book(book,language)
            if item:rows.append(item)
        return {'items':rows,'hasMore':bool(data.get('next')),'total':data.get('count'),'source':'Project Gutenberg · metadata via Gutendex'}

    def resolve(self,identity):
        """Re-resolve download permission and location from a fixed publisher.

        Caller supplied URLs, filenames and rights assertions are never trusted.
        The returned transfer manifest is private to the acquisition worker.
        """
        if not isinstance(identity,str) or len(identity)>250:raise ValueError('Choose a free catalog title.')
        if identity.startswith('gutenberg:'):
            number=identity.removeprefix('gutenberg:')
            if not re.fullmatch(r'[1-9]\d{0,9}',number):raise ValueError('Choose a cataloged Gutenberg ebook.')
            book=fetch(GUTENDEX+'/books/'+number+'/');item=gutenberg_book(book)
            if not item or item['id']!=identity or not item['importSupported']:
                raise ValueError('This Gutenberg record does not verify a public-domain text, language and supported EPUB. Open its publisher page for available options.')
            listing=fetch(GUTENBERG_MIRROR+'/cache/epub/'+number+'/',text=True)
            url=gutenberg_mirror_file(int(number),listing)
            return item,{'url':url,'maximum':64*1024**2,'extension':'.epub','hosts':['gutenberg.pglaf.org']}
        if identity.startswith('standard:'):
            slug=identity.removeprefix('standard:')
            if not re.fullmatch('[a-z0-9_-]+(?:/[a-z0-9_-]+){1,6}',slug):raise ValueError('Choose a cataloged ebook.')
            path='/ebooks/'+slug;root=fetch(STANDARD+path,xml=True)
            rows=[r for r in standard_books(root) if r['id']==identity]
            if len(rows)!=1:raise CatalogUnavailable()
            links={n.get('href') for n in root.iter() if n.tag.endswith('a') and isinstance(n.get('href'),str)
                   and n.get('href').startswith(path+'/downloads/') and n.get('href').endswith('.epub')
                   and not n.get('href').endswith(('.kepub.epub','_advanced.epub'))}
            links={p for p in links if re.fullmatch(re.escape(path)+r'/downloads/[a-z0-9_-]+\.epub',p)}
            if len(links)!=1:raise CatalogUnavailable()
            return rows[0],{'url':STANDARD+next(iter(links)),'maximum':64*1024**2,'extension':'.epub','hosts':['standardebooks.org']}
        if identity.startswith('archive:'):
            code=identity.removeprefix('archive:')
            if not re.fullmatch('[A-Za-z0-9][A-Za-z0-9_.-]{0,99}',code):raise ValueError('Choose a cataloged film.')
            data=fetch(ARCHIVE+'/metadata/'+code);metadata=data.get('metadata',{});rights=public_license(metadata.get('licenseurl'))
            collections=metadata.get('collection',[]);collections=collections if isinstance(collections,list) else [collections]
            restricted=metadata.get('access-restricted-item')
            if data.get('is_dark') or metadata.get('mediatype')!='movies' or restricted not in (None,False,'false','0') or not rights or not {'feature_films','prelinger'}.intersection(collections):
                raise ValueError('This film has no supported, unrestricted open-license download.')
            candidates=[]
            for file in data.get('files',[])[:2000]:
                name=file.get('name','');size=file.get('size','')
                if not isinstance(name,str) or '/' in name or '\\' in name or not name.lower().endswith('.mp4') or len(name)>200 or any(c in name for c in '\0\r\n'):continue
                if not str(size).isdigit() or not 100<int(size)<=4*1024**3 or file.get('private') in ('true',True):continue
                if file.get('format') not in ('MPEG4','h.264','h.264 IA','512Kb MPEG4'):continue
                candidates.append(file)
            if not candidates:raise ValueError('No supported free MP4 download is available for this film.')
            # Prefer a named MP4 original over an identical browser derivative.
            file=min(candidates,key=lambda f:(f.get('format')!='MPEG4',int(f['size'])))
            creators=metadata.get('creator') or [];creators=creators if isinstance(creators,list) else [creators]
            item={'id':identity,'kind':'movie','provider':'free-source','providerId':identity,'ref':'free-source:movie:'+identity,
                  'title':plain(metadata.get('title','')),'authors':[plain(a) for a in creators[:10] if isinstance(a,str)],'year':str(metadata.get('year') or '')[:4],
                  'cover':ARCHIVE+'/services/img/'+code,'source':'Internet Archive','sourceUrl':ARCHIVE+'/details/'+code,
                  'description':plain(metadata.get('description','') if isinstance(metadata.get('description'),str) else '')[:3000],
                  'rightsUrl':rights['url'],'rightsLabel':rights['label']+' · source declaration','rightsRegion':'Check your country',
                  'attribution':'; '.join(str(a) for a in creators[:10])+' · Internet Archive','format':'MP4'}
            from storiesonhand_core.languages import language
            raw_language=metadata.get('language');raw_language=raw_language[0] if isinstance(raw_language,list) and raw_language else raw_language
            item['language']=language(raw_language) if isinstance(raw_language,str) else None
            checksum=file.get('sha1')
            return item,{'url':ARCHIVE+'/download/'+code+'/'+quote(file['name'],safe=''),'maximum':int(file['size']),
                         'expectedSize':int(file['size']),'sha1':checksum if isinstance(checksum,str) and re.fullmatch('[a-f0-9]{40}',checksum) else None,
                         'extension':'.mp4','hosts':['archive.org','*.archive.org']}
        raise ValueError('Automatic import is supported for verified Standard Ebooks, Gutenberg mirror editions and openly licensed Archive films. Other titles open at their publisher.')

    def films(self,query,page):
        # Literal token terms cannot inject new Archive search clauses. Restrict
        # to film collections and explicitly marked public-domain/open licenses.
        terms=re.findall(r'[^\W_]+',query,flags=re.UNICODE)[:20]
        license_query=' OR '.join('licenseurl:"'+scheme+'://creativecommons.org/'+key+'/"' for scheme in ('http','https') for key in LICENSES)
        search='mediatype:movies AND (collection:feature_films OR collection:prelinger) AND ('+license_query+')'
        if terms:search+=' AND ('+' AND '.join('"'+term+'"' for term in terms)+')'
        data=fetch(ARCHIVE+'/advancedsearch.php',{'q':search,'output':'json','page':page,'rows':24,
                    'fl[]':['identifier','title','creator','year','licenseurl','description'],'sort[]':'downloads desc'})
        response=data.get('response',{});rows=[]
        for film in response.get('docs',[])[:24]:
            identity=film.get('identifier','');rights=public_license(film.get('licenseurl'))
            if not isinstance(identity,str) or not re.fullmatch('[A-Za-z0-9][A-Za-z0-9_.-]{0,99}',identity) or not rights:continue
            authors=film.get('creator') or [];authors=authors if isinstance(authors,list) else [authors]
            key='archive:'+identity
            rows.append({'id':key,'kind':'movie','provider':'free-source','providerId':key,'ref':'free-source:movie:'+key,
                         'title':plain(film.get('title','')),'authors':[plain(a) for a in authors[:10] if isinstance(a,str)],'year':str(film.get('year') or '')[:4],
                         'language':None,'cover':ARCHIVE+'/services/img/'+identity,'description':plain(film.get('description','') if isinstance(film.get('description'),str) else '')[:3000],
                         'source':'Internet Archive','sourceUrl':ARCHIVE+'/details/'+identity,'rightsUrl':rights['url'],
                         'rightsLabel':rights['label']+' · source declaration','rightsRegion':'Check your country',
                         'format':'Openly licensed or public-domain film','attribution':'; '.join(str(a) for a in authors[:10])+' · Internet Archive',
                         'actionLabel':'Watch or download'})
        count=response.get('numFound',0)
        return {'items':rows,'hasMore':type(count) is int and page*24<count,'total':count,'source':'Internet Archive · open film collections'}
