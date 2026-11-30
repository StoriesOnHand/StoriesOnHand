"""Bounded timing changes for new SRT downloads; existing sidecars are kept."""
from fractions import Fraction
import re
from .subtitle_providers import clean_srt

FPS={'23.976':Fraction(24000,1001),'24':Fraction(24),'25':Fraction(25),'29.97':Fraction(30000,1001),'30':Fraction(30)}
STAMP=r'\d{2}:\d{2}:\d{2},\d{3}'


def validate(value):
    if not isinstance(value,dict) or set(value)!={'offsetMs','fromFps','toFps'}:raise ValueError('Check the subtitle timing fields.')
    if type(value['offsetMs']) is not int or not -600000<=value['offsetMs']<=600000:raise ValueError('Choose a subtitle delay between −600 and 600 seconds.')
    first,last=value['fromFps'],value['toFps']
    if not isinstance(first,str) or not isinstance(last,str) or not ((first==last=='same') or (first in FPS and last in FPS)):raise ValueError('Choose both the subtitle and video frame rates, or keep both unchanged.')
    return dict(value)


def adjust(content,value):
    options=validate(value);text=clean_srt(content).decode('utf-8')
    ratio=Fraction(1) if options['fromFps']=='same' else FPS[options['fromFps']]/FPS[options['toFps']]
    def stamp(match):
        h,m,s,ms=map(int,re.split('[:,]',match[0]));total=((h*60+m)*60+s)*1000+ms
        total=round(total*ratio)+options['offsetMs']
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
