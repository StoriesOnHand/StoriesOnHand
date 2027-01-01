"""Quality preferences and folder inheritance, independent of live media paths."""
from pathlib import PurePosixPath,Path
from .library import KINDS
import json

MEDIA = ('movie', 'tv', 'anime')
PROFILE_SCHEMA = """
CREATE TABLE IF NOT EXISTS quality_profile(
  id INTEGER PRIMARY KEY,source_key TEXT NOT NULL UNIQUE,name TEXT NOT NULL,
  description TEXT NOT NULL,media_types TEXT NOT NULL,definition TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS profile_default(
  kind TEXT PRIMARY KEY,profile_id INTEGER NOT NULL REFERENCES quality_profile(id));
CREATE TABLE IF NOT EXISTS library_folder(
  id INTEGER PRIMARY KEY,name TEXT NOT NULL,path TEXT NOT NULL UNIQUE,
  kind TEXT NOT NULL,profile_id INTEGER REFERENCES quality_profile(id),routing_tags TEXT NOT NULL DEFAULT '[]');
CREATE TABLE IF NOT EXISTS library_scan_only(folder_id INTEGER PRIMARY KEY);
"""
SPECIAL_FOLDERS={'Asian Movies','Asian TV','Kids Movies'}
DEFAULTS = (
    ('gather:movie-balanced', '4K Balanced', 'Prefers 4K movies around 18–20 GB within your chosen download-protocol preference; supports 1080p fallback around 6–14 GB.', ['movie'],
     {'preferredResolution':2160,'allowedResolutions':[2160,1080],'targetSizeGB':[18,20],'fallbackTargetSizeGB':[6,14]}),
    ('gather:tv-balanced', '720p Balanced', 'Prefers 720p shows, with 1080p or good 480p as a fallback.', ['tv','anime'],
     {'preferredResolution':720,'allowedResolutions':[480,720,1080]}),
    ('gather:anime-720p', '720p Anime', 'A separate 720p preference for anime, kept independent from your regular TV profile.', ['anime','tv'],
     {'preferredResolution':720,'allowedResolutions':[480,720,1080]}),
    ('gather:series-hd', '1080p Balanced', 'Prefers 1080p with 720p fallback.', ['tv','anime'],
     {'preferredResolution':1080,'allowedResolutions':[720,1080]}),
    ('gather:series-uhd', '4K UHD (2160p only)', 'Requires a 2160p release. HD releases are excluded.', ['tv','anime'],
     {'preferredResolution':2160,'allowedResolutions':[2160]}),
)


def scan_only_folder(db,identity):
    return bool(db.execute("SELECT 1 FROM sqlite_master WHERE name='library_scan_only'").fetchone() and db.execute('SELECT 1 FROM library_scan_only WHERE folder_id=?',(identity,)).fetchone())

def scan_only_path(db,path):
    if not db.execute("SELECT 1 FROM sqlite_master WHERE name='library_scan_only'").fetchone():return False
    path=Path(path).resolve()
    for value, in db.execute('SELECT f.path FROM library_folder f JOIN library_scan_only s ON s.folder_id=f.id'):
        folder=Path(value).resolve()
        if path.is_relative_to(folder):return True
        # The same mounted files may also have a second container path.
        if folder.is_dir():
            for parent in (path,*path.parents):
                try:
                    if parent.is_dir() and folder.samefile(parent):return True
                except OSError:continue
    return False

def has_routing_rules(db,kind):
    table=db.execute("SELECT sql FROM sqlite_master WHERE name='library_folder'").fetchone()
    access=" AND id NOT IN (SELECT folder_id FROM library_scan_only)" if db.execute("SELECT 1 FROM sqlite_master WHERE name='library_scan_only'").fetchone() else ''
    return bool(table and 'routing_tags' in table[0] and db.execute(
        "SELECT 1 FROM library_folder WHERE kind=? AND routing_tags<>'[]'"+access+" LIMIT 1",(kind,)).fetchone())

