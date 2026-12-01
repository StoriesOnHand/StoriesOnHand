"""Bounded timing changes for new SRT downloads; existing sidecars are kept."""
from fractions import Fraction
import re
from .subtitle_providers import clean_srt

FPS={'23.976':Fraction(24000,1001),'24':Fraction(24),'25':Fraction(25),'29.97':Fraction(30000,1001),'30':Fraction(30)}
STAMP=r'\d{2}:\d{2}:\d{2},\d{3}'


def validate(value):
    if isinstance(value,dict) and set(value)=={'anchors'}:
        points=value['anchors']
        if (not isinstance(points,list) or len(points)!=2 or
                any(not isinstance(point,list) or len(point)!=2 or
                    any(type(ms) is not int or not 0<=ms<172800000 for ms in point) for point in points)):
            raise ValueError('Enter two subtitle times and their matching video times.')
        (start,video_start),(end,video_end)=points
        if end-start<1000 or video_end-video_start<1000:
            raise ValueError('Choose two cues at least one second apart, in playback order.')
        ratio=Fraction(video_end-video_start,end-start)
        if not Fraction(1,2)<=ratio<=2:
            raise ValueError('The correction is too large. Check the times or choose a closer subtitle release.')
        return {'anchors':points}
    if not isinstance(value,dict) or set(value)!={'offsetMs','fromFps','toFps'}:raise ValueError('Check the subtitle timing fields.')
    if type(value['offsetMs']) is not int or not -600000<=value['offsetMs']<=600000:raise ValueError('Choose a subtitle delay between −600 and 600 seconds.')
    first,last=value['fromFps'],value['toFps']
    if not isinstance(first,str) or not isinstance(last,str) or not ((first==last=='same') or (first in FPS and last in FPS)):raise ValueError('Choose both the subtitle and video frame rates, or keep both unchanged.')
    return dict(value)


def adjust(content,value):
    options=validate(value);text=clean_srt(content).decode('utf-8')
    if 'anchors' in options:
        (start,video_start),(end,video_end)=options['anchors']
        ratio=Fraction(video_end-video_start,end-start)
        offset=video_start-ratio*start
    else:
        ratio=Fraction(1) if options['fromFps']=='same' else FPS[options['fromFps']]/FPS[options['toFps']]
        offset=options['offsetMs']
    def stamp(match):
        h,m,s,ms=map(int,re.split('[:,]',match[0]));total=((h*60+m)*60+s)*1000+ms
        total=round(total*ratio+offset)
        if not 0<=total<48*60*60*1000:raise ValueError('This timing change moves a cue outside the supported range. Choose a smaller delay.')
        seconds,ms=divmod(total,1000);minutes,s=divmod(seconds,60);h,m=divmod(minutes,60)
        return f'{h:02}:{m:02}:{s:02},{ms:03}'
    output=[]
    for block in text.strip().split('\n\n'):
        lines=block.splitlines();lines[1]=re.sub(STAMP,stamp,lines[1]);output.append('\n'.join(lines))
    return clean_srt(('\n\n'.join(output)+'\n').encode('utf-8'))


def sample(content):
    blocks=clean_srt(content).decode('utf-8').strip().split('\n\n')
    return [{'timing':parts[1],'text':'\n'.join(parts[2:])[:300]} for block in blocks[:3] if len(parts:=block.splitlines())>=3]
