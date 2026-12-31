"""Read bounded, single-object PGS cues and OCR them without touching the video.

PGS consists of timed palette, bitmap, composition and end segments as described
by the Blu-ray HDMV format. The decoder below only handles documented simple
cues. An unsupported layout is an error, never a guessed timestamp.
"""
import math
import re
import struct
import subprocess
import tempfile
import time

from .raster import codec, vips

from .embedded_subtitles import INPUT,run_media
from .services import ServiceError
from .subtitle_providers import clean_srt

MAX_SUP=20*1024**2
MAX_PIXELS=2_000_000
MAX_CUES=16


def segment_iterator(data):
    offset=0
    while offset<len(data):
        if len(data)-offset<13 or data[offset:offset+2]!=b'PG':
            raise ValueError('The PGS segment header is incomplete.')
        ticks,_,kind,size=struct.unpack_from('>IIBH',data,offset+2)
        offset+=13;end=offset+size
        if end>len(data):raise ValueError('The PGS segment is incomplete.')
        yield ticks//90,kind,memoryview(data)[offset:end]
        offset=end


def decode_bitmap(width,height,encoded,palette):
    if not width or not height or width*height>MAX_PIXELS:raise ValueError('The PGS bitmap exceeds the supported size.')
    pixels=bytearray();cursor=0;column=0;lines=0
    while cursor<len(encoded):
        color=encoded[cursor];cursor+=1;run=1
        if not color:
            if cursor>=len(encoded):raise ValueError('The PGS pixel run is incomplete.')
            marker=encoded[cursor];cursor+=1
            if not marker:
                if column not in (0,width) or lines>=height:
                    raise ValueError('The PGS scanline is invalid.')
                if not column:pixels.extend(b'\xff'*width)
                column=0;lines+=1;continue
            run=marker&63
            if marker&64:
                if cursor>=len(encoded):raise ValueError('The PGS pixel run is incomplete.')
                run=(run<<8)|encoded[cursor];cursor+=1
            if marker&128:
                if cursor>=len(encoded):raise ValueError('The PGS palette index is missing.')
                color=encoded[cursor];cursor+=1
        if run<1 or column+run>width or lines>=height:
            raise ValueError('The PGS pixel run exceeds its bitmap.')
        pixels.extend(bytes([palette.get(color,255)])*run);column+=run
    if len(pixels)!=width*height or not (lines==height or (lines==height-1 and column==width)):
        raise ValueError('The PGS bitmap is incomplete.')
    return cue_png(width, height, bytes(pixels))


def double_axis(rows, length):
    """2x Lanczos-3 at pixel centres, renormalized over available edge pixels."""
    filters = []
    for x in range(2 * length):
        centre = x / 2 - .25
        weights = []
        for i in range(max(0, math.ceil(centre-3)), min(length, math.ceil(centre+3))):
            t = math.pi * (i-centre)
            weights.append((i, math.sin(t)*math.sin(t/3)*3/(t*t)))
        total = sum(w for _, w in weights)
        filters.append([(i, round(w/total * 2**22)) for i, w in weights])
    for row in rows:
        yield bytes(min(255, max(0, (sum(row[i]*w for i, w in taps) + 2**21) >> 22))
                    for taps in filters)


@codec
def cue_png(width, height, pixels):
    rows = [pixels[i:i+width] for i in range(0, len(pixels), width)]
    bounds = [(y, width-len(row.lstrip(b'\xff')), len(row.rstrip(b'\xff')))
              for y, row in enumerate(rows) if row.strip(b'\xff')]
    if not bounds:
        raise ValueError('The PGS bitmap contains no readable pixels.')
    left = min(b[1] for b in bounds)
    right = max(b[2] for b in bounds)
    rows = [row[left:right] for row in rows[bounds[0][0]:bounds[-1][0]+1]]
    if len(rows) < 50 and right-left <= 2000:
        columns = zip(*double_axis(rows, right-left))
        rows = list(map(bytes, zip(*double_axis(columns, len(rows)))))
    w, h = len(rows[0])+24, len(rows)+24
    border = b'\xff'*12
    margin = b'\xff'*(12*w)
    data = margin + b''.join(border+row+border for row in rows) + margin
    return vips.Image.new_from_memory(data, w, h, 1, 'uchar').pngsave_buffer(keep=0)