def library_folder(db,item):
    """Resolve routing once for delivery, quality and post-provider checks."""
    table=db.execute("SELECT sql FROM sqlite_master WHERE name='library_folder'").fetchone()
    if not table:return None
    options=item.get('_requestOptions',{})
    columns='id,path,name,kind,profile_id'
    access=" AND id NOT IN (SELECT folder_id FROM library_scan_only)" if db.execute("SELECT 1 FROM sqlite_master WHERE name='library_scan_only'").fetchone() else ''
    if not options.get('folderId') and item.get('kind') in MEDIA and 'routing_tags' in table[0]:
        from .catalog_tags import tags
        records=db.execute('SELECT '+columns+',routing_tags FROM library_folder WHERE kind=?'+access,(item['kind'],)).fetchall()
        conditions=[(row,json.loads(row[-1])) for row in records]
        if any(rule for _,rule in conditions):
            evidence=tags(item)
            matches=[(len(rule),row) for row,rule in conditions if rule and set(rule)<=evidence]
            if matches:
                strength=max(n for n,_ in matches)
                best=[row for n,row in matches if n==strength]
                return dict(zip(columns.split(','),best[0])) if len(best)==1 else None
            fallbacks=[row for row,rule in conditions if not rule]
            named=[row for row in fallbacks if row[2]==item.get('destination')]
            candidates=named or [row for row in fallbacks if row[2] not in SPECIAL_FOLDERS]
            return dict(zip(columns.split(','),candidates[0])) if len(candidates)==1 else None
    rows=db.execute('SELECT '+columns+' FROM library_folder WHERE kind=?'+access+' AND '+('id=?' if options.get('folderId') else 'name=?'),
                    (item.get('kind'),options.get('folderId') or item.get('destination'))).fetchall()
    if not rows and not options.get('folderId'):
        rows=db.execute('SELECT '+columns+' FROM library_folder WHERE kind=?'+access,(item.get('kind'),)).fetchall()
        if len(rows)==1 and item.get('provider')=='tmdb' and rows[0][2] in SPECIAL_FOLDERS:return None
    return dict(zip(columns.split(','),rows[0])) if len(rows)==1 else None


