"""Offline, additive-only v15 bridge. Never initialize, checkpoint or repair input."""
from contextlib import closing, contextmanager
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import stat
import tempfile

DB = 'gather.sqlite3'
LOCK = 'bulk-library-operations.lock'
FILES = {DB, 'settings.json', 'connections.enc', 'instance.enc', LOCK}
# Frozen Python-origin v13 plus the v14/15 DDL and release-date indexes.
ADDITIVE_SUBTITLE_HISTORY = 'c0cb8680c4f49b649f61951870432b9417224ab2af38ee75052aa5661da5bae3'
ADDITIVE_HISTORY = '80bb1f7d83375ad3b4cc18b7059a91069cc85f798a37c78bbfa97e62f3ee3fe3'
ADDITIVE = '970f9c4984bd8c962019924d44a7797bf26d90d726c9c8fab812995534c0b923'
BRIDGE = 'CREATE TABLE python_bridge(source TEXT NOT NULL, settings TEXT NOT NULL)'


def require(ok):
    if not ok:
        raise RuntimeError('state: unsupported or unsealed application state')


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream,'sha256').hexdigest()


def mode():
    value = os.getenv('STORIESONHAND_STATE_MODE','native')
    require(value in ('native','converted'))
    return value


def routing(path, data):
    for key, expected in [('SOH_CONFIG',path),('SOH_DATA_DIR',data)]:
        if key in os.environ:
            require(Path(os.environ[key]) == expected)
    require(not path.is_symlink() and not data.is_symlink())
    fallback = data/'settings.json'
    require(not fallback.is_symlink())
    if path != fallback and fallback.exists():
        require(not path.exists() and 'STORIESONHAND_CONFIG' not in os.environ)
    if not path.is_file() and not fallback.is_file():
        require(mode() == 'native' and not path.exists() and not fallback.exists())
        require(not any(data.glob(DB+'*')) and not any(data.glob('*.enc')))
    if mode() == 'converted':
        require(path == fallback or not path.exists())


@contextmanager
def inspect(root):
    # An immutable connection ignores WAL. Never use it on a hot or dirty file.
    # Caller must also hold the service stopped with exclusive mount ownership.
    path = root/DB
    require(not root.is_symlink() and not path.is_symlink() and path.is_file())
    before = path.stat()
    require(before.st_nlink == 1 and before.st_size > 0)
    require(set(root.glob(DB+'*')) == {path})
    with closing(sqlite3.connect(path.absolute().as_uri()+'?mode=ro&immutable=1', uri=True)) as db:
        db.execute('PRAGMA query_only=ON')
        db.execute('PRAGMA temp_store=MEMORY')
        require(db.execute('PRAGMA integrity_check').fetchall() == [('ok',)])
        require(not db.execute('PRAGMA foreign_key_check').fetchone())
        import re
        from storiesonhand_core.local_accounts import SCHEMA
        from storiesonhand_core.schema import MIGRATIONS
        expected = {'CREATE TRIGGER '+ddl for ddl in re.findall(
            r'CREATE TRIGGER IF NOT EXISTS (.*?END);', SCHEMA+''.join(MIGRATIONS), re.S)}
        require(len(expected)==5)
        if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='video_job_event'").fetchone():
            # Derive the exact additional definitions from trusted application
            # code only. Never execute trigger SQL read from an incoming store.
            from storiesonhand_core.job_history import install
            with closing(sqlite3.connect(':memory:')) as reference:
                reference.execute('CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY)')
                install(reference)
                expected.update(r[0] for r in reference.execute(
                    "SELECT sql FROM sqlite_master WHERE type='trigger'"))
            require(len(expected)==9)
        if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='subtitle_transition'").fetchone():
            from storiesonhand_web.subtitles import SCHEMA as subtitle_schema
            with closing(sqlite3.connect(':memory:')) as reference:
                reference.executescript(subtitle_schema)
                expected.update(r[0] for r in reference.execute(
                    "SELECT sql FROM sqlite_master WHERE type='trigger'"))
            require(len(expected)==11)
        require(expected == {r[0] for r in db.execute(
            "SELECT sql FROM sqlite_master WHERE type IN ('trigger','view')")})
        yield db
    after = path.stat()
    require((before.st_ino,before.st_mtime_ns,before.st_size) == (after.st_ino,after.st_mtime_ns,after.st_size))
    require(set(root.glob(DB+'*')) == {path})


