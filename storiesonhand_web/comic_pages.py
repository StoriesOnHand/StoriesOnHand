"""Turn tall source strips into ordinary CBZ pages without losing image rows."""
from copy import copy
from io import BytesIO
from pathlib import Path,PurePosixPath
from zipfile import ZipFile,ZIP_DEFLATED,ZIP_STORED
import hashlib,json,re,math,time,threading
from functools import wraps
from PIL import Image,ImageStat,ImageChops
from defusedxml import ElementTree as SafeET
from xml.etree import ElementTree as ET

MARKER='META-INF/storiesonhand-pages.json'
EXTENSIONS={'.jpg','.jpeg','.png','.webp'}
JPEG_QUALITY=92
MIN_PSNR=40.0
MAX_MEAN_ERROR=2.0
MAX_OUTPUT_PAGES=2000
MAX_IMAGE_PIXELS=16_000_000
# Aggregate work, not resident memory: individual images remain capped at 16 MP.
MAX_TOTAL_PIXELS=512_000_000
_codec_lock=threading.RLock()

def serialized(operation):
    @wraps(operation)
    def run(*args,**kwargs):
        with _codec_lock:return operation(*args,**kwargs)
    return run

def dimensions(width,height):
    if min(width,height)<32 or width>20000 or height>200000 or width*height>MAX_IMAGE_PIXELS:raise ValueError('Comic image dimensions exceed safe processing limits')

def checkpoint(cancelled,deadline):
    if time.monotonic()>deadline or cancelled and cancelled():raise ValueError('Comic processing was canceled or exceeded its time limit')

def rgb_page(image):
    if 'A' in image.getbands() or 'transparency' in image.info:
        rgba=image.convert('RGBA');background=Image.new('RGB',image.size,'white');background.paste(rgba,mask=rgba.getchannel('A'));rgba.close();return background
    return image.convert('RGB')

@serialized
def jpeg_page(image):
    """Full resolution, no chroma downsampling; validate every lossy encode."""
    rgb=rgb_page(image)
    try:
        for quality in (JPEG_QUALITY,95,98):
            buffer=BytesIO();rgb.save(buffer,format='JPEG',quality=quality,subsampling=0,optimize=True,progressive=True,icc_profile=image.info.get('icc_profile'))
            encoded=buffer.getvalue()
            with Image.open(BytesIO(encoded)) as result:
                decoded=result.convert('RGB');histogram=ImageChops.difference(rgb,decoded).histogram();count=rgb.width*rgb.height*3
                mse=sum((i%256)**2*n for i,n in enumerate(histogram))/count;mae=sum((i%256)*n for i,n in enumerate(histogram))/count
                psnr=10*math.log10(255**2/max(mse,1e-12));digest=hashlib.sha256(decoded.tobytes()).hexdigest();decoded.close()
            if psnr>=MIN_PSNR and mae<=MAX_MEAN_ERROR:
                return encoded,{'quality':quality,'psnrDb':round(psnr,4),'meanError':round(mae,6),'encodedSha256':hashlib.sha256(encoded).hexdigest(),'decodedSha256':digest}
        raise ValueError('JPEG page failed the quality check')
    finally:rgb.close()

def copy_jpeg(raw,image):
    decoded=image.convert('RGB')
    try:return {'quality':'original','psnrDb':999,'meanError':0,'encodedSha256':hashlib.sha256(raw).hexdigest(),'decodedSha256':hashlib.sha256(decoded.tobytes()).hexdigest()}
    finally:decoded.close()

def order(name):return [int(s) if s.isdigit() else s.casefold() for s in re.split(r'(\d+)',name)]

def boundaries(image):
    width,height=image.size
    dimensions(width,height)
    if height<=width*1.9:return [0,height]
    # A narrow horizontal sample finds quiet gutters without decoding a second
    # full-size image. Never remove margins, overlap panels, or skip pixels.
    sample=image.convert('L').resize((32,height));cuts=[0];target=round(width*1.45)
    while height-cuts[-1]>width*1.9:
        top=cuts[-1];ideal=top+target;lo=top+round(width*1.1);hi=min(height-1,top+round(width*1.75))
        candidates=[]
        for y in range(lo,hi+1,4):
            stat=ImageStat.Stat(sample.crop((0,y,32,min(height,y+3))))
            if stat.stddev[0]<=5 and (stat.mean[0]>=245 or stat.mean[0]<=10):
                candidates.append((abs(y-ideal)+stat.stddev[0]*width*.03,y))
        cuts.append(min(candidates)[1] if candidates else ideal)
    cuts.append(height);sample.close();return cuts

