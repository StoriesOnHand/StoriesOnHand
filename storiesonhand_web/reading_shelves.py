"""Owner-scoped shelves. Portable manifests contain only public catalog identifiers."""
from contextlib import contextmanager
from hashlib import sha256
import json
import re

from flask import jsonify, request
from itsdangerous import BadData, URLSafeTimedSerializer
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.media_types import MediaTypes, type_visible
from storiesonhand_core.privileges import active
from .library_removal import retired
from . import cbl_shelf

READING = {'book', 'audiobook', 'comic', 'manga', 'manhwa', 'webtoon'}
PORTABLE = {
    'free-source': re.compile(r'(?:gutenberg:[1-9][0-9]{0,9}|standard:[a-z0-9_-]+(?:/[a-z0-9_-]+){1,6})'),
    'openlibrary': re.compile(r'OL[1-9][0-9]{0,12}W'),
    'hardcover': re.compile(r'[1-9][0-9]{0,15}'),
    'anilist': re.compile(r'[1-9][0-9]{0,15}'),
    'native-reading': re.compile(r'(?:mangadex|toonily|webtoon)-[0-9a-f]{24}'),
}
FORMAT = 'storiesonhand.reading-shelf.v1'
LIMIT = 500


def valid_ref(value):
    if not isinstance(value, str) or len(value) > 112:
        return False
    pieces = value.split(':',2)
    if len(pieces) != 3:
        return False
    provider, kind, ident = pieces
    return kind in READING and provider in PORTABLE and PORTABLE[provider].fullmatch(ident) is not None


class VisibleTitles:
    def __init__(self, db, user):
        self.db = db
        self.rules = ContentPolicies(db)
        self.policy = self.rules.get(user)
        self.kinds = MediaTypes(db).get()

    def describe(self, row):
        if not row or row['kind'] not in READING:
            return None
        item = json.loads(row['metadata'])
        ref = f"{row['provider']}:{row['kind']}:{row['provider_id']}"
        if (item.get('ref') != ref or item.get('kind') != row['kind']
                or not type_visible(item, self.kinds) or not self.rules.permits(self.policy, item)):
            return None
        external = ref if valid_ref(ref) else None
        if item.get('nativeMigration'):
            alias = self.db.execute('SELECT source_key FROM native_cutover_binding WHERE catalog_id=?', (row['id'],)).fetchone()
            if not alias:
                return None
            external = f"native-reading:{row['kind']}:{alias[0]}"
            if not valid_ref(external):
                return None
        if self.db.execute('SELECT 1 FROM blocked_title WHERE catalog_id=? OR ref IN (?,?)',
                           (row['id'], ref, external)).fetchone():
            return None
        if item.get('nativeMigration') and (retired(self.db, ref) or retired(self.db, external)):
            return None
        return {'id':row['id'], 'title':row['title'], 'kind':row['kind'], 'ref':external}

    def lookup(self, ref):
        provider, kind, ident = ref.split(':',2)
        row = self.db.execute('SELECT * FROM catalog WHERE provider=? AND kind=? AND provider_id=?',
                              (provider, kind, ident)).fetchone()
        if provider == 'native-reading':
            alias = self.db.execute('''SELECT c.* FROM native_cutover_binding b JOIN catalog c
                ON c.id=b.catalog_id WHERE b.source_key=? AND c.kind=?''', (ident, kind)).fetchone()
            if row and alias and row['id'] != alias['id']:
                return None
            row = row or alias
        item = self.describe(row)
        return item if item and item['ref'] == ref else None


