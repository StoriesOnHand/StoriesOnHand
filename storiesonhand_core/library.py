"""Shared catalog, grouped collections and owner-scoped requests.

This foundation does not download or import files. Callers must use a trusted,
authenticated principal and only mark an item available after verified import.
"""
from __future__ import annotations

import json
import sqlite3
from contextlib import nullcontext
from dataclasses import dataclass
from datetime import datetime, timezone

from . import chapter_scope

KINDS = frozenset({'movie', 'tv', 'anime', 'book', 'audiobook', 'manga', 'manhwa', 'comic', 'webtoon'})


@dataclass(frozen=True)
class Principal:
    """Identity supplied by Stories on Hand's session layer, never by a request body."""
    id: int
    can_request: bool = False
    is_admin: bool = False

    def __post_init__(self):
        if type(self.id) is not int or self.id < 1:
            raise ValueError('An authenticated account is required')


SCHEMA = '''
PRAGMA foreign_keys=ON;
CREATE TABLE IF NOT EXISTS catalog (
 id INTEGER PRIMARY KEY,
 kind TEXT NOT NULL,
 provider TEXT NOT NULL,
 provider_id TEXT NOT NULL,
 title TEXT NOT NULL,
 metadata TEXT NOT NULL DEFAULT '{}',
 UNIQUE(kind, provider, provider_id)
);
CREATE TABLE IF NOT EXISTS native_cutover_binding(
 catalog_id INTEGER PRIMARY KEY REFERENCES catalog(id) ON DELETE CASCADE, source_key TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS native_cutover_chapter(
 catalog_id INTEGER REFERENCES catalog(id) ON DELETE CASCADE, chapter_id TEXT NOT NULL,
 PRIMARY KEY(catalog_id,chapter_id));
CREATE TABLE IF NOT EXISTS native_cutover_preview(
 actor INTEGER, catalog_id INTEGER, review TEXT, expires REAL, snapshot TEXT, plan TEXT,
 PRIMARY KEY(actor,catalog_id));
CREATE TABLE IF NOT EXISTS collection (
 id INTEGER PRIMARY KEY,
 title TEXT NOT NULL,
 expected_count INTEGER CHECK(expected_count IS NULL OR expected_count >= 0),
 source_complete INTEGER NOT NULL DEFAULT 0 CHECK(source_complete IN (0,1))
);
CREATE TABLE IF NOT EXISTS collection_member (
 collection_id INTEGER NOT NULL REFERENCES collection(id),
 catalog_id INTEGER NOT NULL REFERENCES catalog(id),
 position INTEGER NOT NULL CHECK(position >= 0),
 PRIMARY KEY(collection_id, catalog_id),
 UNIQUE(collection_id, position)
);
CREATE TABLE IF NOT EXISTS request (
 id INTEGER PRIMARY KEY,
 owner_id INTEGER NOT NULL CHECK(owner_id > 0),
 catalog_id INTEGER NOT NULL REFERENCES catalog(id),
 created_at TEXT NOT NULL,
 variant TEXT NOT NULL DEFAULT 'standard' CHECK(variant IN ('standard','4k')),
 edition TEXT NOT NULL DEFAULT 'any',
 UNIQUE(owner_id, catalog_id, variant, edition)
);
CREATE TABLE IF NOT EXISTS collection_request(
 id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,source_ref TEXT NOT NULL,
 root_catalog_id INTEGER NOT NULL,collection_id INTEGER NOT NULL REFERENCES collection(id),
 UNIQUE(owner_id,source_ref));
CREATE TABLE IF NOT EXISTS collection_request_member(
 group_id INTEGER NOT NULL REFERENCES collection_request(id) ON DELETE CASCADE,
 request_id INTEGER NOT NULL REFERENCES request(id) ON DELETE CASCADE,
 created_for_group INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(group_id,request_id));
CREATE TABLE IF NOT EXISTS reading_collection_monitor(
 group_id INTEGER PRIMARY KEY REFERENCES collection_request(id) ON DELETE CASCADE,
 enabled INTEGER NOT NULL DEFAULT 1,checked_at TEXT,next_check REAL NOT NULL DEFAULT 0,
 message TEXT NOT NULL DEFAULT 'Waiting for the next catalog refresh');
CREATE TABLE IF NOT EXISTS library_schema_feature(feature TEXT PRIMARY KEY,version INTEGER NOT NULL);
'''


