"""Private, file-identity-checked audiobook streaming and resume."""
import json
import math
import os
import re
import secrets
import subprocess
import tempfile
import threading
import time

from flask import Blueprint, jsonify, request, send_file
from storiesonhand_core.privileges import active

from . import book_reader


FORMATS={'.m4b':'audio/mp4','.m4a':'audio/mp4','.mp3':'audio/mpeg','.flac':'audio/flac'}
MAX_BYTES=16*1024**3
MAX_SECONDS=48*3600
EDITION=re.compile('[0-9a-f]{64}')
REVISION=re.compile('[0-9a-f]{24}')


def choices(config,inventory,db,identity,item,principal,*,limit=120):
    if item['kind']!='audiobook':
        return {}
    return book_reader.reading_candidates(config,inventory,db,identity,item,principal,FORMATS,
                                           max_size=MAX_BYTES,limit=limit)


def natural_path(path):
    # Compare tagged tuple elements so named and numeric parts always sort.
    return tuple((0,int(p)) if p.isascii() and p.isdecimal() else (1,p.casefold())
                 for p in re.split(r'([0-9]+)',path.name))


def parts(config,inventory,connection,identity,item,principal):
    files=choices(config,inventory,connection,identity,item,principal)
    if not files:return []
    saved={row['edition']:row for row in connection.execute('''SELECT edition,position,finished,updated
        FROM native_audio_position WHERE owner_id=? AND catalog_id=?''',(principal.id,identity))}
    recent=next(iter(sorted((key for key in files if key in saved),key=lambda key:saved[key]['updated'],reverse=True)),None)
    return [{'edition':edition,'label':place[1].stem[:140],
             'started':edition in saved,'resume':edition==recent and not saved[edition]['finished']}
            for edition,place in sorted(files.items(),key=lambda pair:natural_path(pair[1][1]))]


def playback_state(connection,scope):
    row=connection.execute('SELECT position,duration,finished,revision FROM native_audio_position WHERE owner_id=? AND catalog_id=? AND edition=?',scope).fetchone()
    if not row:return {'position':0,'duration':0,'finished':False,'revision':None}
    return {**dict(row),'finished':bool(row['finished'])}


def write_values(body):
    if not isinstance(body,dict) or set(body)!={'position','duration','finished','revision'}:
        raise ValueError('Check the saved listening position.')
    position,duration=body['position'],body['duration']
    revision=body['revision']
    if (any(type(n) not in (int,float) or not 0<=n<=MAX_SECONDS or not math.isfinite(n) for n in (position,duration))
            or not 0<duration or position>duration or type(body['finished']) is not bool
            or (body['finished'] and duration-position>2)
            or (revision is not None and (not isinstance(revision,str) or not REVISION.fullmatch(revision)))):
        raise ValueError('The listening position or playback session is invalid.')
    return position,duration,body['finished'],revision


def chapters(location,edition):
    with book_reader.open_book(*location,edition,max_size=MAX_BYTES) as stream,tempfile.TemporaryFile() as output:
        # Inherit only the checked input handle. No paths, URLs, or nested
        # demuxers are opened from media metadata.
        result=subprocess.run(['ffprobe','-v','error','-protocol_whitelist','fd','-format_whitelist','mov,mp3,flac',
            '-probesize','1000000','-analyzeduration','1000000','-show_entries','chapter=start_time,end_time:chapter_tags=title',
            '-of','json','fd:'],stdin=stream,stdout=output,stderr=subprocess.DEVNULL,timeout=8)
        output.seek(0);raw=output.read(131073)
        if result.returncode or len(raw)>131072:
            raise ValueError('Could not inspect this file’s chapters.')
        data=json.loads(raw).get('chapters',[])
        if not isinstance(data,list) or len(data)>500:
            raise ValueError('This file has an unsupported chapter list.')
        chapters=[];previous=-1
        for index,row in enumerate(data,1):
            if not isinstance(row,dict):
                raise ValueError('This file has an unsupported chapter list.')
            start,end=float(row['start_time']),float(row['end_time'])
            if not 0<=start<end<=MAX_SECONDS or start<=previous:
                raise ValueError('The chapter timestamps are invalid.')
            title=row.get('tags',{}).get('title')
            title=''.join(ch for ch in title if ch.isprintable()).strip()[:120] if isinstance(title,str) else ''
            chapters.append(dict(start=start,title=title or f'Chapter {index}'))
            previous=start
        return chapters


