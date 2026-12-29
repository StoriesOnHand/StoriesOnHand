"""Offline Python upgrade rehearsal. Never initialize or repair the source."""
import argparse
import filecmp
from contextlib import closing
import json
import os
from pathlib import Path
import shutil
import sqlite3
import tempfile

from .state_bridge import DB, inspect, preflight, validate


class UpgradeError(Exception):
    pass


def check(condition, message):
    if not condition:
        raise UpgradeError(message)


def inventory(root):
    files = {}
    for path in root.rglob('*'):
        check(not path.is_symlink(), 'Remove symbolic links from the input copy.')
        if path.is_dir():
            continue
        check(path.is_file() and path.stat().st_nlink == 1, 'Expected private regular files only.')
        info = path.stat()
        files[path.relative_to(root)] = (info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns)
    return files


def prepare(data, config, destination=None):
    check(data.is_dir() and not data.is_symlink() and (data/DB).is_file(),
          'Missing Python database. Check the /data mount. Do not run setup.')
    check(config.is_dir() and not config.is_symlink(), 'Mount a private /config directory.')
    data, config = data.resolve(), config.resolve()
    check(not data.is_relative_to(config) and not config.is_relative_to(data), 'Keep config and data separate.')
    check(os.getenv('STORIESONHAND_STATE_MODE','native') == 'native', 'Only native Python stores are supported.')
    if destination is not None:
        check(not destination.exists() and not destination.is_symlink(), 'Destination exists. Choose an empty upgrade location.')
        check(not any(destination.resolve().is_relative_to(p) for p in (data,config)), 'Use independent output storage.')
    sources = {'data':data, 'config':config}
    before = {name:inventory(root) for name,root in sources.items()}
    check({p.name for p in data.glob(DB+'*')} == {DB},
          'Database sidecars found. Stop all writers cleanly and use a consistent backup. Never delete WAL files.')
    settings = [p/'settings.json' for p in sources.values() if (p/'settings.json').is_file()]
    check(len(settings)==1, 'Expected one settings.json in /config or /data. Check the original mounts.')
    cfg = json.loads(settings[0].read_text(encoding='utf-8'))
    check(cfg.get('data_dir','/data')=='/data', 'Custom data path needs separate mount review.')
    with inspect(data) as db:
        version = db.execute('SELECT version FROM schema_version WHERE id=1').fetchone()
        check(version == (13,), 'Unrecognized Python schema. Keep the old version running. Do not edit the schema marker.')
        validate(db,cfg,data,'native')
        check(not db.execute("SELECT 1 FROM acquisition_job WHERE detached=0 AND state IN ('searching','expanding','submitting','uncertain','downloading','importing') LIMIT 1").fetchone(),
              'Finish or reconcile active downloads and imports in the original app first.')
        check(not db.execute('SELECT 1 FROM release_selection LIMIT 1').fetchone(), 'Resolve pending manual selections first.')
        counts = {t:db.execute('SELECT count(*) FROM '+t).fetchone()[0] for t in ('gather_user','request','quality_profile','library_folder')}
    if destination is None:
        return counts
    check(shutil.disk_usage(destination.parent).free > sum(x[1] for group in before.values() for x in group.values())
          + (data/DB).stat().st_size, 'Not enough free space to prepare and verify the copy.')
    with tempfile.TemporaryDirectory(dir=destination.parent) as work:
        staged = Path(work)/'staged'
        staged.mkdir(mode=0o700)
        for name, source in sources.items():
            shutil.copytree(source,staged/name,symlinks=True)
            inventory(staged/name)
            for rel in before[name]:
                check(filecmp.cmp(source/rel,staged/name/rel,shallow=False), 'Incomplete copy.')
            check(inventory(source)==before[name], 'Source changed during copy. Stop all writers.')
        target = staged/'data'
        preflight(target,cfg)
        with closing(sqlite3.connect(target/DB)) as conn:
            with conn:
                conn.executemany('INSERT OR REPLACE INTO engine_setting(key,value) VALUES(?,?)',
                                 [('enabled','false'),('release-feed-enabled','false')])
            check(conn.execute('PRAGMA integrity_check').fetchall()==[('ok',)], 'Copy failed integrity verification.')
            for table,count in counts.items():
                check(conn.execute('SELECT count(*) FROM '+table).fetchone()==(count,), 'Record counts changed.')
        preflight(target,cfg)
        check(all(inventory(root)==before[name] for name,root in sources.items()), 'Source changed during copy.')
        check(not destination.exists() and not destination.is_symlink(),'Destination already exists.')
        staged.rename(destination)
    return counts


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--prepare',action='store_true',help='Stage a paused copy under /upgrade/candidate')
    args=parser.parse_args()
    os.umask(0o077)
    try:
        counts=prepare(Path('/data'),Path('/config'),Path('/upgrade/candidate') if args.prepare else None)
    except UpgradeError as exc:
        parser.exit(1,'Stopped. '+str(exc)+'\n')
    except Exception:
        parser.exit(1,'Stopped. Check Python v13 compatibility, owner, settings, permissions and available space. Source unchanged.\n')
    print('Python v13 checks passed.',counts)
    print('Prepared /upgrade/candidate with downloads and feed paused.' if args.prepare else 'Check only. No changes made.')
    print('Check sign-in, folder mounts, service connections and requests before enabling downloads.')


if __name__=='__main__':
    main()
