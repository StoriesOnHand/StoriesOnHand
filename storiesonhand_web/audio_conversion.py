"""Opt-in conversion of verified audiobook parts without touching the originals."""
from contextlib import ExitStack, contextmanager
import hashlib
import math
import os
from pathlib import Path
import re
import stat
import subprocess
import tempfile
import time

from storiesonhand_core.languages import ALIASES, language
from .library_delivery import component
from .services import ServiceError
from .storage import require_free


def ordered_parts(files, records):
    if not 1 <= len(files) == len(records) <= 75:
        raise ServiceError('Conversion supports up to 75 verified audiobook parts.')
    parts = []
    for path, record in zip(files, records):
        # This mode does not re-encode an already packaged M4B. The engine
        # validates original requested track totals and identity before calling.
        if path.suffix.lower() not in ('.mp3','.flac'):
            raise ServiceError('Choose MP3 or FLAC source parts for conversion.')
        fmt = record.get('format',{})
        duration = float(fmt.get('duration') or 0)
        if not math.isfinite(duration) or not .25 <= duration <= 30*3600:
            raise ServiceError('A source part has no usable duration.')
        tags = {str(key).casefold():str(value) for key,value in fmt.get('tags',{}).items()}
        track = re.fullmatch(r'([0-9]{1,3})(?:/[0-9]{1,3})?',tags.get('track',''))
        disc = re.fullmatch(r'([0-9]{1,3})(?:/[0-9]{1,3})?',tags.get('disc','1'))
        if len(files)>1 and (not track or not disc or not int(track[1]) or not int(disc[1])):
            raise ServiceError('Conversion needs explicit disc and track order. Disable conversion to keep these parts as provided.')
        order = (int(disc[1]) if disc else 1,int(track[1]) if track else 1)
        stream = next((v for v in record.get('streams',[]) if v.get('codec_type')=='audio'),{})
        parts.append((order,path,duration,stream.get('channels')==1))
    if len({p[0] for p in parts})!=len(parts):
        raise ServiceError('Conversion found duplicate track numbers. The originals were kept.')
    discs={}
    for (disc,track),_,_,_ in parts:discs.setdefault(disc,[]).append(track)
    if len(parts)>1 and (sorted(discs)!=list(range(1,len(discs)+1)) or
            any(sorted(tracks)!=list(range(1,len(tracks)+1)) for tracks in discs.values())):
        raise ServiceError('Conversion requires complete consecutive disc and track numbers. The originals were kept.')
    return sorted(parts)


def signature(info):
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns


def tag(value,maximum):
    return ''.join(c for c in str(value)[:maximum] if c.isprintable())


@contextmanager
def pinned_destination(root,destination):
    flags=os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW
    fd=os.open('/',flags)
    try:
        if not destination.is_relative_to(root):raise ServiceError('The conversion destination is outside the approved library.')
        for index,name in enumerate(destination.parts[1:],1):
            if index>=len(root.parts):
                try:
                    os.mkdir(name,0o755,dir_fd=fd)
                    os.fsync(fd)
                except FileExistsError:pass
            try:child=os.open(name,flags,dir_fd=fd)
            except OSError:raise ServiceError('The conversion destination is not an approved, direct library folder.') from None
            os.close(fd);fd=child
        yield fd
    finally:os.close(fd)


def convert(engine, delivery, destination, job, item, files, records, snapshots, cancelled, guard):
    """Create and publish one checked M4B under the ordinary import guard."""
    parts=ordered_parts(files,records)
    if os.name!='posix' or not Path('/proc/self/fd').is_dir():
        raise ServiceError('Audiobook conversion requires the Linux container. Disable conversion to import the original files.')
    if not destination.is_relative_to(delivery.folder(item,direct=True)) or destination.resolve()!=destination:
        raise ServiceError('The conversion destination is not an approved, direct library folder.')
    with pinned_destination(delivery.direct_root(),destination) as directory_fd:
        return encode(engine,delivery,destination,job,item,parts,snapshots,cancelled,guard,directory_fd)


