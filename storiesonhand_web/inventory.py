"""Read-only library matching using provider IDs and bounded book metadata."""
from pathlib import Path,PurePosixPath,PureWindowsPath
from contextlib import closing
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime,timezone
from math import isfinite
from zipfile import ZipFile
import json,re,sqlite3,threading,time,os
import requests
from defusedxml import ElementTree as ET
from storiesonhand_core.acquisition import normalize
from .media_auth import MediaAuth

SCHEMA='''CREATE TABLE IF NOT EXISTS inventory_item(source TEXT NOT NULL,identity TEXT NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(source,identity));
CREATE TABLE IF NOT EXISTS inventory_status(source TEXT PRIMARY KEY,ok INTEGER NOT NULL,checked_at TEXT NOT NULL,count INTEGER NOT NULL);'''
COMIC_AGE_RATINGS=frozenset(('Adults Only 18+','Early Childhood','Everyone','Everyone 10+',
                           'G','Kids to Adults','M','MA15+','Mature 17+','PG','R18+','Teen','X18+'))

def bibliographic(path,kind):
 """Read only OPF/ComicInfo metadata, never book pages or image contents."""
 with ZipFile(path) as archive:
  if path.suffix.lower()=='.epub':
   if archive.getinfo('META-INF/container.xml').file_size>65536:return None
   container=ET.fromstring(archive.read('META-INF/container.xml'))
   node=container.find('.//{urn:oasis:names:tc:opendocument:xmlns:container}rootfile')
   if node is None:return None
   name=node.get('full-path','')
  else:
   names=[n for n in archive.namelist() if Path(n).name.casefold()=='comicinfo.xml']
   name=names[0] if len(names)==1 else None
  if not name or archive.getinfo(name).file_size>2*1024**2:return None
  root=ET.fromstring(archive.read(name));dc='{http://purl.org/dc/elements/1.1/}'
  title=root.findtext('.//'+dc+'title') if path.suffix.lower()=='.epub' else root.findtext('Series') or root.findtext('Title')
  if not title:return None
  if kind in ('manga','manhwa','webtoon') and path.suffix.lower()=='.epub':
   series=next((n.get('content') or n.text for n in root.iter() if n.get('name')=='calibre:series' or n.get('property')=='belongs-to-collection'),None)
   title=series or re.sub(r'(?i)[ ,:;-]+(?:vol(?:ume)?|book|tome)\.?\s*\d+\s*$','',title)
  authors=[v.text or '' for v in root.findall('.//'+dc+'creator')] if path.suffix.lower()=='.epub' else [root.findtext('Writer') or '']
  ids=[v.text or '' for v in root.findall('.//'+dc+'identifier')]
  isbn=[re.sub('[^0-9X]','',v.upper().removeprefix('URN:ISBN:')) for v in ids if 'isbn' in v.casefold() or re.fullmatch('[0-9X -]{10,20}',v)]
  is_comic=path.suffix.lower()=='.cbz'
  age_rating=(root.findtext('AgeRating') or '').strip() if is_comic else ''
  record={'kind':kind,'title':title,'authors':authors,'isbn':[v for v in isbn if len(v) in (10,13)],'paths':[str(path)],'refs':[],
          'sourceUrl':root.findtext('Web') if is_comic else None}
  if age_rating in COMIC_AGE_RATINGS:record['comicAgeRating']=age_rating
  return record

