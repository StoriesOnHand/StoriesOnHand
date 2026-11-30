"""Read-only Shelfmark extraction and append-only, owner-mapped reading history."""
from contextlib import closing
from pathlib import Path
from urllib.parse import urlsplit
import hashlib,json,re,sqlite3
from .history import timestamp

SCHEMA='''CREATE TABLE IF NOT EXISTS request_state(request_id INTEGER PRIMARY KEY REFERENCES request(id),state TEXT NOT NULL,origin TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS reading_history_import(
 source TEXT NOT NULL,source_id TEXT NOT NULL,request_id INTEGER REFERENCES request(id) ON DELETE SET NULL,
 status TEXT NOT NULL,delivery_state TEXT NOT NULL,created_at TEXT NOT NULL,updated_at TEXT NOT NULL,
 details TEXT NOT NULL,PRIMARY KEY(source,source_id));
 CREATE INDEX IF NOT EXISTS reading_history_request ON reading_history_import(request_id);'''
KINDS={'book','audiobook','manga','manhwa','comic','webtoon'}

def strings(value):
    if isinstance(value,str):return [value.strip()] if value.strip() else []
    if isinstance(value,list):return [v.strip() for v in value if isinstance(v,str) and v.strip()][:100]
    return []

def metadata(book,content_type):
    cached=book.get('catalog_metadata') or {};kind=book.get('reading_category') or ('audiobook' if content_type=='audiobook' else 'book')
    provider=book.get('provider');identity=str(book.get('provider_id') or '');title=book.get('title') or cached.get('title')
    if kind not in KINDS or provider not in ('openlibrary','hardcover','anilist','suwayomi','shelfmark') or not identity or not isinstance(title,str):raise ValueError('Unsupported reading identity')
    if provider=='openlibrary':
        identity=identity.removeprefix('/works/').removeprefix('/books/')
        if not re.fullmatch(r'OL\d+[WM]',identity):raise ValueError('Unsupported Open Library identity')
    elif provider!='shelfmark' and not identity.isdigit():raise ValueError('Unsupported reading identity')
    # Several volume requests share one series ID. Keep their volume in private
    # provenance, while presenting one series with its original canonical name.
    if kind in ('manga','manhwa','webtoon') and book.get('manga_volume'):
        title=re.sub(r'\s*[—–-]\s*Vol\.?\s*\d+\s*$','',title,flags=re.I)
    authors=strings(book.get('authors') or cached.get('authors') or book.get('author'))
    subjects=strings(cached.get('genres') or cached.get('subjects') or book.get('genres'))
    cover=book.get('cover_url') or cached.get('cover_url');parsed=urlsplit(cover) if isinstance(cover,str) else None
    if not parsed or parsed.scheme!='https' or parsed.username or parsed.query or parsed.hostname not in ('covers.openlibrary.org','cdn.hardcover.app','images.hardcover.app','assets.hardcover.app','s4.anilist.co'):cover=None
    isbn=[str(v).replace('-','') for v in (book.get('isbn_10'),book.get('isbn_13'),cached.get('isbn_10'),cached.get('isbn_13')) if v]
    item={'provider':provider,'providerId':identity,'kind':kind,'ref':f'{provider}:{kind}:{identity}','title':title[:500],
          'authors':authors,'subjects':subjects,'genreIds':[],'cover':cover,'description':str(book.get('description') or cached.get('description') or '')[:15000],
          'isbn':list(dict.fromkeys(v for v in isbn if re.fullmatch(r'[0-9Xx]{10}|[0-9]{13}',v))),
          'year':str(book.get('publish_year') or cached.get('publish_year') or ''),'language':book.get('language') or cached.get('language') or '',
          'categories':[kind],'rating':0}
    item['destination']={'book':'Books','audiobook':'Audiobooks','manga':'Manga','manhwa':'Manhwa','comic':'Comics','webtoon':'Webtoons'}[kind];return item