def encode(engine,delivery,destination,job,item,parts,snapshots,cancelled,guard,directory_fd):
    from .engine import JobChanged
    directory_root=Path('/proc/self/fd')/str(directory_fd)
    total=sum(p[2] for p in parts)
    if total>30*3600:raise ServiceError('The conversion limit is 30 hours per audiobook.')
    mono=all(p[3] for p in parts);channels=1 if mono else 2;bitrate=64_000 if mono else 112_000
    maximum=min(int(item['_readingProfile']['maximumGB']*1024**3),int(total*bitrate/8*1.35)+4*1024**2)
    if maximum<total*bitrate/8:
        raise ServiceError('The converted recording would exceed the audiobook size limit.')
    target=destination/delivery.filename(Path(component(item['title'])+'.m4b'),item,dict(job))
    visible=directory_root/target.name
    require_free(engine.config,directory_root,maximum,'the converted audiobook')

    def current():
        if engine.stop.is_set() or cancelled and cancelled():
            raise JobChanged('Audiobook conversion stopped. The original files were kept.')

    with tempfile.TemporaryDirectory(prefix='.stories-audio-',dir=directory_root) as directory, ExitStack() as stack:
        current()
        stages=Path(directory)
        ffmetadata=stages/'chapters.txt'
        markers=[';FFMETADATA1']
        elapsed=0.0
        for index,(_,_,duration,_) in enumerate(parts,1):
            end=elapsed+duration
            markers.extend(('[CHAPTER]','TIMEBASE=1/1000',f'START={round(elapsed*1000)}',
                            f'END={round(end*1000)}',f'title=Part {index:02d}'))
            elapsed=end
        ffmetadata.write_text('\n'.join(markers)+'\n',encoding='utf8')
        cmd=['ffmpeg','-nostdin','-v','error','-xerror','-n','-filter_complex_threads','1']
        opened=[directory_fd]
        for _,path,_,_ in parts:
            fd=os.open(path,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK)
            stack.callback(os.close,fd);observed=os.fstat(fd)
            if not stat.S_ISREG(observed.st_mode) or signature(observed)!=signature(snapshots[path]):
                raise ServiceError('An audiobook part changed during conversion. The originals were kept.')
            opened.append(fd)
            cmd+=['-protocol_whitelist','file','-threads','1','-f',path.suffix.lower()[1:],'-i',f'/proc/self/fd/{fd}']
        shape='mono' if mono else 'stereo'
        filters=[f'[{i}:a:0]aresample=44100,aformat=sample_rates=44100:channel_layouts={shape}[a{i}]' for i in range(len(parts))]
        filters+=[''.join(f'[a{i}]' for i in range(len(parts)))+f'concat=n={len(parts)}:v=0:a=1[out]']
        output=stages/'verified.m4b'
        cmd+=['-protocol_whitelist','file','-f','ffmetadata','-i',str(ffmetadata),'-filter_complex',';'.join(filters),
              '-map','[out]','-map_chapters',str(len(parts)),'-map_metadata',str(len(parts)),'-c:a','aac','-threads','1','-ac',str(channels),
              '-b:a',str(bitrate),'-fs',str(maximum),'-movflags','+faststart',
              '-metadata','title='+tag(item['title'],500),'-metadata','album='+tag(item['title'],500)]
        authors=tag(', '.join(tag(value,150) for value in item.get('authors',[])[:10]),400)
        if authors:cmd+=['-metadata','artist='+authors,'-metadata','album_artist='+authors]
        lang=language(item.get('_language',{}).get('language') or item.get('language'))
        packed=next((code for code,value in ALIASES.items() if value==lang and re.fullmatch('[a-z]{3}',code)),None)
        if packed:cmd+=['-metadata:s:a:0','language='+packed]
        cmd+=['-f','mp4',str(output)]
        started=time.monotonic()
        try:
            with subprocess.Popen(cmd,stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,pass_fds=tuple(opened)) as process:
                try:
                    while process.poll() is None:
                        current()
                        if time.monotonic()-started>1800:raise ServiceError('Audiobook conversion exceeded 30 minutes. The original files were kept.')
                        try:process.wait(timeout=1)
                        except subprocess.TimeoutExpired:pass
                finally:
                    if process.poll() is None:process.kill();process.wait(timeout=10)
                if process.returncode:raise ServiceError('The audiobook could not be converted. Import the original files or review their format.')
        except OSError:raise ServiceError('FFmpeg could not start audiobook conversion.') from None
        current()
        inspected=engine.validate_file(output,'audiobook',item,inherit_fds=(directory_fd,))
        measured=float(inspected.get('format',{}).get('duration') or 0)
        if not math.isfinite(measured) or abs(total-measured)>max(1.5,min(10,total*.01)):
            raise ServiceError('The converted audiobook did not match the expected duration.')
        with output.open('rb') as stream:os.fsync(stream.fileno())
        stamp=output.lstat()
        if not stat.S_ISREG(stamp.st_mode) or not 0<stamp.st_size<=maximum:
            raise ServiceError('The converted audiobook output did not meet the size limit.')
        existing=None
        if os.path.lexists(visible):
            existing=visible.lstat()
            if not stat.S_ISREG(existing.st_mode) or existing.st_size!=stamp.st_size:
                raise ServiceError('A different audiobook already uses this filename. It was kept.')
            existing_fd=os.open(target.name,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK,dir_fd=directory_fd)
            with os.fdopen(existing_fd,'rb') as old,output.open('rb') as new:
                if (signature(os.fstat(old.fileno()))!=signature(existing) or
                        hashlib.file_digest(old,'sha256').digest()!=hashlib.file_digest(new,'sha256').digest()):
                    raise ServiceError('A different audiobook already uses this filename. It was kept.')
        current()
        with guard():
            delivery.check_writable(target)
            if (not destination.is_relative_to(delivery.folder(item,direct=True)) or destination.resolve()!=destination or
                    not os.path.samestat(destination.stat(),os.fstat(directory_fd))):
                raise ServiceError('The conversion destination changed. Nothing was published.')
            for _,path,_,_ in parts:
                if signature(path.lstat())!=signature(snapshots[path]):raise ServiceError('A source part changed. Nothing was published.')
            if signature(output.lstat())!=signature(stamp):raise ServiceError('The verified audiobook changed before publication.')
            if existing:
                if signature(visible.lstat())!=signature(existing):raise ServiceError('The converted destination changed. It was kept.')
            else:
                try:
                    os.link(str(output.relative_to(directory_root)),target.name,
                            src_dir_fd=directory_fd,dst_dir_fd=directory_fd,follow_symlinks=False)
                    os.fsync(directory_fd)
                except FileExistsError:raise ServiceError('An audiobook with the converted name arrived while encoding. It was kept.') from None
        return [str(target.relative_to(delivery.root))]
