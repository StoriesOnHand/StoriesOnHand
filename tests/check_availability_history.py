import sqlite3,statistics,time,json
from storiesonhand_web.availability import Availability
db=sqlite3.connect(':memory:')
db.executescript("""
create table catalog(id integer primary key, kind);
create table request(catalog_id integer);
create table acquisition_job(catalog_id, unit_key, state, imported, detached);
create index by_title on acquisition_job(catalog_id);
""")
db.executemany('insert into catalog values(?,?)',((i,'tv') for i in range(5000)))
for count in (66,10000,50000):
 db.execute('delete from acquisition_job')
 db.executemany('insert into acquisition_job values(?,?,?,?,0)',((i//10,'s01e%02d'%(i%10+1),'available',json.dumps(dict(root='library',files=['fixture-%s.mkv'%i]))) for i in range(count)))
 times=[]
 for _ in range(11):
  start=time.perf_counter()
  a=Availability({},db)
  assert len(a.job_ids)==(count+9)//10 and not a.native
  times.append(1000*(time.perf_counter()-start))
 assert len(a.native_rows(0))==10 and len(a.native)==1
 print(count,'jobs constructor median ms',round(statistics.median(times),3))
