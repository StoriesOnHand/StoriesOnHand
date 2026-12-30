"""Admin-only presentation repairs. Never change a release or a media identity."""
import hashlib
import json
import math
import re
from flask import jsonify, request
from itsdangerous import URLSafeTimedSerializer, BadData

from .catalog import CatalogUnavailable, plain

FIELDS = ('cover', 'backdrop', 'description', 'rating')
SCOPE = "kind IN ('movie','tv','anime') AND provider IN ('tmdb','cinemeta')"


def fresh(catalog, item):
    identity = str(item['providerId'])
    movie = item['kind'] == 'movie'
    if item['provider'] == 'tmdb':
        if not re.fullmatch('[1-9][0-9]{0,11}', identity):
            raise ValueError('Invalid TMDB identifier.')
        row = catalog.tmdb(('movie/' if movie else 'tv/') + identity)
        if not isinstance(row, dict) or str(row.get('id')) != identity or row.get('adult'):
            raise ValueError('The provider did not confirm this title.')
        def image(key, size):
            path = row.get(key)
            if isinstance(path, str) and re.fullmatch(r'/[a-zA-Z0-9_-]+\.(jpg|png|webp)', path):
                return 'https://image.tmdb.org/t/p/' + size + path
        return dict(cover=image('poster_path','w342'), backdrop=image('backdrop_path','w1280'),
                    description=plain(row['overview'])[:4000] if isinstance(row.get('overview'),str) else None,
                    rating=row.get('vote_average'))
    from .keyless import card, fetch
    if not re.fullmatch('tt[0-9]{6,12}',identity):
        raise ValueError('Invalid Cinemeta identifier.')
    source = 'movie' if movie else 'series'
    data = fetch('meta/'+source+'/'+identity)
    other = card(data.get('meta',{}),source) if isinstance(data,dict) else None
    if not other or other['providerId'] != identity or other['kind'] != item['kind']:
        raise ValueError('The provider did not confirm this title.')
    return other


def display(item):
    result = {}
    for key in FIELDS:
        value = item.get(key)
        if key == 'rating':
            if type(value) in (float,int) and 0 < value <= 10 and math.isfinite(value):
                result[key] = value
        elif key == 'description':
            if isinstance(value,str) and value.strip():
                result[key] = value.strip()[:4000]
        elif isinstance(value,str) and re.fullmatch(r'https://(?:image\.tmdb\.org/t/p|images\.metahub\.space)/[a-zA-Z0-9_./-]{1,400}',value):
            result[key] = value
    return result


def register(app, db, administrator, account, catalog, visible, secret):
    signer = URLSafeTimedSerializer(secret, salt='video-display-repair-v1')

    @app.get('/api/admin/video-repair')
    @administrator
    def repair_search():
        query = request.args.get('q','').strip()[:150].replace('’',"'")
        if not query:
            return jsonify(items=[])
        rows = db().execute("SELECT id,title,metadata,kind,provider,provider_id FROM catalog WHERE " +
            SCOPE + " AND instr(lower(replace(title,'’',char(39))),lower(?))>0 ORDER BY title,id LIMIT 51",(query,))
        items = []
        rows = rows.fetchall()
        for row in rows:
            item = json.loads(row['metadata'])
            if visible([item]):
                items.append(dict(id=row['id'], title=row['title'], kind=row['kind'], year=item.get('year'),
                                  provider=row['provider'], providerId=row['provider_id']))
        return jsonify(items=items[:20], more=len(items)>20 or len(rows)==51)

    @app.post('/api/admin/video-repair/<int:identity>')
    @administrator
    def repair_title(identity):
        body = request.get_json(silent=True)
        if not isinstance(body,dict) or identity >= 2**63:
            raise ValueError('Select a catalog title.')
        row = db().execute("SELECT * FROM catalog WHERE id=? AND "+SCOPE,(identity,)).fetchone()
        if not row:
            raise ValueError('Select a supported video title.')
        item = json.loads(row['metadata'])
        if not visible([item]):
            raise PermissionError()
        if (item.get('kind'),item.get('provider'),str(item.get('providerId'))) != (
                row['kind'],row['provider'],str(row['provider_id'])):
            raise ValueError('The stored provider identity does not match.')
        scope = [account().id, identity, hashlib.sha256(row['metadata'].encode()).hexdigest()]
        if body == {'preview':True}:
            try:
                incoming = display(fresh(catalog,item))
            except (CatalogUnavailable, OSError, TypeError, KeyError, AttributeError):
                return jsonify(message='Provider unavailable. No changes were saved.'),502
            current = display(item)
            changes = {k:v for k,v in incoming.items() if current.get(k)!=v}
            return jsonify(current=current, changes=changes, preview=signer.dumps([scope,changes]))
        if set(body) != {'preview','fields'} or not isinstance(body['preview'],str) or len(body['preview'])>65536:
            raise ValueError('Preview the changes first.')
        try:
            saved, changes = signer.loads(body['preview'],max_age=600)
        except BadData:
            raise ValueError('Preview expired. Check this title again.') from None
        if saved != scope:
            return jsonify(message='The catalog changed. Preview again.'),409
        fields = body['fields']
        if not isinstance(fields,list) or not 1<=len(fields)<=len(FIELDS) or any(
                not isinstance(k,str) or k not in changes for k in fields):
            raise ValueError('Select only fields shown in the preview.')
        item.update({k:changes[k] for k in fields})
        with db():
            changed = db().execute('''UPDATE catalog SET metadata=? WHERE id=? AND metadata=?
                AND kind=? AND provider=? AND provider_id=?''',
                (json.dumps(item),identity,row['metadata'],row['kind'],row['provider'],row['provider_id']))
            if changed.rowcount != 1:
                return jsonify(message='The catalog changed. Preview again.'),409
        return jsonify(message='Saved selected fields for '+row['title']+'.')
