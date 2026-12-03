"""Speech-to-SRT for a checked short clip and a configured compatible endpoint."""
import json
import re
import time

import requests
from .addresses import valid_url
from .embedded_subtitles import INPUT,run_media
from .services import ServiceError
from .subtitle_providers import MAX_FILE,SubtitleProviderError,clean_srt

MODEL=re.compile(r'[a-zA-Z0-9_.:/-]{1,120}',re.ASCII)
MAX_AUDIO=1_300_000


def request(settings,method,path,**kwargs):
    if not settings.get('url'):raise ValueError('Connect an SRT-capable speech server under Connections first.')
    base=valid_url(settings['url'])
    headers={}
    if settings.get('api_key'):headers['Authorization']='Bearer '+settings['api_key']
    try:
        with requests.Session() as client:
            client.trust_env=False
            deadline=time.monotonic()+55
            with client.request(method,base+path,headers=headers,allow_redirects=False,
                                stream=True,timeout=(3,50),**kwargs) as response:
                if response.status_code!=200:raise ServiceError('The speech server did not accept the request. Check the model and service.')
                data=bytearray()
                for block in response.iter_content(16384):
                    data.extend(block)
                    if len(data)>MAX_FILE or time.monotonic()>deadline:
                        raise ServiceError('The speech server exceeded the response limit.')
                return bytes(data)
    except requests.RequestException:
        raise ServiceError('The speech server could not be reached or exceeded its time limit.') from None


def model_id(settings):
    model=settings.get('model','whisper-1')
    if not isinstance(model,str) or not MODEL.fullmatch(model):
        raise ValueError('Enter a supported speech model ID.')
    return model


def verify(settings):
    model=model_id(settings)
    try:data=json.loads(request(settings,'GET','/models'))
    except (ValueError,RecursionError):raise ServiceError('The speech server did not list its models.') from None
    rows=data.get('data') if isinstance(data,dict) else None
    if not isinstance(rows,list) or not any(isinstance(row,dict) and row.get('id')==model for row in rows):
        raise ServiceError('The selected speech model is not installed on this server.')


def audio_tracks(video):
    cmd=['ffprobe','-v','error',*INPUT,'-select_streams','a',
         '-show_entries','stream=index:stream_tags=language:stream_disposition=comment','-of','json','fd:']
    try:
        raw=json.loads(run_media(cmd,video,96000,10))
        entries=raw.get('streams',[])
        if not isinstance(entries,list) or len(entries)>60:raise ValueError()
        return [{'index':row['index'],'language':(row.get('tags',{}).get('language') or '')[:8],
                 'commentary':row.get('disposition',{}).get('comment')==1}
                for row in entries if type(row.get('index')) is int and 0<=row['index']<1024]
    except (ValueError,TypeError,AttributeError):
        raise ServiceError('The video audio tracks could not be verified.') from None


def audio_clip(video,index,start,seconds):
    command=['ffmpeg','-v','error','-nostdin','-threads','1',*INPUT,'-ss',str(start),'-i','fd:',
             '-map',f'0:{index}','-vn','-sn','-dn','-t',str(seconds),'-ac','1','-ar','16000',
             '-map_metadata','-1','-c:a','libmp3lame','-b:a','64k','-fs',str(MAX_AUDIO+1),'-f','mp3','pipe:1']
    clip=run_media(command,video,MAX_AUDIO,22)
    if len(clip)<256:raise ValueError('No audio was available within that clip.')
    return clip


def offset_subtitles(content,start,seconds):
    def timestamp(milliseconds):
        total,ms=divmod(milliseconds,1000);minutes,second=divmod(total,60);hour,minute=divmod(minutes,60)
        return f'{hour:02}:{minute:02}:{second:02},{ms:03}'
    try:rows=clean_srt(content).decode('utf-8').strip().split('\n\n')
    except SubtitleProviderError:raise ServiceError('The speech server did not return a valid timed SRT.') from None
    output=[]
    for row in rows:
        number,timing,text=row.split('\n',2)
        shifted=[]
        for raw in timing.split(' --> '):
            hours,minutes,seconds_value,ms=map(int,re.split('[:,]',raw))
            within=((hours*60+minutes)*60+seconds_value)*1000+ms
            if within>seconds*1000+100:raise ServiceError('The speech server placed a cue outside the requested clip.')
            shifted.append(timestamp(start*1000+within))
        output.append(number+'\n'+' --> '.join(shifted)+'\n'+text)
    return ('\n\n'.join(output)+'\n').encode('utf-8')


def transcribe(settings,clip,start,seconds,language):
    fields={'model':model_id(settings),'response_format':'srt'}
    if language:fields['language']=language
    result=request(settings,'POST','/audio/transcriptions',data=fields,
                   files={'file':('speech-clip.mp3',clip,'audio/mpeg')})
    return offset_subtitles(result,start,seconds)
