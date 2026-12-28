"""Explicit per-client download paths; remote syntax never becomes a local path."""
from pathlib import Path,PurePosixPath,PureWindowsPath
import hashlib,json,re
from .services import ServiceError

CLIENTS=('sabnzbd','qbittorrent')

def remote_path(value):
    if not isinstance(value,str) or not 1<=len(value)<=1200 or any(ord(c)<32 for c in value):raise ValueError('Enter an absolute completed-download folder.')
    windows=bool(re.match(r'^[A-Za-z]:',value) or value.startswith(('\\\\','//')))
    path=PureWindowsPath(value) if windows else PurePosixPath(value)
    if not path.is_absolute() or '..' in path.parts or (not windows and '\\' in value):raise ValueError('Enter an absolute completed-download folder without traversal.')
    return path,windows

def relative_remote(path,root):
    value,windows=remote_path(path);base,root_windows=remote_path(root)
    if windows!=root_windows:raise ValueError('The file is outside this client’s completed-download folder.')
    parts=value.parts;prefix=base.parts
    compare=lambda values:tuple(v.casefold() for v in values) if windows else tuple(values)
    if compare(parts[:len(prefix)])!=compare(prefix):raise ValueError('The file is outside this client’s completed-download folder.')
    return parts[len(prefix):]

def defaults(config):
    options=config.get('engine',{})
    return str(PurePosixPath(options.get('client_media_root','/data'))/'downloads'),str(options.get('downloads_root','/downloads'))

def validate_mapping(config,remote,local):
    remote_path(remote)
    if not isinstance(local,str) or not 1<=len(local)<=1200 or any(ord(c)<32 for c in local):raise ValueError('Use a folder inside the app’s completed-download mount.')
    base=defaults(config)[1];native_windows=bool(Path(base).drive)
    path=PureWindowsPath(local) if native_windows else PurePosixPath(local)
    root=PureWindowsPath(base) if native_windows else PurePosixPath(base)
    if not path.is_absolute() or '..' in path.parts or (not native_windows and '\\' in local) or not path.is_relative_to(root):raise ValueError('Use a folder inside the app’s completed-download mount.')
    return str(remote_path(remote)[0]),str(path)

def manual_source_mounts(config):
    options=config.get('engine',{})
    downloads=Path(defaults(config)[1]).resolve()
    roots={'downloads':downloads}
    value=options.get('manual_import_root','/imports')
    if not isinstance(value,str) or not Path(value).is_absolute():return roots
    staging=Path(value)
    protected=[downloads,*[Path(options.get(key,default)).resolve() for key,default in
                           (('library_root','/library'),('existing_root','/existing'),('test_library','/testing'))]]
    if staging.is_symlink() or not staging.is_dir():return roots
    staging=staging.resolve()
    if all(not staging.is_relative_to(path) and not path.is_relative_to(staging) for path in protected):
        roots['staging']=staging
    return roots

def fingerprint(config):
    values=[defaults(config),config.get('engine',{}).get('manual_import_root','/imports'),{client:{k:v for k,v in config.get('download_clients',{}).get(client,{}).items() if k in ('remote_download_root','local_download_root')} for client in CLIENTS}]
    return hashlib.sha256(json.dumps(values,sort_keys=True).encode()).hexdigest()

def resolve(config,client,source):
    remote,local=defaults(config);settings=config.get('download_clients',{}).get(client,{}) if client in CLIENTS else {}
    remote=settings.get('remote_download_root',remote);local=settings.get('local_download_root',local)
    try:
        remote,local=validate_mapping(config,remote,local);relative=relative_remote(source,remote)
    except ValueError:raise ServiceError('The download path does not match this client. Check its completed-download folder mapping in Connections.') from None
    root=Path(defaults(config)[1]).resolve();mapped=Path(local).resolve();path=mapped.joinpath(*relative).resolve()
    if not mapped.is_relative_to(root) or not path.is_relative_to(mapped) or not path.is_relative_to(root):raise ServiceError('The completed download leaves the approved download mount.')
    return root,path

def job_client(job):
    client=str(job['client_id'] or '').partition(':')[0] if 'client_id' in job.keys() else None
    return 'qbittorrent' if client=='qbittorrent-shared' else client