@serialized
def paginate(source,destination,metadata=None,*,cancelled=None,max_seconds=120):
    """Write a separate validated candidate. Caller decides when to publish it."""
    if Path(source).resolve()==Path(destination).resolve():raise ValueError('Use a separate candidate file')
    deadline=time.monotonic()+max_seconds
    with ZipFile(source) as original,ZipFile(destination,'w') as output:
        if MARKER in original.namelist():raise ValueError('This archive is already paginated')
        if any('..' in PurePosixPath(i.filename).parts or PurePosixPath(i.filename).is_absolute() or '\\' in i.filename for i in original.infolist()):raise ValueError('Unsafe comic archive path')
        images=sorted((i for i in original.infolist() if Path(i.filename).suffix.lower() in EXTENSIONS),key=lambda i:order(i.filename))
        if not images or len(images)>5000 or sum(i.file_size for i in original.infolist())>1024**3:raise ValueError('Comic archive exceeds pagination limits')
        planned=0;pixels=0
        for entry in images:
            checkpoint(cancelled,deadline)
            if entry.file_size>64*1024**2:raise ValueError('Comic image exceeds the byte limit')
            with original.open(entry) as stream,Image.open(stream) as image:
                dimensions(image.width,image.height);pixels+=image.width*image.height
                planned+=1 if image.height<=image.width*1.9 else math.ceil(image.height/max(1,round(image.width*1.1)))
                if planned>MAX_OUTPUT_PAGES or pixels>MAX_TOTAL_PIXELS:raise ValueError('Comic exceeds aggregate page or pixel limits')
        page_map={};layout=[];source_pixels=[];changed=0;page=0
        for index,entry in enumerate(images):
            checkpoint(cancelled,deadline)
            if entry.file_size>64*1024**2:raise ValueError('Comic image exceeds the byte limit')
            raw=original.read(entry)
            with Image.open(BytesIO(raw)) as opened:
                if opened.width*opened.height>32_000_000:raise ValueError('Comic image exceeds the decoding limit')
                image=opened.convert('RGBA' if 'A' in opened.getbands() else 'RGB');cuts=boundaries(image)
                source_pixels.append({'width':image.width,'height':image.height,'sha256':hashlib.sha256(image.tobytes()).hexdigest()})
                page_map[index]=[]
                for a,b in zip(cuts,cuts[1:]):
                    checkpoint(cancelled,deadline)
                    if page>=MAX_OUTPUT_PAGES:raise ValueError('Comic exceeds the output page limit')
                    page_map[index].append(page);page+=1;name=f'pages/{page:06d}'
                    name+='.jpg'
                    if len(cuts)==2 and opened.format=='JPEG':
                        encoded=raw;quality=copy_jpeg(raw,opened)
                    else:
                        with image.crop((0,a,image.width,b)) as part:encoded,quality=jpeg_page(part)
                    output.writestr(name,encoded,compress_type=ZIP_STORED)
                    if output.fp.tell()>512*1024**2:raise ValueError('Paginated comic exceeds the size limit')
                    layout.append({'name':name,'source':index,'top':a,'bottom':b,'width':image.width,'height':b-a,**quality})
                changed+=int(len(cuts)>2);image.close()
                if output.fp.tell()>512*1024**2:raise ValueError('Paginated comic exceeds the size limit')
        image_names={i.filename for i in images}
        for entry in original.infolist():
            if entry.filename in image_names or entry.filename==MARKER:continue
            if entry.file_size>16*1024**2:raise ValueError('Comic metadata exceeds limits')
            raw=original.read(entry)
            if Path(entry.filename).name.casefold()=='comicinfo.xml':
                root=SafeET.fromstring(raw);count=root.find('PageCount')
                if count is None:count=ET.SubElement(root,'PageCount')
                count.text=str(page);pages=root.find('Pages')
                if pages is not None:
                    old=list(pages);pages.clear()
                    for child in old:
                        index=int(child.get('Image','-1'))
                        for n,position in enumerate(page_map.get(index,[])):
                            item=copy(child);item.set('Image',str(position));item.set('ImageWidth',str(layout[position]['width']));item.set('ImageHeight',str(layout[position]['height']))
                            if n:item.attrib.pop('Bookmark',None);item.set('Type','Story')
                            pages.append(item)
                raw=ET.tostring(root,encoding='utf-8',xml_declaration=True)
            output.writestr(entry,raw)
        if not any(Path(i.filename).name.casefold()=='comicinfo.xml' for i in original.infolist()) and metadata:
            root=ET.Element('ComicInfo')
            for key in ('Series','Title','Number','Writer','LanguageISO'):
                if metadata.get(key) is not None:ET.SubElement(root,key).text=str(metadata[key])
            ET.SubElement(root,'PageCount').text=str(page);ET.SubElement(root,'Manga').text='No'
            output.writestr('ComicInfo.xml',ET.tostring(root,encoding='utf-8',xml_declaration=True))
        output.writestr(MARKER,json.dumps({'version':2,'codec':'jpeg','sourceImages':source_pixels,'pages':layout}),compress_type=ZIP_DEFLATED)
    checkpoint(cancelled,deadline);verify(destination,cancelled=cancelled,deadline=deadline)
    return {'sourceImages':len(images),'pages':page,'splitImages':changed}

