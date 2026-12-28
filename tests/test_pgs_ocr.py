"""Synthetic, independently authored PGS fixtures. No film or subtitle assets."""
from io import BytesIO
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from storiesonhand_web.raster import Image
from storiesonhand_web.pgs_ocr import decode_bitmap,export,images,recognize


def segment(kind,pts,value=b''):
    return b'PG'+struct.pack('>IIBH',pts*90,pts*90,kind,len(value))+value


def sample():
    # Independently drawn glyphs, no installed fonts or renderer required.
    glyphs = {
        'S': (15,16,16,14,1,1,30), 'T': (31,4,4,4,4,4,4),
        'O': (14,17,17,17,17,17,14), 'R': (30,17,17,30,20,18,17),
        'Y': (17,17,10,4,4,4,4), 'E': (31,16,16,30,16,16,31),
        ' ': (0,)*7,
    }
    width, height = 390, 52
    pixels = bytearray(width * height)
    for index, letter in enumerate('STORY TEST'):
        for y, row in enumerate(glyphs[letter]):
            for x in range(5):
                if row & (16 >> x):
                    for dy in range(5):
                        offset = (7 + y*5 + dy)*width + 10 + index*30 + x*5
                        pixels[offset:offset+5] = b'\x01'*5
    encoded=bytearray()
    for start in range(0,len(pixels),width):
        values=pixels[start:start+width]
        col=0
        while col<len(values):
            if values[col]:
                encoded.append(1);col+=1;continue
            end=col+1
            while end<len(values) and not values[end]:end+=1
            run=end-col
            encoded.extend((0,0x40|(run>>8),run&255))
            col=end
        encoded.extend((0,0))
    fixed=struct.pack('>HH',1920,1080)+b'\x10'
    composition=fixed+struct.pack('>HBBBB',1,128,0,0,1)+struct.pack('>HBBHH',1,0,0,10,10)
    cleared=fixed+struct.pack('>HBBBB',2,0,0,0,0)
    palette=bytes([0,0,0,0,128,128,0,1,255,128,128,255])
    image=struct.pack('>HBB',1,0,0xC0)+(len(encoded)+4).to_bytes(3,'big')+struct.pack('>HH',width,height)+encoded
    return (segment(0x16,1000,composition)+segment(0x14,1000,palette)+segment(0x15,1000,image)+
            segment(0x80,1000)+segment(0x16,2200,cleared)+segment(0x80,2200))


class PgsTests(unittest.TestCase):
    def test_multiple_events_keep_distinct_intervals(self):
        first = sample()
        from storiesonhand_web.pgs_ocr import segment_iterator
        second = b''.join(segment(kind, stamp+2000, bytes(data))
                          for stamp, kind, data in segment_iterator(first))
        cues = images(first + second, 0, 5000)
        self.assertEqual([(a, b) for a, b, _ in cues], [(1000, 2200), (3000, 4200)])
        self.assertEqual(decode_bitmap(*cues[0][2]), decode_bitmap(*cues[1][2]))

    def test_exact_times_and_bitmap_and_truncated_stream(self):
        raw=sample()
        start,end,bitmap=images(raw,1200,2000)[0]
        self.assertEqual((start,end),(1200,2000))
        with Image.open(BytesIO(decode_bitmap(*bitmap))) as cue:
            self.assertEqual(cue.mode,'L')
            self.assertEqual(cue.getextrema(),(0,255))
        with self.assertRaises(ValueError):images(raw[:-1],0,2500)
        with self.assertRaises(ValueError):decode_bitmap(1,1,b'\0\x40\x02',{0:255})
        with self.assertRaises(ValueError):images(raw,3000,3200)

    @unittest.skipUnless(shutil.which('ffmpeg'),'FFmpeg required for synthetic MKV')
    def test_extract_actual_embedded_pgs_and_preserve_video_bytes(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);sup=root/'fixture.sup';video=root/'fixture.mkv'
            sup.write_bytes(sample())
            subprocess.run(['ffmpeg','-v','error','-copyts','-f','lavfi','-i','color=black:s=160x90:r=1:d=4',
                '-i',str(sup),'-map','0:v','-map','1:s','-c:v','libx264','-c:s','copy',
                '-output_ts_offset','4',str(video)],
                check=True,capture_output=True,timeout=15)
            original=video.read_bytes()
            with video.open('rb') as stream,patch('storiesonhand_web.pgs_ocr.recognize',return_value='STORY TEST'):
                srt=export(stream,1,0,4,'eng')
            self.assertIn(b'00:00:01,000 --> 00:00:02,200',srt)
            with video.open('rb') as stream:
                actual = export(stream,1,0,4,'eng')
            self.assertIn(b'00:00:01,000 --> 00:00:02,200',actual)
            self.assertIn(b'STORY TEST',actual.upper())
            self.assertEqual(video.read_bytes(),original)

    def test_unsupported_layout_and_ocr_failure(self):
        from storiesonhand_web.services import ServiceError
        data = bytearray(sample())
        data[13+10] = 2
        with self.assertRaises(ValueError):
            images(bytes(data),0,4000)
        with patch('storiesonhand_web.pgs_ocr.subprocess.run',side_effect=OSError):
            with self.assertRaises(ServiceError):
                recognize(b'', 'eng', 9)

    @unittest.skipUnless(shutil.which('tesseract'),'Tesseract required for local OCR')
    def test_real_tesseract_recognizes_synthetic_pgs_text(self):
        _,_,bitmap=images(sample(),0,4000)[0]
        text=recognize(decode_bitmap(*bitmap),'eng',9)
        self.assertIn('STORY TEST',text.upper())