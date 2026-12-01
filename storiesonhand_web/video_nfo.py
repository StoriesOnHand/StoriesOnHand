"""Small, local XML metadata companions for newly published video files."""
from datetime import date
from contextlib import closing
import os
import re
import secrets
import sqlite3
import stat
from xml.etree.ElementTree import Element, SubElement, tostring

from .recycle_bin import parent
from .services import ServiceError


def document(item,unit):
    kind=item.get('kind')
    if kind not in ('movie','tv','anime'):
        return None
    movie=kind=='movie'
    if not movie and (type(unit.get('season')) is not int or type(unit.get('episode')) is not int
            or unit['season']<0 or unit['episode']<1 or unit.get('episodeEnd',unit['episode'])!=unit['episode']):
        return None
    root=Element('movie' if movie else 'episodedetails')
    def field(label,text,limit=500,**attributes):
        if isinstance(text,str):
            # XML 1.0 cannot represent controls or unpaired Unicode surrogates.
            cleaned=re.sub(r'[^\x09\x0a\x0d\x20-\ud7ff\ue000-\ufffd\U00010000-\U0010ffff]', '',text[:limit]).strip()
            if cleaned:
                SubElement(root,label,attributes).text=cleaned
    if movie:
        field('title',item.get('title'))
        field('plot',item.get('description'),8000)
        year=str(item.get('year',''))
        if re.fullmatch('[12][0-9]{3}',year):field('year',year)
        if type(item.get('runtime')) is int and 0<item['runtime']<1440:
            field('runtime',str(item['runtime']))
        if item.get('provider')=='tmdb' and re.fullmatch('[1-9][0-9]{0,15}',str(item.get('providerId',''))):
            field('uniqueid',str(item['providerId']),type='tmdb',default='true')
        if isinstance(item.get('genres'),list):
            for genre in item['genres'][:32]:field('genre',genre,100)
    else:
        field('title',unit.get('name'))
        field('showtitle',item.get('title'))
        field('season',str(unit['season']))
        field('episode',str(unit['episode']))
        try:aired=date.fromisoformat(unit.get('airDate'))
        except (TypeError,ValueError):aired=None
        if aired:field('aired',aired.isoformat())
    return tostring(root,encoding='utf-8',xml_declaration=True)


def enabled(db):
    row=db.execute("SELECT value FROM engine_setting WHERE key='video-write-nfo'").fetchone()
    return bool(row and row[0]=='true')


def publish(delivery, target, staged_media, payload, guard, database):
    """Publish only while the video still points to this import's staging inode."""
    relative=str(target.relative_to(delivery.root))
    sidecar=target.with_suffix('.nfo')
    stage='.storiesonhand-nfo-'+secrets.token_hex(16)+'.tmp'
    expected=staged_media.lstat()
    with parent(delivery.root,relative) as (fd,media_name):
        temporary=stage if fd is not None else target.parent/stage
        dest=sidecar.name if fd is not None else sidecar
        directory={'dir_fd':fd} if fd is not None else {}
        def check():
            delivery.check_writable(sidecar)
            if target.parent.resolve()!=target.parent:
                raise ServiceError('The video folder changed before metadata publication.')
            info=os.stat(media_name,follow_symlinks=False,**directory)
            if (not stat.S_ISREG(info.st_mode) or not os.path.samestat(info,expected)
                    or (info.st_size,info.st_mtime_ns)!=(expected.st_size,expected.st_mtime_ns)):
                raise ServiceError('The video changed before its metadata could be published.')
            if fd is not None and not os.path.samestat(os.fstat(fd),target.parent.lstat()):
                raise ServiceError('The video folder changed before metadata publication.')
        with guard(),closing(sqlite3.connect(database)) as db:
            if not enabled(db):return False
            check()
            handle=os.open(temporary,os.O_WRONLY|os.O_CREAT|os.O_EXCL|getattr(os,'O_NOFOLLOW',0),0o644,**directory)
        identity=os.fstat(handle)
        try:
            with os.fdopen(handle,'wb') as out:
                out.write(payload);out.flush();os.fsync(out.fileno())
            with guard(),closing(sqlite3.connect(database)) as db:
                if not enabled(db):return False
                check()
                if not os.path.samestat(os.stat(temporary,follow_symlinks=False,**directory),identity):
                    raise ServiceError('The staged video metadata changed.')
                link_options={'src_dir_fd':fd,'dst_dir_fd':fd} if fd is not None else {}
                try:os.link(temporary,dest,follow_symlinks=False,**link_options)
                except FileExistsError:return False
                return True
        finally:
            try:
                if os.path.samestat(os.stat(temporary,follow_symlinks=False,**directory),identity):
                    os.unlink(temporary,**directory)
            except FileNotFoundError:pass
