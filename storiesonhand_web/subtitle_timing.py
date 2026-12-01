"""Bounded timing changes for new SRT downloads; existing sidecars are kept."""
from fractions import Fraction
import re
from textwrap import TextWrapper
from .subtitle_providers import clean_srt

FPS={'23.976':Fraction(24000,1001),'24':Fraction(24),'25':Fraction(25),'29.97':Fraction(30000,1001),'30':Fraction(30)}
STAMP=r'\d{2}:\d{2}:\d{2},\d{3}'


def validate(value):
    if not isinstance(value, dict):
        raise ValueError('Check the subtitle adjustment fields.')
    timing = dict(value)
    layout = timing.pop('captionLayout', 'source')
    if layout not in ('source', 'spacing', 'wrap32', 'wrap42'):
        raise ValueError('Choose a supported caption layout.')
    settings = validate_timing(timing)
    if layout != 'source':
        settings['captionLayout'] = layout
    return settings


def validate_timing(value):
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
    layout = options.get('captionLayout', 'source')
    wrapper = None
    if layout in ('wrap32', 'wrap42'):
        wrapper = TextWrapper(width=int(layout[4:]), break_long_words=False, break_on_hyphens=False)
    output=[]
    for block in text.strip().split('\n\n'):
        lines = block.split('\n')
        lines[1] = re.sub(STAMP, stamp, lines[1])
        if layout != 'source':
            # Each source line may designate a new speaker. Wrap only within
            # individual lines and retain nonbreaking spaces and entire words.
            captions = []
            for line in lines[2:]:
                line = re.sub(r'[ \t]+', ' ', line).strip(' ')
                if line:
                    captions.extend(wrapper.wrap(line) if wrapper else [line])
            lines[2:] = captions
        output.append('\n'.join(lines))
    return clean_srt(('\n\n'.join(output)+'\n').encode('utf-8'))


def review_samples(before, after):
    """Choose corresponding cues, preferring visible text changes for review."""
    original = clean_srt(before).decode('utf-8').rstrip().split('\n\n')
    adjusted = after.decode('utf-8').rstrip().split('\n\n')
    first = []
    changed = []
    for number, (source, result) in enumerate(zip(original, adjusted), 1):
        old = source.split('\n', 2)
        new = result.split('\n', 2)
        if len(first) < 3 or old[2] != new[2]:
            pair = [{'number': number, 'timing': part[1], 'text': part[2][:300]} for part in (old, new)]
            if len(first) < 3:
                first.append(pair)
            if old[2] != new[2]:
                changed.append(pair)
                if len(changed) == 3:
                    break
    preview = changed or first
    return [p[0] for p in preview], [p[1] for p in preview]