def images(data,start_ms,end_ms):
    if not data or len(data)>MAX_SUP:raise ValueError('The PGS stream exceeds the supported size.')
    objects={};palettes={};composition=None;active=None;output=[];previous=-1
    for index,(stamp,kind,part) in enumerate(segment_iterator(data)):
        if index>=32000:raise ValueError('The PGS stream contains too many segments.')
        if kind==0x16:
            if len(part)<11 or stamp<previous or composition is not None:
                raise ValueError('The PGS composition timing is invalid.')
            if part[7]==0x80:objects.clear();palettes.clear()
            previous=stamp
            count=part[10]
            selection=struct.unpack_from('>H',part,11)[0] if count==1 and len(part)>=19 and not part[14]&0x80 else None
            composition=(stamp,count,part[9],selection)
        elif kind==0x14:
            if len(part)<2 or (len(part)-2)%5 or len(part)>1282:
                raise ValueError('The PGS palette is invalid.')
            palette=palettes.setdefault(part[0],{})
            for pixel,y,_,_,alpha in struct.iter_unpack('>BBBBB',part[2:]):
                palette[pixel]=255-(y*alpha//255)
        elif kind==0x15:
            if len(part)<4:raise ValueError('The PGS object is incomplete.')
            identity=struct.unpack_from('>H',part)[0]
            flags=part[3];first=bool(flags&128);end=bool(flags&64)
            if first:
                if len(part)<11 or len(objects)>=12 and identity not in objects:
                    raise ValueError('The PGS object cannot be buffered.')
                declared=int.from_bytes(part[4:7],'big')-4
                width,height=struct.unpack_from('>HH',part,7)
                if not 0<declared<=MAX_PIXELS or not 0<width*height<=MAX_PIXELS:
                    raise ValueError('The PGS object exceeds supported bounds.')
                objects[identity]=(width,height,declared,bytearray(),False)
            if identity not in objects:raise ValueError('The PGS object begins with a continuation.')
            width,height,declared,pixels,complete=objects[identity]
            payload=part[11:] if first else part[4:]
            if complete or len(pixels)+len(payload)>declared:
                raise ValueError('The PGS object length is invalid.')
            pixels.extend(payload)
            if end:
                if len(pixels)!=declared:raise ValueError('The PGS object is truncated.')
                objects[identity]=(width,height,declared,pixels,True)
        elif kind==0x80 and composition is not None:
            stamp,count,palette_key,identity=composition;composition=None
            if active is not None:
                began,bitmap=active
                if stamp>began and stamp>start_ms and began<end_ms:
                    if bitmap is None:raise ValueError('This window uses an unsupported multi-object or cropped PGS cue.')
                    output.append((max(began,start_ms),min(stamp,end_ms),bitmap))
                    if len(output)>MAX_CUES:raise ValueError('Choose a shorter window with no more than 16 image cues.')
                active=None
            if stamp>=end_ms:break
            if not count:continue
            if identity is None or identity not in objects or palette_key not in palettes:
                active=(stamp,None)
                continue
            width,height,_,encoded,complete=objects[identity]
            if not complete:raise ValueError('The displayed PGS bitmap is incomplete.')
            # Keep the compact object until it actually overlaps the selected window.
            active=(stamp,(width,height,encoded,dict(palettes[palette_key])))
    if active is not None and active[0]<end_ms:
        raise ValueError('The final visible PGS cue has no confirmed end time.')
    if not output:raise ValueError('No supported image cues were found within this window.')
    return output


def timestamp(milliseconds):
    seconds,ms=divmod(milliseconds,1000);minutes,seconds=divmod(seconds,60);hours,minutes=divmod(minutes,60)
    return f'{hours:02}:{minutes:02}:{seconds:02},{ms:03}'


def installed_languages():
    """Only expose usable model codes. Tesseract also prints its local path."""
    with tempfile.TemporaryFile() as output:
        try:
            run=subprocess.run(['tesseract','--list-langs'],stdout=output,
                               stderr=subprocess.DEVNULL,timeout=4)
        except (OSError,subprocess.TimeoutExpired):
            return []
        output.seek(0)
        data=output.read(32769)
    if run.returncode or len(data)>32768:return []
    codes=data.decode('utf-8',errors='replace').splitlines()
    return sorted({code for code in codes if code not in ('osd','equ')
                   and re.fullmatch('[a-z]{3}(?:_[a-z]{3,4})?',code)})


def recognize(png,language,timeout):
    try:
        with tempfile.TemporaryFile() as result:
            done=subprocess.run(['tesseract','stdin','stdout','-l',language,'--psm','6'],
                                input=png,stdout=result,stderr=subprocess.DEVNULL,timeout=timeout)
            if done.returncode:raise ServiceError('Tesseract could not read this cue. Check the installed OCR language.')
            result.seek(0);raw=result.read(8193)
    except (OSError,subprocess.TimeoutExpired):
        raise ServiceError('Local OCR is not available or exceeded its time limit.') from None
    if len(raw)>8192:raise ServiceError('OCR returned too much text for one cue.')
    text=' '.join(raw.decode('utf-8',errors='replace').split())
    if not text:raise ServiceError('OCR could not read one of the image cues. Try a different window or language.')
    return text


def export(video,index,start,seconds,language):
    if not re.fullmatch('[a-z]{3}(?:_[a-z]{3,4})?',language):raise ValueError('Choose an installed Tesseract language code.')
    # A sparse video may need a longer probe to resolve the container's start PTS.
    # Keep the existing input allocation, probe-byte, protocol and wall-time bounds.
    command=['ffmpeg','-v','error','-nostdin','-copyts','-start_at_zero',*INPUT[:-2],
             '-analyzeduration','5000000','-i','fd:','-map',f'0:{index}',
             '-vn','-an','-dn','-c:s','copy','-to',str(start+seconds+20),
             '-fs',str(MAX_SUP+1),'-f','sup','pipe:1']
    try:data=run_media(command,video,MAX_SUP,25)
    except ServiceError:
        raise ServiceError('PGS packets needed for this window exceeded the read limit or could not be read. Try an earlier interval or a shorter video.') from None
    pairs=images(data,start*1000,(start+seconds)*1000)
    deadline=time.monotonic()+35
    cues=[]
    for number,(begin,end,bitmap) in enumerate(pairs,1):
        remaining=deadline-time.monotonic()
        if remaining<1:raise ServiceError('OCR exceeded its time limit. Try a smaller caption window.')
        caption=recognize(decode_bitmap(*bitmap),language,min(9,remaining))
        cues.append(f'{number}\n{timestamp(begin)} --> {timestamp(end)}\n{caption}')
    return clean_srt(('\n\n'.join(cues)+'\n').encode('utf-8'))
