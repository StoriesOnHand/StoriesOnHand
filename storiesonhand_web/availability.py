"""Read-only availability badges; never disclose request owners or private paths."""
from pathlib import Path
import json

class Availability:
 def __init__(self,config,db,live=None):
  self.config=config;self.db=db;self.live=live;self.native={};self.inventory={}
  self.requested={row[0] for row in db.execute('SELECT DISTINCT catalog_id FROM request')}
  for ref,paths in config.get('existing_inventory',{}).items():
   # Episode inventory keys have a suffix after the canonical catalog identity.
   key=':'.join(ref.split(':')[:3]);self.inventory.setdefault(key,[]).extend(paths)
  if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='acquisition_job'").fetchone():
   for row in db.execute("SELECT catalog_id,unit_key,state,imported FROM acquisition_job WHERE detached=0 AND unit_key NOT LIKE 'season-pack:%'"):
    self.native.setdefault(row[0],[]).append(tuple(row[1:]))

 def get(self,item,identity):
  existing=Path(self.config.get('engine',{}).get('existing_root','/existing')).resolve()
  found=bool(self.live and self.live.matches(item))
  for relative in self.inventory.get(item['ref'],[]):
   p=(existing/relative.lstrip('/')).resolve()
   if p.is_relative_to(existing) and p.is_file():found=True;break
  rows=self.native.get(identity,[]);units=[r for r in rows if r[0]!='title'] or rows;ready=0
  for key,state,encoded in units:
   if state!='available' or not encoded:continue
   data=json.loads(encoded)
   root=existing if data.get('existing') else Path(self.config.get('engine',{}).get('library_root','/library') if data.get('root')=='library' else self.config.get('engine',{}).get('test_library','/testing')).resolve()
   for relative in data.get('files',[]):
    p=(root/relative.lstrip('/')).resolve()
    if p.is_relative_to(root) and p.is_file():ready+=1;found=True;break
  complete=bool(units and ready==len(units) and not any(r[1]=='monitoring' for r in rows))
  if complete and item['kind'] in ('tv','anime'):
   # Completing a selected season must not badge the entire show as complete.
   expected=sum(s.get('episodeCount',0) for s in item.get('seasonList',[]) if s.get('number',0)>0)
   complete=bool(expected and len({r[0] for r in units if r[0]!='title' and r[1]=='available'})>=expected)
  return {'inLibrary':found,'availability':'available' if found and (item['kind'] not in ('tv','anime','manga','manhwa','webtoon') or complete) else 'partial' if found else 'missing','requestedGlobally':identity in self.requested}
