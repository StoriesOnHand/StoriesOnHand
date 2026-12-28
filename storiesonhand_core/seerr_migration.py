"""Write reviewed Seerr lists without scheduling requests or reviving deleted rows."""
from .content_policy import ContentPolicies
from .history import timestamp
from datetime import datetime,timezone
import json


def eligible_owner(db, source_user, target):
    from .history import match_account
    return target if type(target) is int and match_account(db,source_user['identities'])==target else None


def catalog_key(row):
    kind=row.get('type');identity=row.get('tmdbId')
    if kind in ('movie','tv') and type(identity) is str and len(identity)<=10 and identity.isascii() and identity.isdecimal() and 0<int(identity)<=2**31-1:
        return kind,str(int(identity))
    return None


def is_admin(db,actor):
    return bool(db.execute('SELECT 1 FROM gather_user WHERE id=? AND is_admin=1 AND disabled=0 AND merged_into IS NULL',(actor,)).fetchone())


def import_list(library,source,list_kind,row,item,owner,actor):
    db=library.db;key=catalog_key(row)
    if not key or not is_admin(db,actor):
        return False
    kind,tmdb_id=key
    if item.get('provider')!='tmdb' or str(item.get('providerId'))!=tmdb_id or item.get('kind') not in (('movie',) if kind=='movie' else ('tv','anime')):
        return False
    policy=ContentPolicies(db)
    if not policy.permits(policy.get(owner if list_kind=='watchlist' else actor),item):
        return False
    refs=[item['ref']] if kind=='movie' else [item['ref'],'tmdb:tv:'+tmdb_id,'tmdb:anime:'+tmdb_id]
    if list_kind=='watchlist' and any(db.execute('SELECT 1 FROM blocked_title WHERE ref=?',(ref,)).fetchone() for ref in refs):
        return False
    provenance=(source,list_kind,row['userId'] if list_kind=='watchlist' else 0,kind,tmdb_id)
    if db.execute('SELECT 1 FROM seerr_list_import WHERE source=? AND list_kind=? AND source_user_id=? AND media_type=? AND tmdb_id=?',provenance).fetchone():
        return False
    try:created=timestamp(row['createdAt'])
    except (KeyError,ValueError):created=datetime.now(timezone.utc).isoformat()
    db.execute('INSERT INTO seerr_list_import VALUES(?,?,?,?,?)',provenance)
    existing=db.execute("""SELECT id,metadata FROM catalog WHERE provider='tmdb' AND provider_id=?
                           AND (kind=? OR (?='tv' AND kind IN ('tv','anime'))) ORDER BY (kind=?) DESC,id LIMIT 1""",
                        (tmdb_id,item['kind'],kind,item['kind'])).fetchone()
    if existing:
        identity=existing[0];ref=json.loads(existing[1]).get('ref',item['ref'])
    else:
        ref=item['ref'];identity=library.catalog(kind=item['kind'],provider='tmdb',provider_id=tmdb_id,title=item['title'],metadata=item,commit=False)
    if list_kind=='watchlist':
        return bool(db.execute('INSERT OR IGNORE INTO watchlist VALUES(?,?,?)',(owner,identity,created)).rowcount)
    return bool(db.execute('INSERT OR IGNORE INTO blocked_title VALUES(?,?,?)',(ref,identity,created)).rowcount)