class Library:
    def __init__(self, connection: sqlite3.Connection):
        self.db = connection
        self.db.row_factory = sqlite3.Row
        from .request_policy import SCHEMA as POLICY_SCHEMA
        from .notifications import SCHEMA as NOTIFICATION_SCHEMA
        self.db.executescript(SCHEMA+POLICY_SCHEMA+NOTIFICATION_SCHEMA+chapter_scope.SCHEMA)
        if 'edition' not in {row[1] for row in self.db.execute('PRAGMA table_info(request)')}:
            self._upgrade_request_editions()
        with self.db:
            self.db.execute("INSERT OR IGNORE INTO library_schema_feature VALUES('request-variants',1)")
            self.db.execute("INSERT OR IGNORE INTO request_approval(request_id,state) SELECT id,'approved' FROM request")
        with self.db:self.db.execute('''INSERT OR IGNORE INTO reading_collection_monitor(group_id)
            SELECT g.id FROM collection_request g JOIN catalog c ON c.id=g.root_catalog_id
            WHERE c.kind IN ('book','audiobook') AND (g.source_ref LIKE 'hardcover:series:%' OR g.source_ref LIKE 'hardcover:author:%')''')

    def _upgrade_request_editions(self):
        from .video_editions import EDITIONS

        self.db.execute('PRAGMA foreign_keys=OFF')
        try:
            self.db.execute('BEGIN IMMEDIATE')
            columns={row[1] for row in self.db.execute('PRAGMA table_info(request)')}
            if 'edition' in columns:
                self.db.commit()
                return
            objects=[row[0] for row in self.db.execute(
                "SELECT sql FROM sqlite_master WHERE tbl_name='request' AND type IN ('index','trigger') AND sql IS NOT NULL")]
            self.db.execute("""CREATE TABLE request_edition_migration(
                id INTEGER PRIMARY KEY, owner_id INTEGER NOT NULL CHECK(owner_id>0),
                catalog_id INTEGER NOT NULL REFERENCES catalog(id), created_at TEXT NOT NULL,
                variant TEXT NOT NULL DEFAULT 'standard' CHECK(variant IN ('standard','4k')),
                edition TEXT NOT NULL DEFAULT 'any', UNIQUE(owner_id,catalog_id,variant,edition))""")
            quality='variant' if 'variant' in columns else "'standard'"
            self.db.execute(f"""INSERT INTO request_edition_migration(id,owner_id,catalog_id,created_at,variant)
                SELECT id,owner_id,catalog_id,created_at,{quality} FROM request""")
            if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='request_options'").fetchone():
                for identity, settings in self.db.execute("""SELECT o.request_id,o.settings FROM request_options o
                    JOIN request r ON r.id=o.request_id JOIN catalog c ON c.id=r.catalog_id WHERE c.kind='movie'"""):
                    edition=json.loads(settings).get('edition','any')
                    if edition in EDITIONS and edition!='any':
                        self.db.execute('UPDATE request_edition_migration SET edition=? WHERE id=?',(edition,identity))
            self.db.execute('DROP TABLE request')
            self.db.execute('ALTER TABLE request_edition_migration RENAME TO request')
            for sql in objects:
                self.db.execute(sql)
            if self.db.execute('PRAGMA foreign_key_check').fetchone():
                raise ValueError('The request schema could not be upgraded without preserving its references.')
            self.db.commit()
        except Exception:
            self.db.rollback()
            raise
        finally:
            self.db.execute('PRAGMA foreign_keys=ON')

    def _request_actor(self,principal):
        if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone():
            row=self.db.execute('SELECT disabled,merged_into,can_request,is_admin FROM gather_user WHERE id=?',(principal.id,)).fetchone()
            if not row or row[0] or row[1] or not (row[2] or row[3]):raise PermissionError('Requests are disabled for this account.')
            return Principal(principal.id,bool(row[2]),bool(row[3]))
        if not (principal.can_request or principal.is_admin):raise PermissionError('Requests are disabled for this account.')
        return principal

    def catalog(self, *, kind: str, provider: str, provider_id: str,
                title: str, metadata: dict | None = None, commit: bool = True) -> int:
        if provider in ('native-reading','suwayomi','anilist') or (kind == 'movie' and provider == 'tmdb'):
            # Serialize source switches and release-date comparisons with the upsert.
            with self.db if commit else nullcontext():
                if not self.db.in_transaction:self.db.execute('BEGIN IMMEDIATE')
                return self._catalog(kind,provider,provider_id,title,metadata,False)
        return self._catalog(kind,provider,provider_id,title,metadata,commit)

    def _catalog(self,kind,provider,provider_id,title,metadata,commit):
        if kind not in KINDS:
            raise ValueError('Unsupported media kind')
        if not all(isinstance(v, str) and v.strip() for v in (provider, provider_id, title)):
            raise ValueError('A stable provider identity and title are required')
        original_metadata=metadata
        metadata=dict(metadata or {})
        if provider=='native-reading':
            alias=self.db.execute('SELECT catalog_id FROM native_cutover_binding WHERE source_key=?',(provider_id,)).fetchone()
            if alias:return alias[0]
        metadata.pop('nativeMigration',None)
        if provider in ('hardcover','openlibrary') and kind in ('book','audiobook','comic'):
            from .acquisition import normalize
            exact=self.db.execute('SELECT * FROM catalog WHERE kind=? AND provider=? AND provider_id=?',(kind,provider,provider_id)).fetchone()
            matches=[]
            if not exact:
                authors={normalize(name) for name in metadata.get('authors',[]) if normalize(name)}
                for row in self.db.execute("SELECT * FROM catalog WHERE kind=? AND provider IN ('hardcover','openlibrary') AND provider<>?",(kind,provider)):
                    stored=json.loads(row['metadata']);old_authors={normalize(name) for name in stored.get('authors',[]) if normalize(name)}
                    from .reading_identity import identifiers as valid_isbns
                    same_isbn=valid_isbns(metadata.get('isbn',[])) & valid_isbns(stored.get('isbn',[]))
                    same_work=normalize(title)==normalize(row['title']) and authors and authors==old_authors
                    if metadata.get('wantedEdition') or stored.get('wantedEdition'):
                        same_work=False
                        same_isbn=same_isbn if metadata.get('wantedEdition')==stored.get('wantedEdition') else set()
                    if same_isbn or same_work:matches.append(row)
            if len(matches)==1:
                canonical=matches[0]
                metadata['metadataSource']={'provider':provider,'providerId':provider_id}
                provider=canonical['provider'];provider_id=canonical['provider_id']
                metadata.update(kind=kind,provider=provider,providerId=provider_id,ref=f'{provider}:{kind}:{provider_id}')
        if provider in ('anilist','suwayomi') and kind in ('manga','manhwa','webtoon'):
            # Browsing another category must not create another copy of a series.
            rows=self.db.execute("SELECT * FROM catalog WHERE provider=? AND provider_id=? AND kind IN ('manga','manhwa','webtoon') ORDER BY EXISTS(SELECT 1 FROM request WHERE catalog_id=catalog.id) DESC,id",(provider,provider_id)).fetchall()
            if not rows and metadata.get('sourceBindings'):
                bindings={(str(row['sourceId']),row['mangaId']) for row in metadata['sourceBindings']}
                matches=[]
                for row in self.db.execute("SELECT * FROM catalog WHERE provider IN ('anilist','suwayomi') AND kind IN ('manga','manhwa','webtoon')"):
                    stored=json.loads(row['metadata'])
                    if bindings.intersection((str(b['sourceId']),b['mangaId']) for b in stored.get('sourceBindings',[])):matches.append(row)
                if len(matches)==1:rows=matches
            if rows:
                canonical=rows[0];stored=json.loads(canonical['metadata'])
                provider=canonical['provider'];provider_id=canonical['provider_id'];kind=canonical['kind']
                metadata.update(kind=kind,provider=provider,providerId=provider_id,ref=f'{provider}:{kind}:{provider_id}')
                if stored.get('destination'):metadata['destination']=stored['destination']
                bindings=metadata.setdefault('sourceBindings',[])
                for binding in stored.get('sourceBindings',[]):
                    if binding not in bindings:bindings.append(binding)
                if provider=='anilist' and metadata.get('countryOfOrigin') is None:
                    # A source supplement cannot erase richer trusted metadata.
                    for key in ('cover','description','authors','aliases','subjects','countryOfOrigin','readingFormat','categories','isAdult','publicationStatus','chapters','volumes'):
                        if stored.get(key) is not None:metadata[key]=stored[key]
        previous=self.db.execute('SELECT metadata FROM catalog WHERE kind=? AND provider=? AND provider_id=?',(kind,provider,provider_id)).fetchone()
        if previous:
            stored=json.loads(previous[0])
            if kind in ('movie','tv','anime'):
                for field in ('description','cover','backdrop','rating'):
                    if not metadata.get(field) and stored.get(field):
                        metadata[field]=stored[field]
                for key in ('seasonList','movieCollection','backdrop','cast','trailer','status','tagline','runtime','seasons','originalYear','releaseYears','imdbId','firstAirDate','originCountries','productionCountries','spokenLanguages','keywordIds','keywordNames','routingMetadataVerified','routingCheckedAt','genres'):
                    if key not in metadata and key in stored:metadata[key]=stored[key]
                if kind == 'movie':
                    from .movie_availability import reconcile_dates
                    reconcile_dates(metadata, stored)
                if stored.get('routingMetadataVerified') and 'routingCheckedAt' not in (original_metadata or {}):
                    for key in ('language','originCountries','genreIds'):
                        if key in stored:metadata[key]=stored[key]
            if stored.get('nativeMigration'):
                for key in ('nativeMigration','nativeSource','cover'):metadata[key]=stored.get(key)
                metadata['requiresMature']=bool(stored.get('requiresMature') or metadata.get('requiresMature'))
            for key in ('seriesRef','seriesPosition','wantedEdition','editions','nativeSource','requiresMature','sourceMaturity','sourceMaturityProvider'):
                if metadata.get(key) is None and stored.get(key) is not None:metadata[key]=stored[key]
            if kind in ('movie','tv','anime') and stored.get('usRatingChecked') and not metadata.get('usRatingChecked'):
                # Search cards lack certification details. They must not erase
                # a verified Kids/regular destination while a request is active.
                for key in ('certification','usRatings','usRatingChecked','usRatingCheckedAt','destination'):
                    if key in stored:metadata[key]=stored[key]
        if provider=='tmdb' and kind in ('movie','tv','anime') and metadata.get('destination') in ('Asian Movies','Asian TV'):
            from .catalog_tags import video_destination
            metadata['destination']=video_destination(dict(metadata,kind=kind))
        # Preserve identity across covers/titles changing, and separate anime from TV.
        # Batch catalog pages in the caller's transaction. Ordinary callers
        # retain the original automatic-commit behavior.
        with self.db if commit else nullcontext():
            self.db.execute('''INSERT INTO catalog(kind,provider,provider_id,title,metadata)
                VALUES(?,?,?,?,?) ON CONFLICT(kind,provider,provider_id)
                DO UPDATE SET title=excluded.title,metadata=excluded.metadata
                WHERE catalog.title<>excluded.title OR catalog.metadata<>excluded.metadata''',
                (kind, provider, provider_id, title, json.dumps(metadata or {})))
        return self.db.execute('SELECT id FROM catalog WHERE kind=? AND provider=? AND provider_id=?',
                               (kind, provider, provider_id)).fetchone()['id']

    def collection(self, *, title: str, members: list[int], expected_count: int | None,
                   source_complete: bool) -> int:
        if not isinstance(title, str) or not title.strip():
            raise ValueError('A collection title is required')
        if len(members) != len(set(members)):
            raise ValueError('A collection cannot contain the same item twice')
        if expected_count is not None and (type(expected_count) is not int or expected_count < len(members)):
            raise ValueError('Known total cannot be smaller than cataloged membership')
        if source_complete and (expected_count is None or expected_count != len(members)):
            raise ValueError('A complete catalog requires every expected member')
        with self.db:
            result = self.db.execute('INSERT INTO collection(title,expected_count,source_complete) VALUES(?,?,?)',
                                     (title, expected_count, int(source_complete)))
            collection_id = result.lastrowid
            self.db.executemany('INSERT INTO collection_member VALUES(?,?,?)',
                                [(collection_id, member, position) for position, member in enumerate(members)])
        return collection_id

    def request(self, principal: Principal, catalog_id: int, *, variant='standard', edition='any', video_options=None, chapter_selection=None, requested_by=None, checked_ratings=None, season_policy=None, saved_series=None) -> int:
        if not (principal.can_request or principal.is_admin):
            raise PermissionError('Requests are disabled for this account')
        from .request_policy import reserve,register,check_actor_content
        if variant not in ('standard','4k'):raise ValueError('Choose HD or 4K.')
        from .video_editions import EDITIONS
        if not isinstance(edition,str) or edition not in EDITIONS:raise ValueError('Choose a supported movie edition.')
        if edition!='any':
            row=self.db.execute('SELECT kind FROM catalog WHERE id=?',(catalog_id,)).fetchone()
            if not principal.is_admin or not row or row[0]!='movie':raise PermissionError('Only administrators can request a specific movie edition.')
        if variant=='4k':
            row=self.db.execute('SELECT kind FROM catalog WHERE id=?',(catalog_id,)).fetchone()
            if not row or row[0] not in ('movie','tv','anime'):raise ValueError('4K variants require a video title.')
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            if requested_by is not None:
                if not self.db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone():
                    raise PermissionError('An active administrator and member are required.')
                actor = self._request_actor(requested_by)
                if not actor.is_admin or actor.id == principal.id:
                    raise PermissionError('Choose another member as an administrator.')
                from .request_policy import check_delegated_title
                check_delegated_title(self.db,catalog_id,actor,principal,checked_ratings)
                check_actor_content(self.db, actor, [catalog_id])
            principal=self._request_actor(principal)
            if edition!='any' and not principal.is_admin:raise PermissionError('Administrator access is required.')
            check_actor_content(self.db,principal,[catalog_id])
            existing=self.db.execute('SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant=? AND edition=?',
                                     (principal.id,catalog_id,variant,edition)).fetchone()
            pending=reserve(self.db,principal,[catalog_id],variant=variant,edition=edition,scoped_series=season_policy is not None)
            self.db.execute('INSERT INTO request(owner_id,catalog_id,created_at,variant,edition) VALUES(?,?,?,?,?) ON CONFLICT DO NOTHING',
                            (principal.id, catalog_id, datetime.now(timezone.utc).isoformat(),variant,edition))
            identity=self.db.execute('SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant=? AND edition=?',(principal.id,catalog_id,variant,edition)).fetchone()[0]
            if video_options is not None:
                from .request_options import RequestOptions
                RequestOptions(self.db).initial(principal,identity,catalog_id,variant,edition,video_options,existing=bool(existing))
            if season_policy is not None:
                from .seasons import SCHEMA as TV_SCOPE_SCHEMA, SeasonRequests
                # Schema creation stays in the same transaction as the initial request.
                self.db.execute(TV_SCOPE_SCHEMA)
                scopes=SeasonRequests(self.db)
                prior=scopes.get(identity)
                whole=bool(existing and prior is None)
                # A saved series with no subscription has never started. Let its owner
                # explicitly choose a narrower first scope, never reset an active job.
                if saved_series is not None:
                    from .request_policy import allowed
                    if (not whole or not isinstance(saved_series,dict) or saved_series.get('id')!=identity
                        or not self.db.execute('SELECT 1 FROM request WHERE id=? AND created_at=?',(identity,str(saved_series.get('createdAt')))).fetchone()
                        or self.db.execute('SELECT 1 FROM job_subscription WHERE request_id=? LIMIT 1',(identity,)).fetchone()
                        or not allowed(self.db,identity)):
                        raise ValueError('This saved request changed. Refresh the show before choosing seasons.')
                    whole=False
                from .imported_video_policy import read as imported_policy,reserve_seasons
                overlay=imported_policy(self.db,principal.id) if not principal.is_admin else None
                changed=scopes.merge(identity,season_policy,existing_whole=whole)
                if existing and changed!=(prior if not whole else {'mode':'all','includeSpecials':False}):
                    from .request_policy import state as approval_state
                    if overlay and overlay['modes']['series'][variant]=='review' and approval_state(self.db,identity)!='pending':
                        raise PermissionError('An administrator must review additions to this existing request.')
                if overlay:reserve_seasons(self.db,principal.id,overlay['quotas']['series'],prior,season_policy,existing_whole=whole)
            if chapter_selection is not None:
                item = json.loads(self.db.execute('SELECT metadata FROM catalog WHERE id=?',(catalog_id,)).fetchone()[0])
                chapter_scope.save(self.db, identity, item, chapter_selection, existing=bool(existing))
            if requested_by is not None:
                self.db.execute("INSERT INTO request_state VALUES(?,'saved','gather-test') ON CONFLICT DO NOTHING", (identity,))
                if not existing:
                    self.db.execute('INSERT INTO account_audit(actor_id,event,details,created_at) VALUES(?,?,?,?)',
                                    (actor.id,'request-created-for-member',json.dumps({'requestId':identity,'memberId':principal.id}),datetime.now(timezone.utc).isoformat()))
            register(self.db,identity,pending)
        return identity

    def request_collection(self, principal: Principal, collection_id: int) -> list[int]:
        if not (principal.can_request or principal.is_admin):
            raise PermissionError('Requests are disabled for this account')
        collection = self.db.execute('SELECT * FROM collection WHERE id=?', (collection_id,)).fetchone()
        if collection is None:
            raise ValueError('Unknown collection')
        if not collection['source_complete']:
            raise ValueError('Full-series requests require a complete catalog; partial availability must be explicit')
        members = self.db.execute('SELECT catalog_id FROM collection_member WHERE collection_id=? ORDER BY position',
                                  (collection_id,)).fetchall()
        # One transaction so a failure cannot create half a series request.
        with self.db:
            from .request_policy import reserve,register,check_actor_content
            self.db.execute('BEGIN IMMEDIATE')
            principal=self._request_actor(principal)
            check_actor_content(self.db,principal,[member['catalog_id'] for member in members])
            pending=reserve(self.db,principal,[member['catalog_id'] for member in members])
            timestamp = datetime.now(timezone.utc).isoformat()
            self.db.executemany('INSERT INTO request(owner_id,catalog_id,created_at) VALUES(?,?,?) ON CONFLICT DO NOTHING',
                                [(principal.id, member['catalog_id'], timestamp) for member in members])
            for member in members:
                identity=self.db.execute("SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant='standard' AND edition='any'",(principal.id,member['catalog_id'])).fetchone()[0]
                register(self.db,identity,pending)
        return [row['id'] for row in self.db.execute('''SELECT r.id FROM request r JOIN collection_member m
                ON r.catalog_id=m.catalog_id WHERE r.owner_id=? AND r.variant='standard' AND r.edition='any' AND m.collection_id=? ORDER BY m.position''',
                (principal.id, collection_id))]

    def requests(self, principal: Principal, *, owner_id: int | None = None,
                 kind: str | None = None) -> list[dict]:
        owner = principal.id if owner_id is None else owner_id
        if owner != principal.id and not principal.is_admin:
            raise PermissionError('You cannot view another account request history')
        if kind is not None and kind not in KINDS:
            raise ValueError('Unsupported media kind')
        return [dict(row) for row in self.db.execute('''SELECT r.id,r.owner_id,r.created_at,r.variant,r.edition,c.kind,c.title,
                c.provider,c.provider_id FROM request r JOIN catalog c ON c.id=r.catalog_id
                WHERE r.owner_id=? AND (? IS NULL OR c.kind=? OR EXISTS(SELECT 1 FROM json_each(c.metadata,'$.categories') WHERE value=?)) ORDER BY r.created_at DESC,r.id DESC''', (owner, kind, kind, kind))]

    def request_group(self,principal,*,root_catalog_id,source_ref,title,members,expected_count,source_complete,allow_partial=False):
        if not (principal.can_request or principal.is_admin):raise PermissionError('Requests are disabled for this account')
        if not members or len(members)>1000 or len(set(members))!=len(members):raise ValueError('The collection needs unique catalog members (maximum 1000).')
        if not source_complete and not allow_partial:raise ValueError('The catalog does not verify the full collection. Choose known titles explicitly instead.')
        if source_complete and expected_count!=len(members):raise ValueError('The source count does not match the collection.')
        if expected_count is not None and expected_count<len(members):expected_count=None
        self.db.execute('BEGIN IMMEDIATE')
        try:
            principal=self._request_actor(principal)
            from .request_policy import check_actor_content
            check_actor_content(self.db,principal,members)
            from .request_policy import reserve,register
            pending=reserve(self.db,principal,members)
            existing=self.db.execute('SELECT * FROM collection_request WHERE owner_id=? AND source_ref=?',(principal.id,source_ref)).fetchone()
            if existing:
                group=existing['id'];collection=existing['collection_id']
                previous=[r[0] for r in self.db.execute('SELECT catalog_id FROM collection_member WHERE collection_id=? ORDER BY position',(collection,))]
                all_members=members+[identity for identity in previous if identity not in members]
                if source_ref.endswith(':selected'):
                    expected_count=len(all_members);source_complete=True
                elif len(all_members)!=len(members):source_complete=False
                expected_count=max(expected_count or 0,len(all_members)) if expected_count is not None else None
                self.db.execute('UPDATE collection SET title=?,expected_count=?,source_complete=? WHERE id=?',(title,expected_count,int(source_complete),collection))
                self.db.execute('DELETE FROM collection_member WHERE collection_id=?',(collection,))
            else:
                collection=self.db.execute('INSERT INTO collection(title,expected_count,source_complete) VALUES(?,?,?)',(title,expected_count,int(source_complete))).lastrowid
                group=self.db.execute('INSERT INTO collection_request(owner_id,source_ref,root_catalog_id,collection_id) VALUES(?,?,?,?)',(principal.id,source_ref,root_catalog_id,collection)).lastrowid
                all_members=members
            self.db.executemany('INSERT INTO collection_member VALUES(?,?,?)',[(collection,identity,position) for position,identity in enumerate(all_members)])
            request_ids=[];stamp=datetime.now(timezone.utc).isoformat()
            for identity in all_members:
                previous=self.db.execute("SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant='standard' AND edition='any'",(principal.id,identity)).fetchone()
                self.db.execute('INSERT INTO request(owner_id,catalog_id,created_at) VALUES(?,?,?) ON CONFLICT(owner_id,catalog_id,variant,edition) DO NOTHING',(principal.id,identity,stamp))
                request_id=self.db.execute("SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant='standard' AND edition='any'",(principal.id,identity)).fetchone()[0]
                register(self.db,request_id,pending)
                self.db.execute('INSERT INTO collection_request_member VALUES(?,?,?) ON CONFLICT DO NOTHING',(group,request_id,int(previous is None)))
                request_ids.append(request_id)
            root=self.db.execute('SELECT kind FROM catalog WHERE id=?',(root_catalog_id,)).fetchone()
            if root and root[0] in ('book','audiobook') and source_ref.count(':')==2 and source_ref.startswith(('hardcover:series:','hardcover:author:')):
                self.db.execute('INSERT OR IGNORE INTO reading_collection_monitor(group_id) VALUES(?)',(group,))
            self.db.commit();return group,request_ids
        except Exception:self.db.rollback();raise


    def delete_group(self,principal,identity):
        row=self.db.execute('SELECT * FROM collection_request WHERE id=?',(identity,)).fetchone()
        if not row:return False
        if row['owner_id']!=principal.id and not principal.is_admin:raise PermissionError('This collection belongs to another account')
        self.db.execute('BEGIN IMMEDIATE')
        try:
            tables={r[0] for r in self.db.execute("SELECT name FROM sqlite_master WHERE type='table'")}
            members=self.db.execute('SELECT request_id,created_for_group FROM collection_request_member WHERE group_id=?',(identity,)).fetchall()
            for member in members:
                request_id=member['request_id']
                shared=self.db.execute('SELECT 1 FROM collection_request_member WHERE request_id=? AND group_id<>?',(request_id,identity)).fetchone()
                if not member['created_for_group'] or shared:continue
                if 'job_subscription' in tables:self.db.execute('DELETE FROM job_subscription WHERE request_id=?',(request_id,))
                if 'request_state' in tables:self.db.execute('DELETE FROM request_state WHERE request_id=?',(request_id,))
                self.db.execute('DELETE FROM request WHERE id=?',(request_id,))
            self.db.execute('DELETE FROM collection_request_member WHERE group_id=?',(identity,))
            self.db.execute('DELETE FROM collection_request WHERE id=?',(identity,))
            self.db.execute('DELETE FROM collection_member WHERE collection_id=?',(row['collection_id'],))
            self.db.execute('DELETE FROM collection WHERE id=?',(row['collection_id'],))
            if 'job_subscription' in tables:
                self.db.execute('UPDATE acquisition_job SET detached=1 WHERE NOT EXISTS(SELECT 1 FROM job_subscription WHERE job_id=acquisition_job.id)')
            self.db.commit();return True
        except Exception:self.db.rollback();raise


