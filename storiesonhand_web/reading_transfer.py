"""Account-private, exact-EPUB reading position transfer."""
import hashlib
import os
import re

from flask import Blueprint,jsonify,request
from itsdangerous import BadData,URLSafeTimedSerializer

from . import book_reader

FORMAT='storiesonhand-epub-position-v1'
MAX_TRANSFER_FILE=128*1024*1024
HEX=re.compile(r'[0-9a-f]{64}')


def edition_digest(location,edition,*,max_bytes=MAX_TRANSFER_FILE):
    with book_reader.open_book(*location,edition) as stream:
        before=os.fstat(stream.fileno())
        if before.st_size>max_bytes:
            raise ValueError('Reading-position transfer currently supports EPUBs up to 128 MiB.')
        sha=hashlib.sha256();read=0
        for block in iter(lambda:stream.read(1024*1024),b''):
            read+=len(block)
            if read>before.st_size:raise ValueError('This EPUB changed during review.')
            sha.update(block)
        after=os.fstat(stream.fileno())
        if read!=before.st_size or (before.st_size,before.st_mtime_ns,before.st_ctime_ns)!=(after.st_size,after.st_mtime_ns,after.st_ctime_ns):
            raise ValueError('This EPUB changed during review.')
        return sha.hexdigest(),before.st_ctime_ns


def document(value):
    if not isinstance(value,dict) or set(value)!={'format','sha256','chapter','offset'} or value.get('format')!=FORMAT:
        raise ValueError('Choose a Stories on Hand EPUB position file.')
    if (not isinstance(value['sha256'],str) or not HEX.fullmatch(value['sha256'])
        or type(value['chapter']) is not int or not 0<=value['chapter']<book_reader.MAX_SPINE
        or type(value['offset']) is not int or not 0<=value['offset']<=10000):
        raise ValueError('The saved reading position is invalid.')
    return value


def register(app,config,inventory,db,account,authenticated,catalog_item):
    bp=Blueprint('reading_transfer',__name__)
    signed=URLSafeTimedSerializer(app.secret_key,salt='epub-position-transfer-v1')

    @bp.route('/api/catalog/<int:identity>/book/<edition>/position-transfer',methods=['GET','POST'])
    @authenticated
    def transfer(identity,edition):
        principal=account()
        def location():
            item=catalog_item(identity)
            key=book_reader.candidates(config,inventory,db(),identity,item,principal).get(edition) if HEX.fullmatch(edition) else None
            if key is None:raise PermissionError('This EPUB is not available for your account.')
            return item,key
        def existing():
            return db().execute('SELECT chapter,offset FROM book_position WHERE owner_id=? AND catalog_id=? AND edition=?',
                                (principal.id,identity,edition)).fetchone()
        item,where=location()
        def private_json(**values):
            response=jsonify(**values);response.headers['Cache-Control']='private, no-store'
            return response
        if request.method=='GET':
            position=existing()
            if position is None:raise ValueError('Read and save a position in this edition first.')
            sha,_=edition_digest(where,edition);location()
            return private_json(format=FORMAT,sha256=sha,chapter=position[0],offset=position[1])
        body=request.get_json(silent=True)
        if not isinstance(body,dict) or set(body) not in ({'position'},{'preview'}):
            raise ValueError('Preview a reading position or confirm the reviewed change.')
        if 'position' in body:
            entry=document(body['position'])
            if existing() is not None:raise ValueError('This edition already has saved progress. It will be kept.')
            sha,stamp=edition_digest(where,edition)
            if sha!=entry['sha256']:
                raise ValueError('This position belongs to a different EPUB edition.')
            with book_reader.open_archive(where,edition) as archive:
                sections,*_=book_reader.book_index(archive)
                if entry['chapter']>=len(sections):raise ValueError('This section is not in the selected EPUB.')
            location()
            if existing() is not None:raise ValueError('This edition already has saved progress. It will be kept.')
            return private_json(title=item['title'],chapter=entry['chapter'],offset=entry['offset'],
                                preview=signed.dumps([principal.id,identity,edition,entry['chapter'],entry['offset'],stamp]))
        token=body['preview']
        if not isinstance(token,str) or len(token)>2048:raise ValueError('Preview the position first.')
        try:review=signed.loads(token,max_age=600)
        except BadData:raise ValueError('The preview expired. Choose the position file again.') from None
        if review[:3]!=[principal.id,identity,edition]:raise PermissionError('This preview belongs to a different edition or account.')
        with db():
            db().execute('BEGIN IMMEDIATE');_,checked=location()
            with book_reader.open_book(*checked,edition) as stream:
                if os.fstat(stream.fileno()).st_ctime_ns!=review[5]:
                    raise ValueError('The EPUB changed. Preview the position again.')
            changed=db().execute('INSERT OR IGNORE INTO book_position VALUES(?,?,?,?,?)',
                                 (principal.id,identity,edition,review[3],review[4])).rowcount
            if not changed:raise ValueError('New reading progress was saved after the preview. It was kept.')
        return private_json(message='Reading position imported.')
    app.register_blueprint(bp)