def register(app, database, account, authenticated):
    cbl_sign=URLSafeTimedSerializer(app.secret_key,salt='cbl-reading-shelf-v2')

    def ref_digest(row):
        return sha256(json.dumps([row['kind'],row['provider'],row['provider_id'],row['title'],
                                  cbl_shelf.start_year(json.loads(row['metadata']).get('year'))],
                                 separators=(',',':')).encode()).hexdigest()
    @contextmanager
    def access(shelf=None, writing=False):
        user = account()
        db = database()
        with db:
            db.execute('BEGIN IMMEDIATE' if writing else 'BEGIN')
            if not active(db, user):
                raise PermissionError()
            if shelf is not None and not 0 < shelf < 2**63:
                raise ValueError('Choose one of your reading shelves.')
            if shelf is not None and not db.execute('SELECT 1 FROM reading_shelf WHERE id=? AND owner_id=?',
                                                    (shelf, user.id)).fetchone():
                raise ValueError('Choose one of your reading shelves.')
            yield db, user.id

    def object_body(maximum=61440):
        if request.content_length is not None and request.content_length>maximum:
            raise ValueError(f'Keep the shelf data under {maximum//1024} KB.')
        body = request.get_json(silent=True)
        if not isinstance(body, dict):
            raise ValueError('Check the shelf fields.')
        return body

    @app.post('/api/reading-shelves/<int:shelf>/source-matches')
    @authenticated
    def source_matches(shelf):
        from .native_reading import series_key,series_url
        from .services import ServiceError
        body=object_body()
        if set(body)!={'urls'} or not isinstance(body['urls'],list) or not 1<=len(body['urls'])<=50 or any(
                not isinstance(url,str) or len(url)>1000 for url in body['urls']):
            raise ValueError('Choose up to 50 known series addresses.')
        with access(shelf) as (db,user):
            visible=VisibleTitles(db,user)
            result=[]
            for url in body['urls']:
                try:source,canonical=series_url(url)
                except ServiceError:
                    result.append(None);continue
                key=series_key(source,canonical)
                matches=[item for kind in ('manga','manhwa','webtoon') if
                         (item:=visible.lookup('native-reading:'+kind+':'+key))]
                result.append(matches[0] if len(matches)==1 else None)
        return jsonify(items=result)

    @app.get('/api/reading-shelves')
    @authenticated
    def shelves():
        with access() as (db, user):
            rows = db.execute('SELECT id,name FROM reading_shelf WHERE owner_id=? ORDER BY name COLLATE NOCASE,id', (user,))
            return jsonify(shelves=[dict(row) for row in rows])

    @app.post('/api/reading-shelves/<int:shelf>/cbl')
    @authenticated
    def cbl(shelf):
        body=object_body(cbl_shelf.MAX_BATCH_BYTES)
        if set(body) in ({'file'},{'files'}):
            files=body['files'] if 'files' in body else [body['file']]
            if not isinstance(files,list) or not 1<=len(files)<=cbl_shelf.MAX_LISTS:
                raise ValueError('Choose one to four Kavita reading lists.')
            parsed=[cbl_shelf.parse(value) for value in files]
            name=parsed[0][0] if len(parsed)==1 else f'{len(parsed)} Kavita reading lists'
            entries=[dict(entry,sourceList=label) for label,rows in parsed for entry in rows]
            with access(shelf) as (db,user):
                guard=VisibleTitles(db,user)
                titles=sorted({entry['series'] for entry in entries if entry['series']})
                choices={};proof={}
                if titles:
                    query=','.join('?' for _ in titles)
                    rows=db.execute(f"""SELECT * FROM catalog WHERE kind IN ('comic','manga','manhwa','webtoon')
                        AND title COLLATE NOCASE IN ({query}) LIMIT 1001""",titles).fetchall()
                    if len(rows)>1000:
                        raise ValueError('Too many matching catalog entries. Choose a smaller list to review.')
                    for row in rows:
                        if item:=guard.describe(row):
                            item['year']=cbl_shelf.start_year(json.loads(row['metadata']).get('year'))
                            choices.setdefault(item['title'].casefold(),[]).append(item)
                            proof[item['id']]=ref_digest(row)
                used={}
                for entry in entries:
                    matched=choices.get(entry['series'].casefold(),[])
                    if entry['startYear']:
                        confirmed=[item for item in matched if item['year']==entry['startYear']]
                        candidates=confirmed or [item for item in matched if not item['year']]
                    else:
                        confirmed=candidates=matched
                    entry['match']=confirmed[0] if len(confirmed)==1 else None
                    entry['ambiguous']=len(candidates)>1
                    if entry['match']:
                        identity=entry['match']['id'];used[str(identity)]=proof[identity]
                return jsonify(name=name,entries=entries,preview=cbl_sign.dumps([user,shelf,used]))
        if set(body)!={'preview','titles'} or not isinstance(body['preview'],str) or len(body['preview'])>cbl_shelf.MAX_PROOF:
            raise ValueError('Review a CBL file and select series before importing.')
        try:owner,chosen_shelf,proof=cbl_sign.loads(body['preview'],max_age=600)
        except BadData:raise ValueError('This reading-list preview expired. Preview the file again.') from None
        chosen=body['titles']
        if (not isinstance(chosen,list) or not 1<=len(chosen)<=cbl_shelf.MAX_ENTRIES*cbl_shelf.MAX_LISTS
                or any(type(i) is not int or str(i) not in proof for i in chosen)):
            raise ValueError('Select only the reviewed series to add.')
        with access(shelf,True) as (db,user):
            if (owner,chosen_shelf)!=(user,shelf):
                raise PermissionError('This preview belongs to another shelf or account.')
            guard=VisibleTitles(db,user)
            existing={row[0] for row in db.execute('SELECT catalog_id FROM reading_shelf_title WHERE shelf_id=?',(shelf,))}
            matched=[]
            for identity in dict.fromkeys(chosen):
                row=db.execute('SELECT * FROM catalog WHERE id=?',(identity,)).fetchone()
                if row and ref_digest(row)==proof[str(identity)] and guard.describe(row):
                    matched.append(identity)
            additions=set(matched)-existing
            if len(existing)+len(additions)>LIMIT:
                raise ValueError('These titles would exceed the 500-title shelf limit.')
            db.executemany('INSERT INTO reading_shelf_title VALUES(?,?)',((shelf,i) for i in additions))
            return jsonify(additions=len(additions),existing=len(matched)-len(additions),unavailable=len(set(chosen))-len(matched))

    @app.post('/api/reading-shelves')
    @authenticated
    def create():
        body = object_body()
        name = body.get('name')
        if set(body) != {'name'} or not isinstance(name, str) or not 1 <= len(name.strip()) <= 64 or not name.isprintable():
            raise ValueError('Enter a shelf name of up to 64 characters.')
        with access(writing=True) as (db, user):
            names = [row[0] for row in db.execute('SELECT name FROM reading_shelf WHERE owner_id=?', (user,))]
            if name.strip().casefold() in {n.casefold() for n in names}:
                raise ValueError('You already have a shelf with that name.')
            if len(names) >= 32:
                raise ValueError('You can create up to 32 shelves.')
            ident = db.execute('INSERT INTO reading_shelf(owner_id,name) VALUES(?,?)', (user, name.strip())).lastrowid
            return jsonify(id=ident, name=name.strip())

    @app.post('/api/reading-shelves/<int:shelf>/remove')
    @authenticated
    def remove_shelf(shelf):
        body = object_body()
        with access(shelf, True) as (db, user):
            name = db.execute('SELECT name FROM reading_shelf WHERE id=?', (shelf,)).fetchone()[0]
            if body != {'confirmName':name}:
                raise ValueError('Enter the shelf name to remove this list.')
            db.execute('DELETE FROM reading_shelf_title WHERE shelf_id=?', (shelf,))
            db.execute('DELETE FROM reading_shelf WHERE id=? AND owner_id=?', (shelf, user))
            return jsonify(ok=True)

    def items(db, user, shelf):
        guard = VisibleTitles(db, user)
        rows = db.execute('''SELECT c.* FROM reading_shelf_title t JOIN catalog c ON c.id=t.catalog_id
            WHERE t.shelf_id=? ORDER BY c.title COLLATE NOCASE,c.id''', (shelf,))
        return [item for row in rows if (item := guard.describe(row))]

    @app.get('/api/reading-shelves/<int:shelf>')
    @authenticated
    def titles(shelf):
        with access(shelf) as (db, user):
            return jsonify(items=items(db, user, shelf))

    @app.post('/api/reading-shelves/<int:shelf>/titles')
    @authenticated
    def update(shelf):
        body = object_body()
        if (set(body) != {'catalogId', 'enabled'} or type(body['enabled']) is not bool
                or type(body['catalogId']) is not int or not 0 < body['catalogId'] < 2**63):
            raise ValueError('Choose a reading title.')
        with access(shelf, True) as (db, user):
            ident = body['catalogId']
            row = db.execute('SELECT * FROM catalog WHERE id=?', (ident,)).fetchone()
            if not VisibleTitles(db, user).describe(row):
                raise ValueError('This title is unavailable.')
            if not body['enabled']:
                db.execute('DELETE FROM reading_shelf_title WHERE shelf_id=? AND catalog_id=?', (shelf, ident))
            elif not db.execute('SELECT 1 FROM reading_shelf_title WHERE shelf_id=? AND catalog_id=?', (shelf, ident)).fetchone():
                if db.execute('SELECT COUNT(*) FROM reading_shelf_title WHERE shelf_id=?', (shelf,)).fetchone()[0] >= LIMIT:
                    raise ValueError('This shelf has reached 500 titles.')
                db.execute('INSERT INTO reading_shelf_title VALUES(?,?)', (shelf, ident))
            return jsonify(ok=True)

    @app.get('/api/reading-shelves/<int:shelf>/export')
    @authenticated
    def export(shelf):
        with access(shelf) as (db, user):
            visible = items(db, user, shelf)
            refs = [item['ref'] for item in visible if item['ref']]
            result = jsonify(format=FORMAT, titles=refs, localOnly=len(visible)-len(refs))
            result.headers['Content-Disposition'] = 'attachment; filename="reading-shelf.json"'
            result.headers['Cache-Control'] = 'private, no-store'
            return result

    @app.post('/api/reading-shelves/<int:shelf>/import')
    @authenticated
    def restore(shelf):
        body = object_body()
        manifest = body.get('manifest')
        if (set(body) != {'manifest','apply'} or type(body['apply']) is not bool or not isinstance(manifest,dict)
                or type(manifest.get('localOnly',0)) is not int or not 0 <= manifest.get('localOnly',0) <= LIMIT
                or set(manifest) - {'format','titles','localOnly'} or manifest.get('format') != FORMAT
                or not isinstance(manifest.get('titles'),list) or len(manifest['titles']) > LIMIT
                or not all(valid_ref(ref) for ref in manifest['titles'])):
            raise ValueError('Choose a Stories on Hand reading-shelf file containing up to 500 public catalog IDs.')
        with access(shelf, body['apply']) as (db, user):
            guard = VisibleTitles(db, user)
            refs = set(manifest['titles'])
            found = {item['id'] for ref in refs if (item := guard.lookup(ref))}
            existing = {row[0] for row in db.execute('SELECT catalog_id FROM reading_shelf_title WHERE shelf_id=?',(shelf,))}
            additions = found - existing
            if len(existing) + len(additions) > LIMIT:
                raise ValueError('These titles would exceed the 500-title shelf limit.')
            if body['apply']:
                db.executemany('INSERT INTO reading_shelf_title VALUES(?,?)', ((shelf,i) for i in additions))
            return jsonify(additions=len(additions), existing=len(found & existing), unavailable=len(refs)-len(found))
