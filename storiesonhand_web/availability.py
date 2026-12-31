"""Read-only availability badges; never disclose request owners or private paths."""
from pathlib import Path
import json
import re
from stat import S_ISREG


VIDEO_SUFFIXES = {'.mkv','.mp4','.m4v','.avi','.mov','.webm','.ts','.m2ts','.mpg','.mpeg','.wmv','.flv','.ogm','.vob'}


def video_file(root, relative, *, alternate=None):
    if not isinstance(relative,str) or not relative:
        return False
    return _checked_path(root,Path(relative),alternate)


def _checked_path(root, candidate, alternate=None):
    if '..' in candidate.parts:
        return False
    try:
        path = (candidate if candidate.is_absolute() else root / candidate).resolve(strict=True)
        if not path.is_relative_to(root) and (alternate is None or not path.is_relative_to(alternate)):
            return False
        if '.storiesonhand-recycle' in path.parts or path.suffix.lower() not in VIDEO_SUFFIXES:
            return False
        state = path.stat()
        return S_ISREG(state.st_mode) and state.st_size > 0
    except (OSError, RuntimeError, ValueError):
        return False


def live_video_file(existing, library, value):
    # Absolute media-server paths resolve to the same file under either root.
    if not isinstance(value,str) or not value:
        return False
    candidate=Path(value)
    if candidate.is_absolute():
        return _checked_path(existing,candidate,library)
    return _checked_path(existing,candidate) or _checked_path(library,candidate)


def video_import_present(config,encoded):
 # Verify this job's own files, not another viewer's edition or episode.
 try:data=json.loads(encoded)
 except (ValueError,TypeError):return False
 if not isinstance(data,dict) or not isinstance(data.get('files'),list):return False
 engine=config.get('engine',{})
 if data.get('existing'):root=engine.get('existing_root','/existing')
 elif data.get('root')=='library':root=engine.get('library_root','/library')
 else:root=engine.get('test_library','/testing')
 root=Path(root).resolve()
 return any(video_file(root,path) for path in data['files'])


def episode_keys(refs):
    result = {}
    for ref in refs:
        base, _, unit = ref.rpartition(':')
        if re.fullmatch(r's\d{2,4}e\d{2,5}', unit):
            result.setdefault(base, set()).add(unit)
    return result


class InventoryIndex(dict):
    """Published as a complete snapshot on reload. Never cache access or file checks."""
    def __init__(self, refs):
        super().__init__(refs)
        self.episodes = episode_keys(refs)


