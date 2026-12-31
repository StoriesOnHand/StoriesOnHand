"""Measure a page with 50,000 fictional episode references and configurable file grouping."""
from pathlib import Path
import json,sqlite3,secrets,tempfile,time,statistics,os
from contextlib import closing
from unittest.mock import Mock
from owner_fixture import owner_proof
from storiesonhand_core.library import Library
from storiesonhand_web.app import create_app
os.environ['STORIESONHAND_VIDEO_ONLY']='1'
with tempfile.TemporaryDirectory() as temp:
 root=Path(temp)
 url='https://fixture.invalid'
 config=dict(data_dir=temp,public_url=url,session_secret=secrets.token_urlsafe(40),owner=dict(username='Fictional'),disable_background=True,engine=dict(test_library=temp,existing_root=str(root/"existing"),library_root=temp))
 span=int(os.environ.get('SOH_FIXTURE_SPAN','10'))
 assert span in (1,2,10)
 samples=[root/f'episode{i}.mkv' for i in range(500//span)]
 for sample in samples:sample.write_bytes(b'fictional')
 from storiesonhand_web.inventory import LibraryInventory
 objects=[]
 def build(c):objects.append(LibraryInventory(c));return objects[0]
 from unittest.mock import patch
 with patch("storiesonhand_web.app.LibraryInventory",side_effect=build):app=create_app(config,catalog=Mock())
 with closing(sqlite3.connect(root/'gather.sqlite3')) as db,db:
  db.executemany('INSERT INTO inventory_item VALUES(?,?,?)',(('manifest',str(i),json.dumps(dict(kind='tv',refs=[f'tmdb:tv:{i//10}:s01e{i%10+1:02d}'],paths=[str(samples[(i%500)//span])]))) for i in range(50000)))
 objects[0].reload()
 with closing(sqlite3.connect(root/'gather.sqlite3')) as db,db:
  db.row_factory=sqlite3.Row
  lib=Library(db)
  for i in range(5000):
   item=dict(kind='tv',provider='tmdb',providerId=str(i),title=f'Test {i:05}',ref=f'tmdb:tv:{i}',seasonList=[dict(number=1,episodeCount=10)])
   lib.catalog(kind='tv',provider='tmdb',provider_id=str(i),title=item['title'],metadata=item,commit=False)
 client=app.test_client()
 with client.session_transaction(base_url=url) as session:session.update(user_id=1,owner_session=owner_proof(config),csrf='fictional')
 times=[]
 for i in range(7):
  start=time.perf_counter()
  r=client.get('/api/library?view=available&per_page=48',base_url=url)
  assert r.status_code==200 and len(r.json['items'])==48 and all(x['availability']=='available' for x in r.json['items']),r.status_code
  times.append(round(1000*(time.perf_counter()-start)))
 print('50,000 episodes, first 48 shows, episodes per file:',span,'median ms:',statistics.median(times))
 app.extensions['video_library_work'].executor.shutdown(wait=True)