def verify(path,*,cancelled=None,deadline=None):
    deadline=deadline if deadline is not None else time.monotonic()+120
    with ZipFile(path) as archive:
        if archive.testzip() is not None:raise ValueError('Paginated archive failed CRC validation')
        plan=json.loads(archive.read(MARKER));version=plan.get('version',1)
        if version not in (1,2) or (version==2 and plan.get('codec')!='jpeg'):raise ValueError('Unsupported comic page encoding')
        for index,original in enumerate(plan['sourceImages']):
            checkpoint(cancelled,deadline)
            digest=hashlib.sha256();height=0
            for page in (row for row in plan['pages'] if row['source']==index):
                checkpoint(cancelled,deadline)
                if page['top']!=height:raise ValueError('Comic rows are missing or duplicated')
                raw=archive.read(page['name'])
                with Image.open(BytesIO(raw)) as image:
                    decoded=image.convert('RGBA' if 'A' in image.getbands() else 'RGB')
                    if decoded.size!=(original['width'],page['bottom']-page['top']):raise ValueError('Comic dimensions changed')
                    if version==2:
                        if image.format!='JPEG' or hashlib.sha256(raw).hexdigest()!=page.get('encodedSha256') or hashlib.sha256(decoded.tobytes()).hexdigest()!=page.get('decodedSha256'):raise ValueError('JPEG page integrity changed')
                        if page.get('psnrDb',0)<MIN_PSNR or page.get('meanError',999)>MAX_MEAN_ERROR:raise ValueError('JPEG page quality is below the threshold')
                    digest.update(decoded.tobytes());decoded.close()
                height=page['bottom']
            if height!=original['height'] or (version==1 and digest.hexdigest()!=original['sha256']):raise ValueError('Comic rows or source pixels changed')
    return True

def compact(source,destination):
    """Convert the earlier PNG pagination without changing a single page boundary."""
    if Path(source).resolve()==Path(destination).resolve():raise ValueError('Use a separate candidate file')
    verify(source)
    with ZipFile(source) as original:
        plan=json.loads(original.read(MARKER))
        if plan.get('version')==2:raise ValueError('This comic already uses compact pages')
        original_names={row['name'] for row in plan['pages']};new_pages=[]
        with ZipFile(destination,'w') as output:
            for index,page in enumerate(plan['pages'],1):
                raw=original.read(page['name'])
                with Image.open(BytesIO(raw)) as image:
                    if image.format=='JPEG':encoded=raw;quality=copy_jpeg(raw,image)
                    else:encoded,quality=jpeg_page(image)
                name=f'pages/{index:06d}.jpg';output.writestr(name,encoded,compress_type=ZIP_STORED)
                new_pages.append(dict(page,name=name,**quality))
            for entry in original.infolist():
                if entry.filename not in original_names and entry.filename!=MARKER:output.writestr(entry,original.read(entry))
            plan.update(version=2,codec='jpeg',pages=new_pages);output.writestr(MARKER,json.dumps(plan),compress_type=ZIP_DEFLATED)
    verify(destination)
    return {'pages':len(new_pages),'minPsnrDb':min(p['psnrDb'] for p in new_pages),'maxMeanError':max(p['meanError'] for p in new_pages),'bytes':Path(destination).stat().st_size}