class Profiles:
    def __init__(self, connection, *, initialize=True):
        self.db=connection
        if not initialize:
            return
        self.db.executescript(PROFILE_SCHEMA)
        with self.db:
            if not any(row[1]=='routing_tags' for row in self.db.execute('PRAGMA table_info(library_folder)')):
                self.db.execute("ALTER TABLE library_folder ADD COLUMN routing_tags TEXT NOT NULL DEFAULT '[]'")
            for key,name,description,kinds,definition in DEFAULTS:
                self.db.execute('INSERT INTO quality_profile(source_key,name,description,media_types,definition) VALUES(?,?,?,?,?) ON CONFLICT DO NOTHING',
                                (key,name,description,json.dumps(kinds),json.dumps(dict(definition,acquisitionReady=False))))
            # The first movie default accepted only 4K, so HD-only titles never
            # downloaded. Upgrade that exact, unedited definition; keep any edits.
            stored=self.db.execute("SELECT definition FROM quality_profile WHERE source_key='gather:movie-balanced'").fetchone()
            if stored and json.loads(stored[0])=={'preferredResolution':2160,'targetSizeGB':[18,20],'acquisitionReady':False}:
                movie=next(row for row in DEFAULTS if row[0]=='gather:movie-balanced')
                self.db.execute("UPDATE quality_profile SET description=?,definition=? WHERE source_key='gather:movie-balanced'",(movie[2],json.dumps(dict(movie[4],acquisitionReady=False))))
            for kind,key in zip(MEDIA,('gather:movie-balanced','gather:tv-balanced','gather:anime-720p')):
                profile=self.db.execute('SELECT id FROM quality_profile WHERE source_key=?',(key,)).fetchone()[0]
                self.db.execute('INSERT INTO profile_default VALUES(?,?) ON CONFLICT DO NOTHING',(kind,profile))

    @staticmethod
    def admin(principal):
        if not principal.is_admin:
            raise PermissionError('Only administrators can manage quality profiles or library folders')

    def all(self):
        return [{'id':row['id'],'name':row['name'],'description':row['description'],
                 'mediaTypes':json.loads(row['media_types']),'definition':json.loads(row['definition'])}
                for row in self.db.execute('SELECT * FROM quality_profile ORDER BY id')]

    def validate(self, kind, profile_id):
        if kind not in MEDIA or type(profile_id) is not int:
            raise ValueError('Choose a media type and a quality profile')
        row=self.db.execute('SELECT * FROM quality_profile WHERE id=?',(profile_id,)).fetchone()
        if row is None or kind not in json.loads(row['media_types']):
            raise ValueError('This profile does not support the selected media type')
        if row['source_key'].startswith('arr-profile:') and not json.loads(row['definition']).get('acquisitionReady'):
            raise ValueError('This imported profile is a review-only draft. Choose a profile with supported rules.')

    def defaults(self):
        return {row['kind']:row['profile_id'] for row in self.db.execute('SELECT * FROM profile_default')}

    def set_default(self, principal, kind, profile_id):
        self.admin(principal)
        self.validate(kind,profile_id)
        with self.db:
            self.db.execute('UPDATE profile_default SET profile_id=? WHERE kind=?',(profile_id,kind))

    def folder_values(self,principal,*,name,path,kind,profile_id=None):
        self.admin(principal)
        if kind not in KINDS or not isinstance(name,str) or not 1<=len(name.strip())<=100:
            raise ValueError('A folder name and media type are required')
        if (not isinstance(path,str) or not 2<=len(path)<=500 or not path.startswith('/')
                or any(character in path for character in ('\0','\n','\r')) or '..' in PurePosixPath(path).parts):
            raise ValueError('Enter an absolute library folder path')
        if profile_id is not None:
            self.validate(kind,profile_id)
        return name.strip(),str(PurePosixPath(path)),kind,profile_id

    def save_folder(self, principal, *, name, path, kind, profile_id=None, identity=None):
        name,normalized,kind,profile_id=self.folder_values(principal,name=name,path=path,kind=kind,profile_id=profile_id)
        with self.db:
            if identity is None:
                return self.db.execute('INSERT INTO library_folder(name,path,kind,profile_id) VALUES(?,?,?,?)',
                                       (name.strip(),normalized,kind,profile_id)).lastrowid
            result=self.db.execute('UPDATE library_folder SET name=?,path=?,kind=?,profile_id=? WHERE id=?',
                                   (name.strip(),normalized,kind,profile_id,identity))
            if not result.rowcount:
                raise ValueError('Unknown library folder')
            return identity

    def folders(self):
        return [dict({k:row[k] for k in row.keys() if k!='routing_tags'},routingTags=json.loads(row['routing_tags']),scanOnly=scan_only_folder(self.db,row['id']),profileMode='default' if row['profile_id'] is None else 'custom') for row in self.db.execute('''
          SELECT f.*,coalesce(f.profile_id,d.profile_id) AS effectiveProfileId,coalesce(p.name,'Original format') AS effectiveProfile
          FROM library_folder f LEFT JOIN profile_default d ON d.kind=f.kind
          LEFT JOIN quality_profile p ON p.id=coalesce(f.profile_id,d.profile_id) ORDER BY f.id''')]

    def save_guide_draft(self, principal, *, application, path, revision, profile):
        self.admin(principal)
        kinds=['movie'] if application=='radarr' else ['tv','anime']
        key='trash:'+path+'@'+revision
        definition={'source':'TRaSH-Guides/Guides','revision':revision,'profile':profile,
                    'acquisitionReady':False,'implementationStatus':'configuration-preview'}
        from html import unescape
        import re
        description=unescape(re.sub('<[^>]+>',' ',profile.get('trash_description') or '')).strip()[:500]
        with self.db:
            self.db.execute('INSERT INTO quality_profile(source_key,name,description,media_types,definition) VALUES(?,?,?,?,?) ON CONFLICT DO NOTHING',
                            (key,profile['name'],description or 'Imported official quality profile.',json.dumps(kinds),json.dumps(definition)))
        return self.db.execute('SELECT id FROM quality_profile WHERE source_key=?',(key,)).fetchone()[0]

    def save_reviewed_guide(self,principal,*,path,definition):
        self.admin(principal)
        from .custom_formats import validate_formats
        validate_formats(definition['formats'],definition['application'])
        if definition.get('acquisitionReady') is not True or definition.get('implementationStatus')!='custom-formats-v1':
            raise ValueError('Review a supported guide profile before activating it.')
        kinds=['movie'] if definition['application']=='radarr' else ['tv','anime']
        key='trash:'+path+'@'+definition['revision'];profile=definition['profile']
        from html import unescape
        import re
        description=unescape(re.sub('<[^>]+>',' ',profile.get('trash_description') or '')).strip()[:500]
        with self.db:
            self.db.execute('''INSERT INTO quality_profile(source_key,name,description,media_types,definition)
                VALUES(?,?,?,?,?) ON CONFLICT(source_key) DO UPDATE SET name=excluded.name,description=excluded.description,
                media_types=excluded.media_types,definition=excluded.definition''',
                (key,profile['name'],description or 'Official guide rules evaluated natively.',json.dumps(kinds),json.dumps(definition)))
        return self.db.execute('SELECT id FROM quality_profile WHERE source_key=?',(key,)).fetchone()[0]
