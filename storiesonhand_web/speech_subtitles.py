"""Speech-to-SRT for a checked short clip and a configured compatible endpoint."""
import json
from io import BytesIO
import re
import wave
from .addresses import valid_url
from .caption_provider_io import fetch
from .embedded_subtitles import INPUT,run_media
from .services import ServiceError
from .subtitle_providers import MAX_FILE,SubtitleProviderError,clean_srt

MODEL=re.compile(r'[a-zA-Z0-9_.:/-]{1,120}',re.ASCII)
SAMPLE_RATE=16000
MAX_AUDIO=120*SAMPLE_RATE*2


def request(settings,method,path,*,data=None,files=None):
    if not settings.get('url'):raise ValueError('Connect an SRT-capable speech server under Connections first.')
    base=valid_url(settings['url'])
    headers={}
    if settings.get('api_key'):headers['Authorization']='Bearer '+settings['api_key']
    return fetch(method,base+path,headers=headers,form=data,audio=files['file'][1] if files else None,
                 timeout=55,read_timeout=50,limit=MAX_FILE)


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
             '-map',f'0:{index}','-vn','-sn','-dn','-t',str(seconds),'-ac','1','-ar',str(SAMPLE_RATE),
             '-af','aresample=async=1:first_pts=0','-map_metadata','-1','-c:a','pcm_s16le',
             '-fs',str(MAX_AUDIO+1),'-f','s16le','pipe:1']
    pcm=run_media(command,video,MAX_AUDIO,22)
    if len(pcm)<256 or len(pcm)%2:raise ValueError('No usable audio was available within that clip.')
    with BytesIO() as output:
        with wave.open(output,'wb') as pcm_file:
            pcm_file.setparams((1,2,SAMPLE_RATE,0,'NONE','not compressed'))
            pcm_file.writeframes(pcm)
        return output.getvalue()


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
                   files={'file':('speech-clip.wav',clip,'audio/wav')})
    with wave.open(BytesIO(clip),'rb') as frames:
        duration=min(seconds,frames.getnframes()/frames.getframerate())
    return offset_subtitles(result,start,duration)
