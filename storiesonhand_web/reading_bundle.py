"""Reviewed, additive reader migration with exact EPUB matching for positions."""
from datetime import datetime, timezone
from hashlib import sha256
import json
import os
import posixpath
import re
import threading

from flask import Blueprint, jsonify, request
from itsdangerous import BadData, URLSafeTimedSerializer

from storiesonhand_core.book_annotations import text as note_text
from storiesonhand_core.privileges import active
from . import book_reader
from .reading_shelves import LIMIT as SHELF_LIMIT, VisibleTitles, valid_ref
from .reading_transfer import HEX, MAX_TRANSFER_FILE, edition_digest


FORMAT = 'storiesonhand-epub-library-v1'
NOTEBOOK = 'grimmory-notebook-markdown-v1'
GRIMMORY = 'grimmory-epub-details-v1'
MAX_BYTES = 192 * 1024
BATCH_BYTES = 512 * 1024
BATCH_ITEMS = 8
MARKDOWN_BYTES = 32 * 1024
CFI_SPINE = re.compile(r'/6/([1-9][0-9]{0,4})(?:\[([\w.:-]{1,128})\])?',re.ASCII)


def validate_position(value):
    if (not isinstance(value, dict) or set(value) != {'chapter','offset'}
            or type(value['chapter']) is not int or not 0 <= value['chapter'] < book_reader.MAX_SPINE
            or type(value['offset']) is not int or not 0 <= value['offset'] <= 10000):
        raise ValueError('The file contains an invalid reading location.')
    return value


def markdown_text(value):
    if not isinstance(value,str) or '\0' in value or not value.strip():
        raise ValueError('Choose a non-empty Grimmory Notebook export.')
    note=value.replace('\r\n','\n').replace('\r','\n').strip()
    if len(note.encode('utf-8'))>MARKDOWN_BYTES:
        raise ValueError('Filter the Grimmory Notebook export to one book under 32 KB.')
    return note


def shelf_names(values):
    if (not isinstance(values,list) or len(values)>32
            or any(not isinstance(n,str) or not 1<=len(n.strip())<=64 or not n.isprintable() for n in values)):
        raise ValueError('The file contains an invalid shelf name.')
    return list({n.strip().casefold():n.strip() for n in reversed(values)}.values())


def document(value):
    if not isinstance(value,dict):
        raise ValueError('Choose a supported EPUB transfer file.')
    if value.get('format') == NOTEBOOK and set(value)=={'format','markdown'}:
        return {'format':NOTEBOOK,'markdown':markdown_text(value['markdown'])}
    if value.get('format') == GRIMMORY and set(value)-{'cfi'}=={'format','sha256','href','shelves'}:
        sha,href=value['sha256'],value['href']
        cfi=value.get('cfi','')
        if (not isinstance(sha,str) or not HEX.fullmatch(sha) or not isinstance(href,str)
                or len(href)>1024 or (href and not href.isprintable())
                or not isinstance(cfi,str) or len(cfi)>144 or (cfi and not CFI_SPINE.fullmatch(cfi))):
            raise ValueError('Choose the original EPUB and a valid Grimmory reading location.')
        names=shelf_names(value['shelves'])
        if not href and not cfi and not names:
            raise ValueError('This book has no named shelves or supported EPUB section to import.')
        return {'format':GRIMMORY,'sha256':sha,'href':href,'cfi':cfi,'shelves':names}
    if (set(value)-{'notebooks','bookTitle','bookRef'}!={'format','sha256','position','annotations','shelves'} or value.get('format')!=FORMAT
            or not isinstance(value['sha256'],str) or not HEX.fullmatch(value['sha256'])):
        raise ValueError('Choose a Stories on Hand EPUB data file or a Grimmory Notebook export.')
    position=None if value['position'] is None else validate_position(value['position'])
    entries=value['annotations']
    if not isinstance(entries,list) or len(entries)>300:
        raise ValueError('An EPUB data file can contain up to 300 annotations.')
    annotations={}
    for entry in entries:
        if not isinstance(entry,dict) or set(entry)!={'kind','chapter','offset','text'}:
            raise ValueError('The file contains an invalid annotation.')
        kind,chapter,offset,note=(entry[key] for key in ('kind','chapter','offset','text'))
        validate_position({'chapter':chapter,'offset':offset})
        if kind=='note':
            note=note_text(note)
            note.encode('utf-8')  # Reject invalid Unicode before storing or signing.
        elif kind!='bookmark' or note!='':
            raise ValueError('The file contains an invalid bookmark.')
        annotations[(kind,chapter,offset,note)]={'kind':kind,'chapter':chapter,'offset':offset,'text':note}
    names=shelf_names(value['shelves'])
    originals=value.get('notebooks',[])
    if not isinstance(originals,list) or len(originals)>10:
        raise ValueError('An EPUB data file can contain up to ten imported notebooks.')
    notebooks=list(dict.fromkeys(markdown_text(note) for note in originals))
    if not position and not annotations and not names and not notebooks:
        raise ValueError('The EPUB data file contains no reading data.')
    return {'format':FORMAT,'sha256':value['sha256'],'position':position,
            'annotations':list(annotations.values()),'shelves':names,'notebooks':notebooks}


