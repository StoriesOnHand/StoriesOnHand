#!/usr/bin/env bash
# Disposable application data only. The caller pulls the pinned baseline before testing.
set -euo pipefail
old=ghcr.io/storiesonhand/storiesonhand@sha256:dd1d10296f12756964de5574316a40c880b112e893824a634be0f3b2ef8737f0
if [[ "${1:-}" = --pull-baseline ]]; then docker pull "$old"; exit; fi
new=${1:?Supply the local candidate image}
test "$(docker image inspect "$old" --format '{{.Architecture}}')" = "$(docker image inspect "$new" --format '{{.Architecture}}')"
test "$(docker image inspect "$old" --format '{{index .Config.Labels "org.opencontainers.image.version"}}')" = '0.9.105'
vol=$(docker volume create --label soh.fixture=upgrade-rehearsal)
[[ "$vol" =~ ^[0-9a-f]{64}$ ]]
trap 'docker volume rm "$vol" >/dev/null' EXIT
media=$(docker volume create --label soh.fixture=upgrade-media)
[[ "$media" =~ ^[0-9a-f]{64}$ && "$media" != "$vol" ]]
trap 'docker volume rm "$vol" "$media" >/dev/null' EXIT
opts=(-v "$media:/fixture-media" --rm --pull never --network none --read-only --tmpfs /tmp:mode=1777 -v "$vol:/fixture")
docker run "${opts[@]}" -u 0 "$old" python -c 'import os;os.chown("/fixture",1000,1000);os.chown("/fixture-media",1000,1000)'
for step in create stage restart rollback;do
image="$old"
if [[ "$step" = stage || "$step" = restart ]];then image="$new";fi
docker run "${opts[@]}" -i -e STORIESONHAND_VIDEO_ONLY=1 "$image" python - "$step" <<'PY'
import hashlib,sqlite3,os,sys,secrets,json
from pathlib import Path
from contextlib import closing
from werkzeug.security import generate_password_hash
from storiesonhand_web.app import create_app
from storiesonhand_web.python_upgrade import DB,prepare
from storiesonhand_core.library import Library,Principal
if not __debug__: raise RuntimeError('Assertions are required')
step=sys.argv[1]
root=Path('/fixture')
original,config,candidate=root/'original',root/'config',root/'candidate'
origin='http://127.0.0.1'
media=Path('/fixture-media')
library=media/'library'
downloads=media/'downloads'
source=downloads/'fixture.mkv'
movie=library/'Fixture Voyage (2025).mkv'
manifest=media/'inventory.json'
identity=dict(kind='movie',title='Fixture Voyage',ref='tmdb:movie:943211')
def snapshot():
    assert source.samefile(movie) and movie.stat().st_nlink==2
    records={}
    for path in sorted(media.rglob('*')):
        assert not path.is_symlink()
        info=path.stat()
        records[str(path.relative_to(media))]=[info.st_ino,info.st_nlink,info.st_mode,info.st_uid,info.st_gid,
            hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else None]
    return json.dumps(records,sort_keys=True)
def boot(data):
    settings=json.loads((config/'settings.json').read_text())
    c=create_app(dict(settings,data_dir=str(data))).test_client()
    assert c.get('/api/requests',base_url=origin).status_code==401
    csrf=c.get('/api/session',base_url=origin).json['csrf']
    assert c.post('/api/login',base_url=origin,json=dict(username='fixture',password=(root/'pw').read_text()),headers={'Origin':origin,'X-CSRF-Token':csrf}).status_code==200
    r=c.get('/api/requests',base_url=origin)
    assert r.status_code==200
    from storiesonhand_web.inventory import LibraryInventory
    from storiesonhand_web.availability import live_video_file
    inv=LibraryInventory(dict(settings,data_dir=str(data)))
    if step=='create':
        inv.sync()
    assert inv.matches(identity)==[str(movie)], 'Stored movie match missing or includes download path'
    assert live_video_file(media/'existing',library,str(movie))
    assert not live_video_file(media/'existing',library,str(source))
    return r.data
def checksum():return hashlib.sha256((original/DB).read_bytes()).hexdigest()
if step=='create':
    library.mkdir()
    downloads.mkdir()
    source.write_bytes(b'fictional video bytes')
    movie.hardlink_to(source)
    for suffix in ('.en.srt','.en.forced.srt'):
        movie.with_suffix(suffix).write_text('1\n00:00:00,000 --> 00:00:01,000\nFixture '+suffix+'\n')
    manifest.write_text(json.dumps([dict(kind='movie',title=identity['title'],refs=[identity['ref']],paths=[str(movie),str(source)])]))
    (root/'media-before').write_text(snapshot())
    config.mkdir()
    pw=secrets.token_urlsafe(25)
    (root/'pw').write_text(pw)
    settings=dict(public_url=origin,session_secret=secrets.token_urlsafe(40),owner=dict(username='fixture',password_hash=generate_password_hash(pw)),disable_background=True,engine=dict(test_library=str(root/'testing'),library_root=str(library),downloads_root=str(downloads)),
                  library_inventory=dict(manifest_file=str(manifest)))
    (config/'settings.json').write_text(json.dumps(settings))
    assert b'Fixture Voyage' not in boot(original)
    with closing(sqlite3.connect(original/DB)) as db,db:
        db.row_factory=sqlite3.Row
        lib=Library(db)
        item=dict(kind='movie',title='Fixture Voyage',ref='tmdb:movie:943211',provider='tmdb',providerId='943211')
        cid=lib.catalog(kind='movie',provider='tmdb',provider_id='943211',title=item['title'],metadata=item)
        req=lib.request(Principal(1,True,True),cid)
        (root/'cutoff').write_text(str(req+1))
        db.execute("DELETE FROM engine_setting WHERE key IN ('video-first-id','video-startup-v1')")
        db.executemany('INSERT OR REPLACE INTO engine_setting VALUES(?,?)',[('enabled','true'),('release-feed-enabled','true'),('video-retry-minutes','47')])
    (root/'checksum').write_text(checksum())
elif step in ('stage','restart'):
    if step=='stage':
        assert prepare(original,config)['request']==1 and not candidate.exists()
        assert prepare(original,config,candidate)['request']==1
    config=candidate/'config'
    assert b'Fixture Voyage' in boot(candidate/'data')
    with closing(sqlite3.connect(candidate/'data'/DB)) as db:
        f=dict(db.execute('select key,value from engine_setting'))
        assert f['video-first-id']==(root/'cutoff').read_text() and f['enabled']==f['release-feed-enabled']=='false' and f['video-retry-minutes']=='47'
        assert db.execute('pragma integrity_check').fetchone()==('ok',) and not db.execute('select count(*) from acquisition_job').fetchone()[0]
else:
    assert checksum()==(root/'checksum').read_text()
    assert b'Fixture Voyage' in boot(original)
    with closing(sqlite3.connect(original/DB)) as db:
        assert db.execute('pragma integrity_check').fetchone()==('ok',)
        assert dict(db.execute('select key,value from engine_setting'))['enabled']=='true'
assert snapshot()==(root/'media-before').read_text(), 'Mounted media changed'
print(os.getenv('STORIESONHAND_VERSION'),step,'passed')
PY
done