def register(app,config,inventory,db,account,authenticated,catalog_item,catalogs):
    routes=Blueprint('native_audiobook',__name__)
    prefix='/api/catalog/<int:identity>/audio/<edition>'
    probe_slot=threading.BoundedSemaphore(1)

    def target(identity,edition):
        principal=account()
        item=catalog_item(identity)
        location=choices(config,inventory,db(),identity,item,principal).get(edition) if EDITION.fullmatch(edition) else None
        if location is None:raise PermissionError('This audiobook file is not available to your account.')
        return principal,item,location

    @routes.get(prefix+'/stream')
    @authenticated
    def stream_audio(identity,edition):
        _,item,location=target(identity,edition)
        handle=book_reader.open_book(*location,edition,max_size=MAX_BYTES)
        try:stream=handle.__enter__()
        except book_reader.READ_ERRORS:
            return jsonify(message='This audiobook changed. Reopen it from the library.'),404
        try:
            ext=location[1].suffix.lower()
            raw=os.fstat(stream.fileno())
            title=re.sub(r'[^\w -]','',item['title']).strip()[:100] or 'Audiobook'
            response=send_file(stream,mimetype=FORMATS[ext],as_attachment=request.args.get('download')=='1',
                               download_name=title+ext,conditional=False)
            response.content_length=raw.st_size
            response.make_conditional(request,accept_ranges=True,complete_length=raw.st_size)
        except BaseException:
            handle.__exit__(None,None,None)
            raise
        response.headers['Accept-Ranges']='bytes'
        response.direct_passthrough=False
        response.call_on_close(lambda:handle.__exit__(None,None,None))
        return response

    @routes.route(prefix+'/position',methods=['GET','POST'])
    @authenticated
    def audio_position(identity,edition):
        principal,_,location=target(identity,edition)
        scope=(principal.id,identity,edition);connection=db()
        if request.method=='GET':
            return jsonify(**playback_state(connection,scope))
        position,duration,finished,revision=write_values(request.get_json(silent=True))
        with connection:
            connection.execute('BEGIN IMMEDIATE')
            if not active(connection,principal):raise PermissionError()
            _,_,location=target(identity,edition)
            try:
                with book_reader.open_book(*location,edition,max_size=MAX_BYTES):pass
            except book_reader.READ_ERRORS:
                return jsonify(message='This audiobook changed. Reopen it from the library.'),404
            if playback_state(connection,scope)['revision']!=revision:
                return jsonify(message='This audiobook was updated in another player. Reload to resume there.',code='progress_changed'),409
            next_revision=secrets.token_hex(12)
            connection.execute('''INSERT INTO native_audio_position VALUES(?,?,?,?,?,?,?,?)
                ON CONFLICT(owner_id,catalog_id,edition) DO UPDATE SET position=excluded.position,duration=excluded.duration,
                finished=excluded.finished,revision=excluded.revision,updated=excluded.updated''',
                (*scope,position,duration,int(finished),next_revision,time.time_ns()))
        return jsonify(revision=next_revision)

    @routes.get(prefix+'/chapters')
    @authenticated
    def audio_chapters(identity,edition):
        _,_,location=target(identity,edition)
        def load():
            if not probe_slot.acquire(blocking=False):raise BlockingIOError()
            try:return chapters(location,edition)
            finally:probe_slot.release()
        try:
            items=catalogs.cached(('native-audio-chapters',edition),load,ttl=3600)
        except BlockingIOError:
            return jsonify(message='Another audio file is being checked. Reopen Chapters to retry.'),503
        except (*book_reader.READ_ERRORS,subprocess.TimeoutExpired,AttributeError,TypeError):
            return jsonify(message='This file’s embedded chapters could not be read.'),422
        return jsonify(items=items)

    app.register_blueprint(routes)