def fingerprint(value):
    return sha256(json.dumps(value,sort_keys=True,ensure_ascii=True,separators=(',',':')).encode('ascii')).hexdigest()


def grimmory_section(archive,href,cfi):
    if not href and not cfi:return None
    sections=book_reader.spine(archive)
    root=book_reader.xml(archive,'META-INF/container.xml').find('.//{*}rootfile')
    package=book_reader.member_path(root.get('full-path',''))
    paths=set()
    if href:
        for parent in ('',posixpath.dirname(package)):
            try:paths.add(book_reader.member_path(href,parent))
            except ValueError:pass
        if not paths:return None
    if cfi:
        step=CFI_SPINE.fullmatch(cfi)
        number=int(step[1])
        opf=book_reader.xml(archive,package)
        spine=opf.find('./{*}spine')
        refs=spine.findall('./{*}itemref')
        if number%2 or len(opf)<3 or opf[2] is not spine or number//2>len(refs):
            return None
        ref=refs[number//2-1]
        identifier=ref.get('idref')
        if ref.get('linear')=='no' or (step[2] and step[2] not in (ref.get('id'),identifier)):
            return None
        manifest=opf.find('./{*}manifest')
        parts=[item for item in manifest if item.get('id')==identifier] if manifest is not None else []
        if len(parts)!=1:
            return None
        try:cfi_path=book_reader.member_path(parts[0].get('href',''),posixpath.dirname(package))
        except ValueError:return None
        if paths and cfi_path not in paths:
            return None
        paths={cfi_path}
    matches=[index for index,path in enumerate(sections) if path in paths]
    return matches[0] if len(matches)==1 else None


def notebook_changes(db,scope,notes,apply):
    known={row[0] for row in db.execute('SELECT digest FROM imported_reader_notebook WHERE owner_id=? AND catalog_id=? AND edition=?',scope)}
    additions=[(key,note) for note in notes if (key:=fingerprint({'format':NOTEBOOK,'markdown':note})) not in known]
    if len(known)+len(additions)>10:raise ValueError('This edition would exceed ten imported notebooks.')
    if apply:
        db.executemany('''INSERT INTO imported_reader_notebook(owner_id,catalog_id,edition,digest,markdown)
            VALUES(?,?,?,?,?)''',((*scope,key,note) for key,note in additions))
    return len(additions)


def native_changes(db, scope, data, *, apply=False):
    owner, identity, _=scope
    current=db.execute('SELECT chapter,offset FROM book_position WHERE owner_id=? AND catalog_id=? AND edition=?',scope).fetchone()
    existing=[tuple(row) for row in db.execute('SELECT kind,chapter,offset,text FROM book_annotation WHERE owner_id=? AND catalog_id=? AND edition=?',scope)]
    known=set(existing)
    incoming=[tuple(row[key] for key in ('kind','chapter','offset','text')) for row in data['annotations']]
    additions=[row for row in incoming if row not in known]
    if len(existing)+len(additions)>300:
        raise ValueError('These annotations would exceed the 300-item edition limit.')
    shelves={row[1].casefold():row[0] for row in db.execute('SELECT id,name FROM reading_shelf WHERE owner_id=?',(owner,))}
    destinations=[]
    if data['shelves']:
        row=db.execute('SELECT * FROM catalog WHERE id=?',(identity,)).fetchone()
        if not VisibleTitles(db,owner).describe(row):
            raise PermissionError('This title cannot be added to reading shelves.')
        for name in data['shelves']:
            shelf=shelves.get(name.casefold())
            if shelf:
                if db.execute('SELECT 1 FROM reading_shelf_title WHERE shelf_id=? AND catalog_id=?',(shelf,identity)).fetchone():
                    continue
                if db.execute('SELECT count(*) FROM reading_shelf_title WHERE shelf_id=?',(shelf,)).fetchone()[0]>=SHELF_LIMIT:
                    raise ValueError('An imported shelf is already full.')
            destinations.append((shelf,name))
    if len(shelves)+sum(shelf is None for shelf,_ in destinations)>32:
        raise ValueError('These shelves would exceed the 32-shelf account limit.')
    position_saved=bool(data['position'] and current is None)
    if apply:
        if position_saved:
            db.execute('INSERT INTO book_position VALUES(?,?,?,?,?)',(*scope,data['position']['chapter'],data['position']['offset']))
        stamp=datetime.now(timezone.utc).isoformat()
        db.executemany('''INSERT INTO book_annotation(owner_id,catalog_id,edition,kind,chapter,offset,text,created_at,updated_at)
                       VALUES(?,?,?,?,?,?,?,?,?)''',[(*scope,*row,stamp,stamp) for row in additions])
        for shelf,name in destinations:
            if shelf is None:
                shelf=db.execute('INSERT INTO reading_shelf(owner_id,name) VALUES(?,?)',(owner,name)).lastrowid
            db.execute('INSERT INTO reading_shelf_title VALUES(?,?)',(shelf,identity))
    return dict(positionSaved=position_saved,positionKept=bool(data['position'] and current is not None),
                annotationsAdded=len(additions),shelvesAdded=len(destinations),
                notebooksAdded=notebook_changes(db,scope,data['notebooks'],apply))


def register(app,config,inventory,db,account,authenticated,catalog_item):
    routes=Blueprint('reading_bundle',__name__)
    sign=URLSafeTimedSerializer(app.secret_key,salt='reader-edition-bundle-v1')

    def target(identity,edition):
        principal=account();item=catalog_item(identity)
        location=book_reader.candidates(config,inventory,db(),identity,item,principal).get(edition) if HEX.fullmatch(edition) else None
        if location is None:
            raise PermissionError('This EPUB is not available for your account.')
        return principal,item,location

    def changes(connection,scope,data,*,apply=False,section=None):
        if data['format']==GRIMMORY:
            position={'chapter':section,'offset':0} if section is not None else None
            return dict(position=position,**native_changes(connection,scope,
                dict(position=position,shelves=data['shelves'],annotations=[],notebooks=[]),apply=apply))
        if data['format']==NOTEBOOK:
            return dict(notebooksAdded=notebook_changes(connection,scope,[data['markdown']],apply))
        return native_changes(connection,scope,data,apply=apply)

    def verified_preview(scope,data,token):
        if not isinstance(token,str) or len(token)>2048:
            raise ValueError('Preview the reading data first.')
        try:review=sign.loads(token,max_age=600)
        except BadData:raise ValueError('The preview expired. Preview your file again.') from None
        if review[:3]!=list(scope):
            raise PermissionError('The preview belongs to a different account or edition.')
        if review[3]!=fingerprint(data):raise ValueError('The file changed after preview.')
        return review

    def apply_preview(connection,scope,data,review):
        _,identity,edition=scope
        _,_,checked=target(identity,edition)
        with book_reader.open_book(*checked,edition) as stream:
            if os.fstat(stream.fileno()).st_ctime_ns!=review[4]:
                raise ValueError('The EPUB changed after preview.')
        return changes(connection,scope,data,apply=True,section=review[5] if data['format']==GRIMMORY else None)

    def preview(connection,scope,data,location,*,hashed=None):
        _,identity,edition=scope
        external=data['format']==NOTEBOOK
        grimmory=data['format']==GRIMMORY
        section=None
        if external:
            with book_reader.open_book(*location,edition) as stream:stamp=os.fstat(stream.fileno()).st_ctime_ns
        else:
            content_hash,stamp=hashed or edition_digest(location,edition)
            if content_hash!=data['sha256']:
                raise ValueError('This data belongs to a different EPUB edition.')
            with book_reader.open_archive(location,edition) as archive:
                if grimmory:
                    section=grimmory_section(archive,data['href'],data['cfi'])
                    if section is None and not data['shelves']:
                        raise ValueError('The Grimmory location did not match one readable EPUB section.')
                else:
                    chapters=len(book_reader.spine(archive))
                    if any(row['chapter']>=chapters for row in [*data['annotations'],data['position'] or {'chapter':0}]):
                        raise ValueError('The data contains a section outside this edition.')
        _,item,checked=target(identity,edition)
        with book_reader.open_book(*checked,edition) as stream:
            if os.fstat(stream.fileno()).st_ctime_ns!=stamp:raise ValueError('The EPUB changed during review.')
        return dict(title=item['title'],external=external,grimmory=grimmory,
                    shelfNames=data['shelves'] if grimmory else [],
                    positionUnresolved=bool(grimmory and section is None and (data['href'] or data['cfi'])),
                    **changes(connection,scope,data,section=section),
                    preview=sign.dumps([*scope,fingerprint(data),stamp,section]))

    match_slot=threading.BoundedSemaphore(1)

    @routes.post('/api/reading/edition-transfer/match')
    @authenticated
    def transfer_match():
        principal=account()
        body=request.get_json(silent=True)
        if (not isinstance(body,dict) or set(body)!={'items'} or not isinstance(body['items'],list)
                or not 1<=len(body['items'])<=BATCH_ITEMS):
            raise ValueError('Choose one to eight EPUB transfers.')
        entries=[]
        for row in body['items']:
            if not isinstance(row,dict) or set(row)-{'ref'}!={'title','bundle'}:
                raise ValueError('Each transfer needs a book title and reading data.')
            title,ref=row['title'],row.get('ref')
            if (not isinstance(title,str) or not 1<=len(title.strip())<=300 or not title.isprintable()
                    or (ref is not None and (not valid_ref(ref) or ref.split(':',2)[1]!='book'))):
                raise ValueError('Use a book title and a supported catalog reference.')
            data=document(row['bundle'])
            if data['format'] not in (FORMAT,GRIMMORY):
                raise ValueError('Automatic matching requires the original EPUB fingerprint.')
            entries.append((title.strip(),ref,data))
        if not match_slot.acquire(blocking=False):
            return jsonify(message='Another reader match is running. Try again shortly.'),429
        try:
            connection=db()
            budget=256*1024*1024;cache={};attempts=0;results=[]
            for title,ref,data in entries:
                referenced=[]
                if ref:
                    provider,kind,key=ref.split(':',2)
                    referenced=[row[0] for row in connection.execute(
                        'SELECT id FROM catalog WHERE provider=? AND kind=? AND provider_id=?',(provider,kind,key))]
                titled=[row[0] for row in connection.execute(
                    "SELECT id FROM catalog WHERE kind='book' AND title COLLATE NOCASE=? ORDER BY id LIMIT 7",(title,))]
                titled=[identity for identity in titled if identity not in referenced]
                matches=[];incomplete=False
                for ids in (referenced,titled):
                    if incomplete or matches:break
                    if len(ids)>5:
                        incomplete=True;break
                    for identity in ids:
                        if incomplete:break
                        try:item=catalog_item(identity)
                        except (ValueError,PermissionError):continue
                        candidates=book_reader.candidates(config,inventory,connection,identity,item,principal,limit=13)
                        if len(candidates)>12:
                            incomplete=True;break
                        for edition,location in candidates.items():
                            if edition not in cache:
                                if attempts>=48:
                                    incomplete=True;break
                                attempts+=1
                                try:
                                    size=(location[0]/location[1]).stat().st_size
                                    if not 0<size<=MAX_TRANSFER_FILE:
                                        incomplete=True;break
                                    if size>budget:
                                        incomplete=True;break
                                    budget-=size
                                    cache[edition]=edition_digest(location,edition,max_bytes=size)
                                except book_reader.READ_ERRORS:
                                    incomplete=True;break
                            checked=cache[edition]
                            if checked[0]==data['sha256']:
                                matches.append((identity,edition,location,checked))
                if incomplete or len(matches)!=1:
                    reason='review-required' if incomplete or matches else 'no-exact-edition'
                    results.append({'matched':False,'reason':reason})
                    continue
                identity,edition,location,checked=matches[0]
                try:
                    info=preview(connection,(principal.id,identity,edition),data,location,hashed=checked)
                except book_reader.READ_ERRORS:
                    results.append({'matched':False,'reason':'review-required'});continue
                results.append(dict(matched=True,catalogId=identity,edition=edition,**info))
            return jsonify(items=results)
        finally:match_slot.release()

    @routes.post('/api/reading/edition-transfer/batch')
    @authenticated
    def transfer_batch():
        principal=account()
        body=request.get_json(silent=True)
        if (not isinstance(body,dict) or set(body)!={'items'} or not isinstance(body['items'],list)
                or not 1<=len(body['items'])<=BATCH_ITEMS):
            raise ValueError('Queue one to eight reviewed EPUB imports.')
        pending=[];seen=set()
        for row in body['items']:
            if not isinstance(row,dict) or set(row)!={'catalogId','edition','bundle','preview'}:
                raise ValueError('Review every edition and its reading file before importing.')
            identity,edition=row['catalogId'],row['edition']
            if (type(identity) is not int or not 0<identity<2**63 or not isinstance(edition,str)
                    or not HEX.fullmatch(edition)):
                raise ValueError('Choose a valid EPUB edition.')
            scope=(principal.id,identity,edition)
            if scope in seen:raise ValueError('Queue each edition only once.')
            seen.add(scope)
            data=document(row['bundle'])
            review=verified_preview(scope,data,row['preview'])
            pending.append((scope,data,review))
        conn=db()
        with conn:
            conn.execute('BEGIN IMMEDIATE')
            if not active(conn,principal):raise PermissionError()
            results=[apply_preview(conn,scope,data,review) for scope,data,review in pending]
        return jsonify(message='Reviewed reading data imported.',items=results)

    prefix='/api/catalog/<int:identity>/book/<edition>'

    @routes.route(prefix+'/edition-transfer',methods=['GET','POST'])
    @authenticated
    def transfer(identity,edition):
        principal,item,location=target(identity,edition)
        connection=db();scope=(principal.id,identity,edition)
        if request.method=='GET':
            digest,_=edition_digest(location,edition)
            with connection:
                connection.execute('BEGIN')
                target(identity,edition)
                current=connection.execute('SELECT chapter,offset FROM book_position WHERE owner_id=? AND catalog_id=? AND edition=?',scope).fetchone()
                entries=[dict(row) for row in connection.execute('''SELECT kind,chapter,offset,text FROM book_annotation
                    WHERE owner_id=? AND catalog_id=? AND edition=? ORDER BY chapter,offset,id''',scope)]
                names=[row[0] for row in connection.execute('''SELECT s.name FROM reading_shelf s JOIN reading_shelf_title t
                    ON s.id=t.shelf_id WHERE s.owner_id=? AND t.catalog_id=? ORDER BY s.name''',(principal.id,identity))]
                notes=[row[0] for row in connection.execute('''SELECT markdown FROM imported_reader_notebook
                    WHERE owner_id=? AND catalog_id=? AND edition=? ORDER BY id''',scope)]
            payload=document(dict(format=FORMAT,sha256=digest,position=dict(current) if current else None,
                                  annotations=entries,shelves=names,notebooks=notes))
            payload['bookTitle']=item['title'][:300]
            if valid_ref(item.get('ref')):payload['bookRef']=item['ref']
            response=jsonify(payload)
            if response.calculate_content_length()>MAX_BYTES-4096:
                raise ValueError('This bundle is too large to transfer as one file.')
            return response
        body=request.get_json(silent=True)
        if not isinstance(body,dict) or set(body) not in ({'bundle'},{'bundle','preview'}):
            raise ValueError('Preview a reading bundle before importing.')
        data=document(body['bundle'])
        if 'preview' not in body:
            return jsonify(preview(connection,scope,data,location))
        review=verified_preview(scope,data,body['preview'])
        with connection:
            connection.execute('BEGIN IMMEDIATE')
            if not active(connection,principal):raise PermissionError()
            result=apply_preview(connection,scope,data,review)
        return jsonify(message='Reading data imported.',**result)

    @routes.get(prefix+'/notebooks')
    @authenticated
    def notebooks(identity,edition):
        principal,*_=target(identity,edition)
        rows=db().execute('SELECT id,markdown FROM imported_reader_notebook WHERE owner_id=? AND catalog_id=? AND edition=? ORDER BY id',
                          (principal.id,identity,edition))
        return jsonify(items=[dict(row) for row in rows])

    @routes.delete(prefix+'/notebooks/<int:notebook>')
    @authenticated
    def remove(identity,edition,notebook):
        principal,*_=target(identity,edition);conn=db()
        if not 0<notebook<2**63:raise ValueError('Choose an imported notebook.')
        with conn:
            conn.execute('BEGIN IMMEDIATE')
            if not active(conn,principal):raise PermissionError()
            target(identity,edition)
            conn.execute('DELETE FROM imported_reader_notebook WHERE owner_id=? AND catalog_id=? AND edition=? AND id=?',
                         (principal.id,identity,edition,notebook))
        return jsonify(ok=True)

    app.register_blueprint(routes)