def merge_collection_groups(db,target_id,source_id):
    """Called inside the account merge transaction; never commit independently."""
    for source in db.execute('SELECT * FROM collection_request WHERE owner_id=?',(source_id,)).fetchall():
        target=db.execute('SELECT * FROM collection_request WHERE owner_id=? AND source_ref=?',(target_id,source['source_ref'])).fetchone()
        if not target:
            db.execute('UPDATE collection_request SET owner_id=? WHERE id=?',(target_id,source['id']));continue
        db.execute('''INSERT INTO collection_request_member SELECT ?,request_id,created_for_group
            FROM collection_request_member WHERE group_id=?
            ON CONFLICT(group_id,request_id) DO UPDATE SET created_for_group=min(created_for_group,excluded.created_for_group)''',(target['id'],source['id']))
        old=[r[0] for r in db.execute('SELECT catalog_id FROM collection_member WHERE collection_id=? ORDER BY position',(target['collection_id'],))]
        extra=[r[0] for r in db.execute('SELECT catalog_id FROM collection_member WHERE collection_id=? ORDER BY position',(source['collection_id'],))]
        combined=old+[identity for identity in extra if identity not in old]
        db.execute('DELETE FROM collection_member WHERE collection_id=?',(target['collection_id'],))
        db.executemany('INSERT INTO collection_member VALUES(?,?,?)',[(target['collection_id'],identity,position) for position,identity in enumerate(combined)])
        counts=db.execute('SELECT expected_count,source_complete FROM collection WHERE id IN (?,?)',(target['collection_id'],source['collection_id'])).fetchall()
        expected=max([r['expected_count'] for r in counts if r['expected_count'] is not None]+[len(combined)])
        complete=len(combined)==expected and all(r['source_complete'] for r in counts)
        db.execute('UPDATE collection SET expected_count=?,source_complete=? WHERE id=?',(expected,int(complete),target['collection_id']))
        db.execute('DELETE FROM collection_request_member WHERE group_id=?',(source['id'],))
        db.execute('DELETE FROM collection_request WHERE id=?',(source['id'],))
        db.execute('DELETE FROM collection_member WHERE collection_id=?',(source['collection_id'],))
        db.execute('DELETE FROM collection WHERE id=?',(source['collection_id'],))