def validate(db, cfg, root, kind):
    converted = kind == 'converted'
    version = 13 if kind == 'native' else 15
    require(db.execute('SELECT id,version FROM schema_version').fetchall() == [(1,version)])
    for table, names in {
        'schema_version':'id version', 'owner_session':'token_hash created seen',
        'gather_user':'id username display_name is_admin can_request merged_into disabled',
        'catalog':'id kind provider provider_id title metadata' + ('' if version == 13 else ' release_date release_state release_kind release_country'),
        'request':'id owner_id catalog_id created_at variant edition',
        'local_session':'digest user_id expires', 'engine_setting':'key value',
        'job_subscription':'request_id job_id', 'acquisition_transfer_estimate':'job_id client_id sampled_at seconds',
        'acquisition_job':'id request_id catalog_id unit_key unit state message selected_release client_id progress imported updated detached scope_key language_key',
    }.items():
        require([r[1] for r in db.execute(f'PRAGMA table_xinfo({table})')] == names.split())
    require(db.execute('SELECT username,is_admin,disabled,merged_into FROM gather_user WHERE id=1').fetchall() == [(cfg['owner']['username'],1,0,None)])
    names = {r[0] for r in db.execute('SELECT name FROM sqlite_master')}
    require(('python_bridge' in names) == converted)
    if version == 13:
        require(not names.intersection({'release_profile','quality_definition','catalog_release_override','worker_lock','proxy_identity','oidc_identity','api_key'}))
        return
    schema = db.execute("SELECT type,name,sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' AND name!='python_bridge' ORDER BY type,name").fetchall()
    # AuthSessions creates this table lazily on the first authenticated request.
    optional = ('table','media_auth_session','CREATE TABLE media_auth_session(id TEXT PRIMARY KEY,user_id INTEGER NOT NULL,payload BLOB NOT NULL,checked REAL NOT NULL,expires REAL NOT NULL)')
    if optional in schema:
        require(not db.execute('SELECT 1 FROM media_auth_session').fetchone())
        schema.remove(optional)
    require(hashlib.sha256(repr(schema).encode()).hexdigest() in (ADDITIVE, ADDITIVE_HISTORY, ADDITIVE_SUBTITLE_HISTORY))
    if converted:
        require(db.execute("SELECT sql FROM sqlite_master WHERE name='python_bridge'").fetchall() == [(BRIDGE,)])
        [(source,settings)] = db.execute('SELECT source,settings FROM python_bridge').fetchall()
        require(len(source)==64 and settings == digest(root/'settings.json'))
    users = [r[0].casefold() for r in db.execute('SELECT username FROM gather_user')]
    require(len(users)==len(set(users)))
    for table in ('release_profile','quality_definition','catalog_release_override','history_plan',
                  'library_setup_plan','request_policy','user_content_policy','user_privilege',
                  'acquisition_transfer_estimate','release_selection','native_cutover_preview',
                  'library_bulk_move','bulk_import_batch','video_operation','media_removal_plan'):
        require(not db.execute(f'SELECT 1 FROM {table} LIMIT 1').fetchone())
    for query in (
        "SELECT 1 FROM engine_setting WHERE key IN ('enabled','release-feed-enabled') AND value!='false'",
        "SELECT 1 FROM acquisition_job WHERE state NOT IN ('queued','imported') OR detached!=0 OR (state='queued' AND (client_id IS NOT NULL OR selected_release IS NOT NULL))",
        "SELECT client_id FROM acquisition_job WHERE client_id IS NOT NULL GROUP BY client_id HAVING count(*)>1",
        'SELECT 1 FROM request WHERE owner_id NOT IN (SELECT id FROM gather_user)',
        'SELECT 1 FROM gather_user WHERE merged_into IS NOT NULL OR (id!=1 AND is_admin!=0)',
        'SELECT 1 FROM job_subscription s LEFT JOIN request r ON r.id=s.request_id LEFT JOIN acquisition_job j ON j.id=s.job_id WHERE r.id IS NULL OR j.id IS NULL OR j.catalog_id!=r.catalog_id',
        'SELECT 1 FROM acquisition_job j WHERE NOT EXISTS (SELECT 1 FROM job_subscription s WHERE s.request_id=j.request_id AND s.job_id=j.id)',
        'SELECT 1 FROM local_identity l JOIN gather_user u ON u.id=l.user_id WHERE u.id=1 OR u.username!=l.username',
    ):
        require(not db.execute(query).fetchone())
    fingerprint = hashlib.sha256(('storiesonhand-owner-password\0'+cfg['owner']['password_hash']).encode()).hexdigest()
    require(db.execute("SELECT value FROM engine_setting WHERE key='owner-password-fingerprint'").fetchall() == [(fingerprint,)])