class LibraryInventory:
 def __init__(self,config):
  self.config=config;self.database=Path(config.get('data_dir','/data'))/'gather.sqlite3'
  config.setdefault('library_inventory',{}).setdefault('primary_source','auto')
  self.lock=threading.Lock();self.trigger=threading.Event();self.index={};self.reading={};self.started=False
  with closing(self.connection()) as db:db.executescript(SCHEMA)
  from .inventory_settings import InventoryConfiguration
  InventoryConfiguration(self).load()
  from .audiobookshelf import load_policy
  load_policy(config,self.database)
  self.reload()

 def connection(self):return sqlite3.connect(self.database,timeout=20)

 def reload(self):
  by_ref={};by_title={};by_isbn={}
  with closing(self.connection()) as db:
   for encoded, in db.execute('SELECT payload FROM inventory_item'):
    entry=json.loads(encoded)
    for ref in entry.get('refs',[]):by_ref.setdefault(ref,[]).append(entry)
    if entry['kind'] not in ('movie','tv','anime'):
     by_title.setdefault((entry['kind'],normalize(entry['title'])),[]).append(entry)
     for isbn in entry.get('isbn',[]):by_isbn.setdefault((entry['kind'],isbn),[]).append(entry)
  from .availability import InventoryIndex
  self.index=InventoryIndex(by_ref);self.reading={'title':by_title,'isbn':by_isbn}

 def entries(self,item,unit=None):
  ref=item['ref'];unit=unit or {}
  if unit.get('episode'):ref+=f":s{unit['season']:02}e{unit['episode']:02}"
  entries=list(self.index.get(ref,[]))
  if item['kind']=='movie':
   from storiesonhand_core.video_editions import matches as edition_matches,wanted
   if wanted(item)!='any':entries=[dict(entry,paths=[path for path in entry['paths'] if edition_matches(Path(path).stem,item,declared=entry.get('edition'))]) for entry in entries]
  for isbn in item.get('isbn',[]):entries.extend(self.reading.get('isbn',{}).get((item['kind'],str(isbn).replace('-','')),[]))
  for entry in self.reading.get('title',{}).get((item['kind'],normalize(item['title'])),[]):
   authors={normalize(a) for a in item.get('authors',[]) if normalize(a)}
   existing={normalize(a) for a in entry.get('authors',[]) if normalize(a)}
   if authors and existing and authors==existing or item['kind'] in ('manga','manhwa','webtoon'):entries.append(entry)
  if item['kind']=='audiobook':
   from .audiobookshelf import signature,active
   entries=[entry for entry in entries if entry.get('source')!='audiobookshelf' or (active(self.config) and entry.get('sourceKey')==signature(self.config))]
   wanted=item.get('wantedEdition') or {}
   if wanted:
    def edition(entry):
     if entry.get('source')!='audiobookshelf':return True
     from storiesonhand_core.reading_identity import identifiers,person_matches
     if wanted.get('isbn') and not identifiers(wanted['isbn']).intersection(identifiers(entry.get('isbn',[]))):return False
     narrators=wanted.get('narrators',[])
     if narrators and not all(any(person_matches(n,actual) for actual in entry.get('narrators',[])) for n in narrators):return False
     expected=wanted.get('durationSeconds')
     if expected and (not entry.get('duration') or not .85*expected<=entry['duration']<=1.15*expected):return False
     if wanted.get('trackCount') and entry.get('playableTracks')!=wanted['trackCount']:return False
     if wanted.get('production') not in (None,'','any'):return False
     return True
    entries=[entry for entry in entries if edition(entry)]
  return entries

 def matches(self,item,unit=None):
  entries=self.entries(item,unit);found=[];seen=set()
  for entry in entries:
   for value in entry['paths']:
    if value in seen:continue
    path=Path(value)
    if entry.get('source')=='calibre':
     try:
      if path.resolve(strict=True)!=path:continue
     except (OSError,RuntimeError):continue
    name=str(path)
    if name in seen:continue
    seen.add(name)
    if '.storiesonhand-recycle' not in path.parts and path.is_file():found.append(name)
  return found

 def local_path(self,provider,value):
  if not isinstance(value,str) or len(value)>2000 or any(ord(c)<32 for c in value):return None
  if '.storiesonhand-recycle' in value.replace('\\','/').split('/'):return None
  approved=[Path(self.config.get('engine',{}).get('existing_root','/existing')).resolve(),Path(self.config.get('engine',{}).get('library_root','/library')).resolve()]
  mappings=self.config.get('library_inventory',{}).get('path_mappings',{}).get(provider,{})
  # Identical container paths need no translation, but still must be inside
  # an approved mount. No arbitrary media-server path can authorize a file read.
  if not mappings:
   raw=Path(value)
   if raw.is_absolute() and '..' not in raw.parts:
    path=raw.resolve()
    if any(path.is_relative_to(root) for root in approved) and path.is_file():return str(path)
  for source,target in sorted(mappings.items(),key=lambda pair:len(pair[0]),reverse=True):
   flavor=PureWindowsPath if PureWindowsPath(source).is_absolute() and not source.startswith('/') else PurePosixPath
   raw=flavor(value);base=flavor(source)
   if not raw.is_absolute() or '..' in raw.parts or not raw.is_relative_to(base):continue
   destination=Path(target).resolve();relative=raw.relative_to(base);path=destination.joinpath(*relative.parts).resolve()
   if path.is_relative_to(destination) and any(path.is_relative_to(root) for root in approved) and path.is_file():return str(path)
  return None

 def media(self,provider):
  if provider=='plex':
   from .plex_inventory import PlexInventory
   return PlexInventory(self).fetch()
  cfg=self.config.get('media_providers',{}).get(provider,{})
  key=self.config.get('user_directory',{}).get(provider,{}).get('api_key')
  if not cfg.get('url') or not key:raise ValueError('Connection unavailable')
  headers=MediaAuth(self.config).header('storiesonhand-library-inventory',key);base=cfg['url'].rstrip('/')
  def read(types):
   rows=[];offset=0
   while True:
    r=requests.get(base+'/Items',headers=headers,params={'Recursive':'true','IncludeItemTypes':types,'Fields':'ProviderIds,Path','EnableUserData':'false','StartIndex':offset,'Limit':500},timeout=(3,20),allow_redirects=False)
    if r.status_code!=200 or len(r.content)>12_000_000:raise ValueError('Inventory unavailable')
    data=r.json();page=data.get('Items',[])
    if not isinstance(page,list):raise ValueError('Inventory unavailable')
    rows.extend(page);offset+=len(page)
    if offset>=int(data.get('TotalRecordCount',offset)) or not page:break
    if offset>50000:raise ValueError('Inventory page limit')
   return rows
  parents=read('Movie,Series');series={};result=[]
  for row in parents:
   ids={k.casefold():str(v) for k,v in row.get('ProviderIds',{}).items()};identity=ids.get('tmdb')
   if not identity or not identity.isdigit():continue
   if row['Type']=='Series':series[row['Id']]=(identity,row.get('Path',''));continue
   path=self.local_path(provider,row.get('Path'))
   if path:result.append((str(row['Id']),{'kind':'movie','refs':['tmdb:movie:'+identity],'paths':[path]}))
  # A server may omit SeriesId. Index its directory names once so each
  # fallback checks the episode's ancestors, independent of library size.
  def server_path(value):
   return PureWindowsPath(value) if not value.startswith('/') else PurePosixPath(value)
  series_dirs={}
  for record in series.values():
   if isinstance(record[1],str) and record[1]:
    directory=server_path(record[1])
    if directory.is_absolute():
     series_dirs[directory]=None if directory in series_dirs else record
  # A series directory alone is never evidence that an episode exists.
  for row in read('Episode'):
   path=self.local_path(provider,row.get('Path'))
   if not path:continue
   parent=series.get(row.get('SeriesId'))
   if not parent:
    ancestors=server_path(row['Path']).parents
    candidates=[series_dirs[ancestor] for ancestor in ancestors if ancestor in series_dirs]
    if len(candidates)!=1 or candidates[0] is None:continue
    parent=candidates[0]
   season=row.get('ParentIndexNumber');episode=row.get('IndexNumber')
   if type(season) is not int or type(episode) is not int:
    match=re.search(r'(?i)(?<![a-z0-9])s(\d{1,3})e(\d{1,4})(?!\d|[ ._-]*e\d|[-_]\d)',Path(path).stem)
    if match:season,episode=map(int,match.groups())
   if type(season) is not int or type(episode) is not int:continue
   refs=[f'tmdb:{kind}:{parent[0]}{suffix}' for kind in ('tv','anime') for suffix in ('',f':s{season:02}e{episode:02}')]
   result.append((str(row['Id']),{'kind':'tv','refs':refs,'paths':[path]}))
  return result

 def active_paths(self):
  """Current video sessions only, for refusing file operations during playback."""
  providers=[p for p in ('plex','emby','jellyfin') if self.config.get('media_providers',{}).get(p,{}).get('server_id')]
  def check(provider):
   if provider=='plex':
    from .plex_inventory import PlexInventory
    client=PlexInventory(self)
    try:
     if client.read('/identity',authenticated=False).get('machineIdentifier')!=client.server_id:raise ValueError('The Plex identity needs review.')
     sessions=client.read('/status/sessions')
     rows=sessions.get('Metadata',[])
     # An absent Metadata list is normal only for an explicitly empty server.
     for key in ('size','totalSize'):
      if key in sessions and (not isinstance(rows,list) or str(sessions[key])!=str(len(rows))):
       raise ValueError('Plex returned an incomplete session list.')
     if 'Metadata' not in sessions and 'size' not in sessions and 'totalSize' not in sessions:
      raise ValueError('Playback status is unavailable.')
     if not isinstance(rows,list) or len(rows)>1000:raise ValueError('Playback status is unavailable.')
     def all_parts(entry):
      media=entry.get('Media',[])
      if not isinstance(media,list) or len(media)>100:raise ValueError('Playback status is unavailable.')
      paths=set();incomplete=False
      for version in media:
       if not isinstance(version,dict):raise ValueError('Playback status is unavailable.')
       parts=version.get('Part',[])
       if not isinstance(parts,list) or len(parts)>100:raise ValueError('Playback status is unavailable.')
       if not parts:incomplete=True
       for part in parts:
        path=self.local_path('plex',part.get('file')) if isinstance(part,dict) else None
        if not path:
         if isinstance(part,dict) and not part.get('file'):
          incomplete=True;continue
         raise ValueError('An active Plex video needs a folder mapping.')
        paths.add(path)
      if paths and incomplete:raise ValueError('Plex returned partial playback paths.')
      return paths

     active=set()
     for row in rows:
      if not isinstance(row,dict) or not row.get('type'):raise ValueError('Playback status is unavailable.')
      if row.get('type') not in ('movie','episode','clip','video'):continue
      paths=all_parts(row)
      if not paths:
       identity=str(row.get('ratingKey',''))
       if not re.fullmatch(r'\d{1,20}',identity):raise ValueError('An active Plex video needs a folder mapping.')
       detail=client.read('/library/metadata/'+identity).get('Metadata',[])
       if not isinstance(detail,list) or len(detail)!=1:raise ValueError('Playback status is unavailable.')
       if not isinstance(detail[0],dict) or str(detail[0].get('ratingKey',identity))!=identity:
        raise ValueError('Plex returned a different playback item.')
       paths=all_parts(detail[0])
      if not paths:raise ValueError('An active Plex video needs a folder mapping.')
      active.update(paths)
     return active
    finally:client.session.close()
   config=self.config['media_providers'][provider];key=self.config.get('user_directory',{}).get(provider,{}).get('api_key')
   if not key:raise ValueError('Configure media-server access before organizing library files.')
   from .addresses import valid_url
   base=valid_url(config.get('url'));session=requests.Session();session.trust_env=False
   def read(path,headers):
    with session.get(base+path,headers=headers,timeout=(3,8),allow_redirects=False,stream=True) as response:
     if response.status_code!=200:raise ValueError('Playback status is unavailable.')
     chunks=[];size=0
     for chunk in response.iter_content(65536):
      size+=len(chunk)
      if size>4_000_000:raise ValueError('Playback status is unavailable.')
      chunks.append(chunk)
     return json.loads(b''.join(chunks))
   try:
    identity=read('/System/Info/Public',{})
    if not isinstance(identity,dict) or identity.get('Id')!=config['server_id']:raise ValueError('The media-server identity needs review.')
    rows=read('/Sessions',MediaAuth(self.config).header('storiesonhand-playback-check',key))
    if not isinstance(rows,list) or len(rows)>1000:raise ValueError('Playback status is unavailable.')
    active=set()
    for row in rows:
     if not isinstance(row,dict):raise ValueError('Playback status is unavailable.')
     item=row.get('NowPlayingItem')
     if item is None:continue
     if not isinstance(item,dict) or not item.get('Type'):raise ValueError('Playback status is unavailable.')
     if item.get('Type') not in ('Movie','Episode','Video'):continue
     # A session can play an alternate edition while Path names the default.
     sources=item.get('MediaSources') or []
     if not isinstance(sources,list) or len(sources)>100:raise ValueError('Playback status is unavailable.')
     paths=[item['Path']] if item.get('Path') else []
     for source in sources:
      if not isinstance(source,dict):raise ValueError('Playback status is unavailable.')
      paths.append(source.get('Path'))
     if not paths:raise ValueError('An active video needs a folder mapping before organizing files.')
     for value in paths:
      path=self.local_path(provider,value)
      if not path:raise ValueError('An active video needs a folder mapping before organizing files.')
      active.add(path)
    return active
   finally:session.close()
  with ThreadPoolExecutor(max_workers=3) as pool:sets=list(pool.map(check,providers))
  return set().union(*sets)

 def reading_roots(self):
  roots=[dict(entry) for entry in self.config.get('library_inventory',{}).get('reading_roots',[])]
  with closing(self.connection()) as db:
   if db.execute("SELECT 1 FROM sqlite_master WHERE name='library_folder'").fetchone():
    for kind,path in db.execute("SELECT kind,path FROM library_folder WHERE kind IN ('book','audiobook','manga','manhwa','comic','webtoon') ORDER BY id LIMIT 60"):
     if not Path(path).is_symlink() and {'kind':kind,'path':path} not in roots:roots.append({'kind':kind,'path':path})
  return roots

 def books(self,*,on_denied=None):
  result=[];seen=set();visited=0;deadline=time.monotonic()+45
  approved=[Path(self.config.get('engine',{}).get(name,default)).resolve() for name,default in (('library_root','/library'),('existing_root','/existing'))]
  roots=[]
  for entry in self.reading_roots():
   if visited>100000 or time.monotonic()>deadline:raise ValueError('Reading inventory work limit; previous snapshot was kept')
   root=Path(entry['path']).resolve()
   if not any(root.is_relative_to(parent) for parent in approved):continue
   try:
    if not root.is_dir():continue
    if not os.access(root,os.R_OK|os.X_OK):
     raise PermissionError('Reading library directory is inaccessible')
   except PermissionError:
    if on_denied is None:raise
    on_denied(root);continue
   if '.storiesonhand-recycle' in root.parts:continue
   roots.append((entry,root))
   if entry['kind']=='book' and (root/'metadata.db').exists():
    from .calibre_inventory import read_catalog
    for identity,record in read_catalog(root,deadline):
     if identity not in seen:
      if len(seen)>=30000:raise ValueError('Reading inventory limit')
      seen.add(identity);result.append((identity,record))
  for entry,root in roots:
   for path in self.reading_files(root,deadline=deadline,on_denied=on_denied):
    visited+=1
    if visited>100000 or time.monotonic()>deadline:raise ValueError('Reading inventory work limit; previous snapshot was kept')
    if path.is_symlink() or not path.is_file():continue
    if entry['kind']=='audiobook' and path.name=='metadata.json':
     try:
      if path.stat().st_size>=512000:continue
      data=json.loads(path.read_text(encoding='utf-8'));data=data.get('metadata',data)
      files=[str(p) for p in path.parent.iterdir() if p.suffix.lower() in ('.m4b','.mp3','.flac','.m4a') and p.is_file() and not p.is_symlink()]
      if files and data.get('title'):result.append((str(path),{'kind':'audiobook','title':data['title'],'authors':data.get('authors',[]),'isbn':[str(data['isbn'])] if data.get('isbn') else [],'refs':[],'paths':files}))
     except PermissionError:
      if on_denied is None:raise
      on_denied(path.parent)
     except Exception:pass
     continue
    if path.suffix.lower() not in ('.epub','.cbz'):continue
    path=path.resolve()
    if not path.is_relative_to(root) or str(path) in seen:continue
    if len(seen)>=30000:raise ValueError('Reading inventory limit')
    seen.add(str(path))
    try:record=bibliographic(path,entry['kind'])
    except PermissionError:
     if on_denied is None:raise
     on_denied(path);continue
    except Exception:continue
    if record:result.append((str(path),record))
  return result

 @staticmethod
 def reading_files(root,*,deadline=None,on_denied=None):
  if '.storiesonhand-recycle' in root.parts:return
  visited=0;deadline=deadline if deadline is not None else time.monotonic()+45;pending=[root]
  while pending:
   directory=pending.pop()
   try:
    with os.scandir(directory) as entries:
     for entry in entries:
      visited+=1
      if visited>100000 or time.monotonic()>deadline:raise ValueError('Reading inventory work limit; previous snapshot was kept')
      if entry.name=='.storiesonhand-recycle' or entry.is_symlink():continue
      if entry.is_dir(follow_symlinks=False):pending.append(Path(entry.path))
      elif entry.is_file(follow_symlinks=False):yield Path(entry.path)
   except PermissionError:
    if on_denied is None:raise
    on_denied(directory)

 @staticmethod
 def keep_unreadable_reading(db,rows,denied):
  if not denied:return rows
  fresh=dict(rows)
  for identity,encoded in db.execute("SELECT identity,payload FROM inventory_item WHERE source='reading'"):
   if identity in fresh:continue
   record=json.loads(encoded)
   for value in record.get('paths',[]):
    path=Path(value)
    if path in denied or any(parent in denied for parent in path.parents):
     fresh[identity]=record
     break
  return list(fresh.items())

 def sync(self):
  if not self.lock.acquire(blocking=False):return False
  try:
   options=self.config.get('library_inventory',{});selection=options.get('primary_source','auto')
   video=[p for p in ('jellyfin','emby','plex') if p in options.get('path_mappings',{}) or self.config.get('media_providers',{}).get(p,{}).get('server_id')]
   if selection not in ('auto','all'):video=[p for p in video if p==selection]
   sources=list(video);video_done=False
   if self.reading_roots():sources.append('reading')
   if options.get('manifest_file'):sources.append('manifest')
   from .audiobookshelf import Audiobookshelf,active
   if active(self.config):sources.append('audiobookshelf')
   for source in sources:
    if source in video and video_done and selection!='all':continue
    # Legacy installs shipped a default path even without a manifest producer.
    if source=='manifest' and video_done and options.get('manifest_file')=='/config/library-manifest.json':
     try:Path(options['manifest_file']).lstat()
     except FileNotFoundError:
      with closing(self.connection()) as db,db:
       if not db.execute("SELECT 1 FROM inventory_item WHERE source='manifest'").fetchone() and not db.execute("SELECT 1 FROM inventory_status WHERE source='manifest'").fetchone():
        continue
    denied=set()
    try:rows=self.manifest() if source=='manifest' else self.books(on_denied=denied.add) if source=='reading' else Audiobookshelf(self.config).inventory(self) if source=='audiobookshelf' else self.media(source);ok=True
    except Exception as error:
     rows=[];ok=False
     from .diagnostics import Diagnostics
     Diagnostics(self.database).record('inventory.failed',error,component=source if source in ('plex','emby','jellyfin') else 'inventory',action='inventory')
    with closing(self.connection()) as db,db:
     if ok:
      if denied:rows=self.keep_unreadable_reading(db,rows,denied)
      db.execute('DELETE FROM inventory_item WHERE source=?',(source,))
      db.executemany('INSERT INTO inventory_item VALUES(?,?,?)',[(source,identity,json.dumps(record)) for identity,record in rows])
      if source in video and selection!='all':
       for other in ('plex','emby','jellyfin'):
        if other!=source:db.execute('DELETE FROM inventory_item WHERE source=?',(other,))
     db.execute('INSERT INTO inventory_status VALUES(?,?,?,?) ON CONFLICT(source) DO UPDATE SET ok=excluded.ok,checked_at=excluded.checked_at,count=excluded.count',(source,int(ok and not denied),datetime.now(timezone.utc).isoformat(),len(rows)))
    if ok and denied:
     from .diagnostics import Diagnostics
     Diagnostics(self.database).record('inventory.reading_partial',component='inventory',action='inventory')
    if ok and source in video:video_done=True
   self.reload();return True
  finally:self.lock.release()

 def manifest(self):
  file=Path(self.config['library_inventory']['manifest_file'])
  if file.stat().st_size>16*1024**2:raise ValueError('Inventory manifest exceeds limit')
  rows=json.loads(file.read_text(encoding='utf-8'))
  if not isinstance(rows,list) or len(rows)>30000:raise ValueError('Invalid inventory manifest')
  approved=[Path(self.config.get('engine',{}).get('library_root','/library')).resolve(),Path(self.config.get('engine',{}).get('existing_root','/existing')).resolve()]
  result=[]
  for index,row in enumerate(rows):
   if row.get('kind') not in ('movie','tv','anime','book','audiobook','manga','manhwa','comic','webtoon'):continue
   paths=[]
   for value in row.get('paths',[]):
    if not isinstance(value,str) or not Path(value).is_absolute():continue
    path=Path(value).resolve()
    if '.storiesonhand-recycle' in path.parts:continue
    if any(path.is_relative_to(root) for root in approved) and path.is_file():paths.append(str(path))
   if not paths:continue
   entry={'kind':row['kind'],'title':str(row.get('title',''))[:500],'authors':[str(a)[:200] for a in row.get('authors',[])[:20]],
          'isbn':[str(v).replace('-','') for v in row.get('isbn',[])[:20]],'refs':[str(v)[:200] for v in row.get('refs',[])[:20]],'paths':paths}
   reader=row.get('reader')
   if isinstance(reader,dict) and reader.get('provider')=='grimmory' and type(reader.get('bookId')) is int and reader['bookId']>0:
    entry['reader']={'provider':'grimmory','bookId':reader['bookId'],'title':str(reader.get('title',''))[:500],
                     'position':reader.get('position') if type(reader.get('position')) in (int,float) and isfinite(reader['position']) else None}
   result.append((str(index),entry))
  return result

 def start(self):
  if self.started or (self.config.get('disable_background') and not self.config.get('_video_worker')) or not self.config.get('library_inventory',{}).get('enabled'):return
  self.started=True
  def run():
   while True:
    if self.config.get('library_inventory',{}).get('enabled'):self.sync()
    self.trigger.wait(max(300,self.config['library_inventory'].get('interval_seconds',600)));self.trigger.clear()
  threading.Thread(target=run,name='storiesonhand-library-inventory',daemon=True).start()
