"""Start the previous release, this source, and the previous release again.

Only a disposable test database and fictional accounts are used. Neither runtime
starts background workers or connects to a real client.
"""
from io import BytesIO
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from zipfile import ZipFile


ROOT=Path(__file__).resolve().parents[1]
SMOKE=r'''
from contextlib import closing
import hashlib,json,os,sqlite3
from pathlib import Path
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.schema import version
from storiesonhand_web.app import create_app

root=Path(os.environ['SOH_ROLLBACK_FIXTURE'])
stage=os.environ['SOH_ROLLBACK_STAGE']
config={'data_dir':str(root),'public_url':'https://fictional.invalid',
        'session_secret':'fictional-rollback-fixture-only-00000000000000000',
        'owner':{'username':'Fictional rollback owner'},'disable_background':True,
        'engine':{'configured':False,'downloads_root':str(root/'downloads'),
                  'test_library':str(root/'library')}}
class Catalog:
    def details(self,item):return item
    def cached(self,key,operation,**kwargs):return operation()

app=create_app(config,catalog=Catalog())
assert app.test_client().get('/health',base_url=config['public_url']).status_code==200
with closing(sqlite3.connect(root/'gather.sqlite3')) as db:
    db.row_factory=sqlite3.Row
    lib=Library(db);jobs=Jobs(db)
    if stage=='old':
        item={'title':'Fictional rollback title','kind':'movie','provider':'tmdb','providerId':'17',
              'ref':'tmdb:movie:17','language':'en'}
        catalog=lib.catalog(kind='movie',provider='tmdb',provider_id='17',title=item['title'],metadata=item)
        request=lib.request(Principal(1,True,True),catalog)
        job=jobs.enqueue(request,catalog)
        jobs.releases(job,[{'provider':'Fixture','guid':'fixture-release','assessment':{}}])
        release=db.execute('SELECT id FROM acquisition_release WHERE job_id=?',(job,)).fetchone()[0]
        jobs.set_enabled(False)
        jobs.update(job,state='downloading',client_id='sabnzbd:fixture-job',selected_release=release,progress=40)
    saved=db.execute('SELECT * FROM acquisition_job').fetchall()
    assert len(saved)==1 and not jobs.enabled()
    row=saved[0]
    assert row['state']=='downloading' and row['client_id']=='sabnzbd:fixture-job'
    assert row['selected_release']==1 and row['progress']==40
    assert db.execute('SELECT count(*) FROM job_subscription').fetchone()[0]==1
    assert db.execute('PRAGMA quick_check').fetchone()[0]=='ok'
    print(json.dumps({'schema':version(db),'request':row['request_id'],'job':row['id'],
                      'release':row['selected_release'],'paused':not jobs.enabled(),
                      'download':hashlib.sha256((root/'downloads'/'fixture.bin').read_bytes()).hexdigest()}))
app.extensions['video_library_work'].executor.shutdown(wait=True)
'''


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('previous',help='Exact commit used by the previous release')
    previous=parser.parse_args().previous
    if re.fullmatch('[0-9a-f]{40}',previous) is None:
        parser.error('Specify a full Git commit ID.')
    archive=subprocess.check_output(['git','archive','--format=zip',previous],cwd=ROOT,timeout=30)
    with tempfile.TemporaryDirectory(prefix='soh-rollback-fixture-') as path:
        temp=Path(path);old=temp/'previous';old.mkdir()
        with ZipFile(BytesIO(archive)) as artifact:
            artifact.extractall(old)
        state=temp/'state';state.mkdir()
        downloads=state/'downloads';downloads.mkdir()
        (downloads/'fixture.bin').write_bytes(b'Fictional download that stays with the client.')
        checks=[]
        for stage,source in (('old',old),('upgrade',ROOT),('rollback',old)):
            env={**os.environ,'SOH_ROLLBACK_FIXTURE':str(state),'SOH_ROLLBACK_STAGE':stage,
                 'PYTHONPATH':str(source),'PYTHONUTF8':'1'}
            output=subprocess.check_output([sys.executable,'-c',SMOKE],cwd=source,env=env,text=True,timeout=25)
            checks.append(json.loads(output.strip().splitlines()[-1]))
        if checks[1]!=checks[0] or checks[2]!=checks[0]:
            raise SystemExit('Application data, paused state or schema changed. Do not recommend an image-only rollback.')
    print('Upgrade and rollback kept the same paused job, request, release, schema and download bytes.')


if __name__=='__main__':
    main()