class Availability:
 def __init__(self,config,db,live=None):
  self.config=config;self.db=db;self.live=live;self.native={};self.inventory={}
  self.live_index=getattr(live,'index',{})
  self.live_episodes=(self.live_index.episodes if isinstance(self.live_index,InventoryIndex)
                      else episode_keys(self.live_index))
  self.config_episodes=episode_keys(config.get('existing_inventory',{}))
  self.requested={row[0] for row in db.execute('SELECT DISTINCT catalog_id FROM request')}
  for ref,paths in config.get('existing_inventory',{}).items():
   # Episode inventory keys have a suffix after the canonical catalog identity.
   key=':'.join(ref.split(':')[:3]);self.inventory.setdefault(key,[]).extend(paths)
  # Only collect candidate IDs. The covering catalog index avoids reading
  # every imported manifest before the viewer even selects a page.
  self.job_ids=set()
  if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='acquisition_job'").fetchone():
   self.job_ids={row[0] for row in db.execute("SELECT DISTINCT catalog_id FROM acquisition_job")}

 def native_rows(self,identity):
  if identity not in self.native and identity in self.job_ids:
   # Detached imports still count if the video remains in the library.
   self.native[identity]=[tuple(row) for row in self.db.execute("""SELECT j.unit_key,j.state,j.imported
       FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id
       WHERE j.catalog_id=? AND j.unit_key NOT LIKE 'season-pack:%'
       AND (j.detached=0 OR (j.state='available' AND c.kind IN ('movie','tv','anime')))""",(identity,))]
  return self.native.get(identity,())

 def video_import_present(self,encoded):
  return video_import_present(self.config,encoded)

 def video_units(self,item,identity):
  """Return only file-backed unit keys, never paths or other viewers' identities."""
  # Availability is request-scoped. Resolve mount roots once, never cache file presence.
  if not hasattr(self,'video_roots'):
   engine=self.config.get('engine',{})
   self.video_roots=(Path(engine.get('existing_root','/existing')).resolve(),
                     Path(engine.get('library_root','/library')).resolve())
  existing,library=self.video_roots
  keys=set();ref=item['ref']
  units=self.live_episodes.get(ref,set()) | self.config_episodes.get(ref,set())
  # Several episode IDs can refer to a single file. Discard the memo
  # before leaving this title so another lookup always checks disk again.
  # Configured paths only allow the existing root. Do not reuse the
  # broader live-server checks, even when the relative names match.
  configured={}
  def existing_present(value):
   if not isinstance(value,str):return False
   if value not in configured:configured[value]=video_file(existing,value)
   return configured[value]
  checked={}
  def present(value):
   if not isinstance(value,str):return False
   if value not in checked:checked[value]=live_video_file(existing,library,value)
   return checked[value]
  for key in ('title',*units):
   name=ref if key=='title' else ref+':'+key
   if any(existing_present(path) for path in self.config.get('existing_inventory',{}).get(name,())):
    keys.add(key);continue
   if self.live:
    paths=self.live.matches(item) if key=='title' else (p for row in self.live_index.get(name,()) for p in row.get('paths',()))
    if any(present(p) for p in paths):keys.add(key)
  imports={}
  for key,state,encoded in self.native_rows(identity):
   if state!='available' or key in keys or not isinstance(encoded,(str,bytes)):continue
   # Identical manifests include the root selection as well as the paths.
   if encoded not in imports:imports[encoded]=self.video_import_present(encoded)
   if imports[encoded]:keys.add(key)
  return keys

 def get(self,item,identity):
  if item['kind'] in ('movie','tv','anime'):
   keys=self.video_units(item,identity)
   seasons=[s for s in item.get('seasonList',[]) if s.get('number',0)>0]
   complete=item['kind']=='movie' or (bool(seasons) and all(
       s.get('episodeCount') and all(f"s{s['number']:02}e{n:02}" in keys for n in range(1,s['episodeCount']+1))
       for s in seasons) and not any(row[1]=='monitoring' for row in self.native_rows(identity)))
   return {'inLibrary':bool(keys),'availability':'missing' if not keys else 'available' if complete else 'partial',
           'requestedGlobally':identity in self.requested}
  existing=Path(self.config.get('engine',{}).get('existing_root','/existing')).resolve()
  found=bool(self.live and self.live.matches(item))
  for relative in self.inventory.get(item['ref'],[]):
   p=(existing/relative.lstrip('/')).resolve()
   if p.is_relative_to(existing) and p.is_file():found=True;break
  rows=self.native_rows(identity);units=[r for r in rows if r[0]!='title'] or rows;ready=0
  for key,state,encoded in units:
   if state!='available' or not encoded:continue
   data=json.loads(encoded)
   root=existing if data.get('existing') else Path(self.config.get('engine',{}).get('library_root','/library') if data.get('root')=='library' else self.config.get('engine',{}).get('test_library','/testing')).resolve()
   for relative in data.get('files',[]):
    p=(root/relative.lstrip('/')).resolve()
    if p.is_relative_to(root) and p.is_file():ready+=1;found=True;break
  complete=bool(units and ready==len(units) and not any(r[1]=='monitoring' for r in rows))
  return {'inLibrary':found,'availability':'available' if found and (item['kind'] not in ('tv','anime','manga','manhwa','webtoon') or complete) else 'partial' if found else 'missing','requestedGlobally':identity in self.requested}
