"""Export a text subtitle stream by index from a checked local video handle."""
import json
import os
import subprocess
import tempfile

from .services import ServiceError
from .subtitle_languages import subtitle_language
from .subtitle_providers import MAX_FILE, SubtitleProviderError, clean_srt

MAX_VIDEO=100*1024**3
TEXT={'ass','ssa','subrip','mov_text','webvtt','text'}
FORMATS='mov,matroska,webm,avi'
INPUT=['-max_alloc','33554432','-protocol_whitelist','fd','-format_whitelist',FORMATS,'-probesize','2000000','-analyzeduration','2000000']


def run_media(command,video,limit,timeout):
    video.seek(0)
    with tempfile.TemporaryFile() as out:
        try:
            result=subprocess.run(command,stdin=video,stdout=out,stderr=subprocess.DEVNULL,timeout=timeout)
            if result.returncode or os.fstat(out.fileno()).st_size>limit:
                raise ServiceError('This subtitle track could not be read within the export limit.')
            out.seek(0)
            return out.read(limit+1)
        except (OSError,subprocess.TimeoutExpired):
            raise ServiceError('Embedded subtitles could not be read. Check FFmpeg or choose a smaller video.') from None


def track_choices(video):
    command=['ffprobe','-v','error',*INPUT,'-select_streams','s','-show_entries',
             'stream=index,codec_name:stream_tags=language:stream_disposition=forced,hearing_impaired,comment','-of','json','fd:']
    try:
        raw=json.loads(run_media(command,video,192000,12))
        rows=raw.get('streams',[])
        if not isinstance(rows,list) or len(rows)>100:raise ValueError()
        return [{'index':row['index'],'codec':row['codec_name'],'language':subtitle_language(row.get('tags',{}).get('language')),
                 'forced':row.get('disposition',{}).get('forced')==1,
                 'commentary':row.get('disposition',{}).get('comment')==1,
                 'hearingImpaired':row.get('disposition',{}).get('hearing_impaired')==1,
                 'exportable':row['codec_name'] in TEXT}
                for row in rows if type(row.get('index')) is int and 0<=row['index']<1024 and isinstance(row.get('codec_name'),str)]
    except (ValueError,TypeError,AttributeError):
        raise ServiceError('The embedded subtitle list is invalid or too large.') from None


def extract(video,track):
    command=['ffmpeg','-v','error','-nostdin','-threads','1',*INPUT,'-i','fd:',
             '-map',f'0:{track["index"]}','-vn','-an','-dn','-map_metadata','-1','-c:s','srt',
             '-fs',str(MAX_FILE+1),'-f','srt','pipe:1']
    try:return clean_srt(run_media(command,video,MAX_FILE,25))
    except SubtitleProviderError:
        raise ServiceError('The selected stream did not produce a valid SRT within the export limit.') from None