def extract(database,instance,include_direct=False):
    """Keep public book facts, source IDs and dates; never accounts/secrets/paths."""
    source='shelfmark:'+hashlib.sha256(str(instance).encode()).hexdigest();rows=[]
    with closing(sqlite3.connect(Path(database).resolve().as_uri()+'?mode=ro',uri=True)) as db:
        db.row_factory=sqlite3.Row
        for row in db.execute('SELECT id,user_id,status,delivery_state,content_type,book_data,created_at,reviewed_at,delivery_updated_at FROM download_requests ORDER BY created_at,id'):
            book=json.loads(row['book_data']);item=metadata(book,row['content_type'])
            rows.append({'id':'request:'+str(row['id']),'userId':row['user_id'],'status':row['status'],'deliveryState':row['delivery_state'],
                         'createdAt':timestamp(row['created_at']),'updatedAt':timestamp(row['delivery_updated_at'] or row['reviewed_at'] or row['created_at']),
                         'item':item,'details':{k:book[k] for k in ('manga_volume','requested_volume','manga_collection_parent','series_position','series_name') if k in book}})
        if include_direct:
            for row in db.execute('SELECT id,user_id,request_id,title,author,content_type,final_status,queued_at,terminal_at FROM download_history WHERE request_id IS NULL ORDER BY queued_at,id'):
                book={'provider':'shelfmark','provider_id':'download-'+str(row['id']),'title':row['title'],'author':row['author']}
                rows.append({'id':'download:'+str(row['id']),'userId':row['user_id'],'status':'download-history','deliveryState':row['final_status'],
                             'createdAt':timestamp(row['queued_at']),'updatedAt':timestamp(row['terminal_at'] or row['queued_at']),
                             'item':metadata(book,row['content_type']),'details':{}})
    return {'source':source,'rows':rows}

def import_record(library,source,row,owner):
    db=library.db;item=row['item'];created=timestamp(row['createdAt']);updated=timestamp(row['updatedAt'])
    if not source.startswith('shelfmark:') or item.get('kind') not in KINDS or not isinstance(row['status'],str):raise ValueError('Invalid reading history')
    if not db.execute('SELECT 1 FROM gather_user WHERE id=? AND merged_into IS NULL',(owner,)).fetchone():raise ValueError('Review the account mapping')
    if db.execute('SELECT 1 FROM reading_history_import WHERE source=? AND source_id=?',(source,str(row['id']))).fetchone():return {'imported':False,'newRequest':False}
    # Direct-download history can deduplicate against an exact existing title and
    # author via normal catalog logic, but never sends a request to a provider.
    exact=db.execute('SELECT id FROM catalog WHERE kind=? AND provider=? AND provider_id=?',(item['kind'],item['provider'],item['providerId'])).fetchone()
    if not exact and item['provider'] in ('shelfmark','openlibrary','hardcover'):
        from .acquisition import normalize
        authors={normalize(a) for a in item.get('authors',[]) if normalize(a)}
        candidates=[]
        for stored in db.execute('SELECT * FROM catalog WHERE kind=?',(item['kind'],)):
            previous=json.loads(stored['metadata'])
            same_isbn=set(item.get('isbn',[])).intersection(previous.get('isbn',[]))
            same_work=normalize(stored['title'])==normalize(item['title']) and authors and authors=={normalize(a) for a in previous.get('authors',[])}
            if same_isbn or same_work:candidates.append(stored['id'])
        if len(candidates)==1:exact=(candidates[0],)
    identity=exact[0] if exact else library.catalog(kind=item['kind'],provider=item['provider'],provider_id=item['providerId'],title=item['title'],metadata=item,commit=False)
    existing=db.execute('SELECT id FROM request WHERE owner_id=? AND catalog_id=?',(owner,identity)).fetchone()
    if existing:request_id=existing[0]
    else:
        request_id=db.execute('INSERT INTO request(owner_id,catalog_id,created_at) VALUES(?,?,?)',(owner,identity,created)).lastrowid
        db.execute("INSERT INTO request_state VALUES(?,'imported','shelfmark-history')",(request_id,))
    if existing and db.execute("SELECT 1 FROM request_state WHERE request_id=? AND origin='shelfmark-history'",(request_id,)).fetchone():
        db.execute('UPDATE request SET created_at=min(created_at,?) WHERE id=?',(created,request_id))
    db.execute('INSERT INTO reading_history_import VALUES(?,?,?,?,?,?,?,?)',(source,str(row['id']),request_id,row['status'],row['deliveryState'],created,updated,json.dumps(dict(row.get('details',{}),sourceRef=item['ref']))))
    return {'imported':True,'newRequest':not bool(existing)}

def summary(db,request_id,item,inventory):
    rows=db.execute('SELECT status,delivery_state FROM reading_history_import WHERE request_id=?',(request_id,)).fetchall()
    if not rows:return None
    paths=inventory.matches(item) if inventory else [];illustrated=item['kind'] in ('manga','manhwa','webtoon')
    # A chapter or volume existing never proves an entire series is complete.
    state='partial' if paths and illustrated else 'available' if paths else 'imported'
    message='Partly in your library' if state=='partial' else 'In your library' if state=='available' else 'No new download started'
    return {'state':state,'message':message+' · imported from Shelfmark','ready':int(bool(paths)),'total':0 if illustrated else 1,
            'progress':100 if state=='available' else 0,'importedHistory':True}