@contextmanager
def native_snapshot(root):
    # A graceful shutdown can leave zero committed frames and an empty WAL.
    # Only the native runtime accepts this case. Never alter bridge inputs.
    def stamp():
        entries = set(root.glob(DB+'*'))
        path, wal, shm = (root/(DB+suffix) for suffix in ('','-wal','-shm'))
        require(entries in ({path,wal},{path,wal,shm}))
        result = []
        for entry in [root,*sorted(entries)]:
            info = entry.lstat()
            require(info.st_uid == os.geteuid() and not info.st_mode & 0o077)
            if entry == root:
                require(stat.S_ISDIR(info.st_mode))
                continue
            require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1)
            if entry == wal:require(info.st_size == 0)
            if entry == shm:require(info.st_size == 32768)
            result.append((entry,info.st_dev,info.st_ino,info.st_size,info.st_mtime_ns,info.st_ctime_ns))
        return result

    import fcntl
    initial=stamp()
    # Lock SQLite's pending/reserved/shared range while inspecting a private
    # copy. Opening/closing a second DB descriptor would release POSIX locks.
    with (root/DB).open('r+b') as source:
        fcntl.lockf(source,fcntl.LOCK_EX|fcntl.LOCK_NB,512,0x40000000)
        require(stamp()==initial)
        require(os.fstat(source.fileno()).st_ino==initial[0][2])
        require(source.read(20)[18:20]==b'\x02\x02')
        source.seek(0)
        with tempfile.TemporaryDirectory(dir=root) as tmp:
            copy=Path(tmp)
            with (copy/DB).open('xb') as out:shutil.copyfileobj(source,out)
            with inspect(copy) as db:yield db
            require(stamp()==initial)


def preflight(root,cfg):
    try:
        kind = mode()
        require(not root.is_symlink())
        if not any(root.glob(DB+'*')):
            require(kind == 'native' and not any(root.glob('*.enc')))
            return
        if kind == 'converted':
            stored = json.loads((root/'settings.json').read_bytes())
            require(all(stored[k] == cfg[k] for k in ('owner','session_secret','public_url')))
        reader = native_snapshot if kind=='native' and (root/(DB+'-wal')).exists() else inspect
        with reader(root) as db:
            validate(db,cfg,root,kind)
        if kind == 'converted':
            cfg['disable_background'] = True
    except Exception:
        raise RuntimeError('state: database not admitted; no automatic repair') from None


def inventory(root):
    result = {}
    require(not root.is_symlink() and root.is_dir() and root.stat().st_uid == os.geteuid())
    require(not root.stat().st_mode & 0o077)
    for path in root.iterdir():
        info = path.lstat()
        require(path.name in FILES and stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_uid == os.geteuid())
        if path.name == LOCK:
            import fcntl
            require(info.st_size == 0)
            with path.open('rb') as handle:
                fcntl.flock(handle,fcntl.LOCK_EX | fcntl.LOCK_NB)
        result[path.name] = digest(path)
    require({DB,'settings.json'} <= result.keys())
    return result


def check_dir(root,kind):
    from .connections import ConnectionSettings
    from .instance_settings import InstanceSettings
    cfg = json.loads((root/'settings.json').read_bytes())
    require(cfg.get('data_dir','/data') == '/data')
    cfg['data_dir'] = str(root)
    ConnectionSettings(cfg,root)
    InstanceSettings(cfg)
    with inspect(root) as db:
        validate(db,cfg,root,kind)


def publish(stage,target):
    # Linux renameat2(RENAME_NOREPLACE) cannot replace even an empty directory.
    import ctypes
    call = ctypes.CDLL(None, use_errno=True).renameat2
    require(call(-100,os.fsencode(stage),-100,os.fsencode(target),1) == 0)


def convert(source_dir, target_dir, *, reverse=False):
    """Copy quiesced A to new private B, or committed B to new private C."""
    stage = None
    phase = 'paths'
    try:
        source,target = Path(source_dir).absolute(),Path(target_dir).absolute()
        require(type(reverse) is bool and not os.path.lexists(target))
        require(source.resolve()==source and target.resolve()==target and source not in target.parents)
        require(source.stat().st_dev == target.parent.stat().st_dev)
        phase = 'inventory'
        before = inventory(source)
        phase = 'admission'
        check_dir(source,'converted' if reverse else 'additive')
        phase = 'staging'
        stage = Path(tempfile.mkdtemp(dir=target.parent,prefix='.state-'))
        for name in before:
            with (source/name).open('rb') as src, (stage/name).open('xb') as dst:
                os.fchmod(dst.fileno(),0o600)
                shutil.copyfileobj(src,dst)
                dst.flush()
                os.fsync(dst.fileno())
        require(inventory(stage)==before)
        phase = 'metadata'
        with closing(sqlite3.connect(stage/DB)) as db, db:
            db.execute('BEGIN IMMEDIATE')
            if reverse:
                db.execute('DROP TABLE python_bridge')
            else:
                db.execute(BRIDGE)
                db.execute('INSERT INTO python_bridge VALUES(?,?)',(before[DB],before['settings.json']))
        phase = 'verification'
        check_dir(stage,'additive' if reverse else 'converted')
        require(inventory(source)==before)
        phase = 'publication'
        publish(stage,target)
    except Exception:
        if stage is not None and stage.exists():
            shutil.rmtree(stage)
        raise RuntimeError(f'state: conversion refused during {phase}; keep service stopped') from None
