from pathlib import Path
from io import BytesIO
from zipfile import ZipFile
from PIL import Image,ImageDraw
import json,tempfile,unittest,hashlib
from unittest.mock import Mock
from storiesonhand_web.comic_pages import boundaries,paginate,verify,compact,MARKER

class ComicPagesTests(unittest.TestCase):
    def test_thin_strip_is_rejected_before_page_encoding(self):
        with tempfile.TemporaryDirectory() as directory:
            source=Path(directory)/'thin.cbz';output=Path(directory)/'output.cbz';buffer=BytesIO()
            with Image.new('RGB',(1,50000),'white') as image:image.save(buffer,format='PNG')
            with ZipFile(source,'w') as archive:archive.writestr('thin.png',buffer.getvalue())
            with self.assertRaises(ValueError):paginate(source,output)
            self.assertLess(output.stat().st_size,1024)

    def test_cancellation_and_aggregate_page_budget_precede_output(self):
        from unittest.mock import patch
        with tempfile.TemporaryDirectory() as directory:
            source=Path(directory)/'source.cbz';output=Path(directory)/'output.cbz';self.make(source)
            with self.assertRaises(ValueError):paginate(source,output,cancelled=lambda:True)
            with patch('storiesonhand_web.comic_pages.MAX_OUTPUT_PAGES',1),self.assertRaises(ValueError):paginate(source,output)
            self.assertLess(output.stat().st_size,1024)

    def test_aggregate_work_limit_stops_before_encoding_without_loading_all_images(self):
        from unittest.mock import patch
        with tempfile.TemporaryDirectory() as directory:
            source=Path(directory)/'source.cbz';output=Path(directory)/'output.cbz';self.make(source)
            with patch('storiesonhand_web.comic_pages.MAX_TOTAL_PIXELS',100_000),patch('storiesonhand_web.comic_pages.jpeg_page') as encode,self.assertRaises(ValueError):
                paginate(source,output)
            encode.assert_not_called();self.assertLess(output.stat().st_size,1024)

    def test_tall_strip_becomes_contiguous_portrait_pages_at_quiet_gutters(self):
        with Image.new('RGB',(100,1000),'white') as image:
            d=ImageDraw.Draw(image)
            for y in range(0,1000,145):d.rectangle((0,y,99,min(y+125,999)),fill=(y%255,55,150))
            cuts=boundaries(image);self.assertEqual(cuts[0],0);self.assertEqual(cuts[-1],1000)
            self.assertTrue(all(0<b-a<=190 for a,b in zip(cuts,cuts[1:])))
            self.assertTrue(all(image.getpixel((30,y))==(255,255,255) for y in cuts[1:-1]))
    def make(self,path,tall=True):
        with ZipFile(path,'w') as z:
            for number in (10,2):
                with Image.new('RGB',(100,600 if tall else 140),(number,80,120)) as image:
                    raw=BytesIO();image.save(raw,format='PNG');z.writestr(str(number)+'.png',raw.getvalue())
            z.writestr('ComicInfo.xml','<ComicInfo><Series>Example</Series><Number>1</Number><PageCount>2</PageCount><Pages><Page Image="0" Bookmark="Start"/><Page Image="1"/></Pages></ComicInfo>')
    def test_archive_pixel_integrity_order_metadata_and_idempotency(self):
        with tempfile.TemporaryDirectory() as directory:
            original=Path(directory)/'original.cbz';result=Path(directory)/'paged.cbz';self.make(original);before=original.read_bytes()
            report=paginate(original,result);self.assertGreater(report['pages'],2);self.assertTrue(verify(result));self.assertEqual(original.read_bytes(),before)
            with ZipFile(result) as z:
                plan=json.loads(z.read(MARKER));self.assertEqual(plan['sourceImages'][0]['width'],100)
                with Image.open(BytesIO(z.read(plan['pages'][0]['name']))) as image:self.assertLessEqual(max(abs(a-b) for a,b in zip(image.getpixel((0,0)),(2,80,120))),2)
                xml=z.read('ComicInfo.xml');self.assertIn(b'<Series>Example</Series>',xml);self.assertIn(f'<PageCount>{report["pages"]}</PageCount>'.encode(),xml)
            with self.assertRaises(ValueError):paginate(result,Path(directory)/'again.cbz')
    def test_normal_pages_are_not_resized_or_recompressed(self):
        with tempfile.TemporaryDirectory() as directory:
            original=Path(directory)/'original.cbz';result=Path(directory)/'paged.cbz';
            with ZipFile(original,'w') as z:
                with Image.new('RGB',(100,140),(2,80,120)) as im:
                    raw=BytesIO();im.save(raw,format='JPEG',quality=85);z.writestr('2.jpg',raw.getvalue())
            report=paginate(original,result);self.assertEqual(report['splitImages'],0)
            with ZipFile(original) as old,ZipFile(result) as new:self.assertEqual(old.read('2.jpg'),new.read('pages/000001.jpg'))
    def test_changed_page_is_detected_before_publication(self):
        with tempfile.TemporaryDirectory() as directory:
            original=Path(directory)/'original.cbz';result=Path(directory)/'paged.cbz';self.make(original);paginate(original,result)
            with ZipFile(result,'a') as z:
                plan=json.loads(z.read(MARKER));plan['pages'][0]['decodedSha256']='invalid'
                with self.assertWarns(UserWarning):z.writestr(MARKER,json.dumps(plan))
            with self.assertRaises(ValueError):verify(result)
    def test_oversized_dimensions_are_rejected(self):
        with self.assertRaises(ValueError):boundaries(Mock(size=(10000,10000)))

    def test_new_source_archive_gets_series_metadata_and_unsafe_names_are_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            source=Path(directory)/'source.cbz';result=Path(directory)/'paged.cbz'
            with ZipFile(source,'w') as z:
                with Image.new('RGB',(100,400),'white') as image:
                    raw=BytesIO();image.save(raw,format='PNG');z.writestr('1.png',raw.getvalue())
            paginate(source,result,metadata={'Series':'Example Series','Number':3})
            with ZipFile(result) as z:self.assertIn(b'<Series>Example Series</Series>',z.read('ComicInfo.xml'))
            with ZipFile(source,'a') as z:z.writestr('../escape.txt','unsafe')
            with self.assertRaises(ValueError):paginate(source,result)

    def test_jpeg_pages_have_quality_checks_full_dimensions_and_no_png_bloat(self):
        with tempfile.TemporaryDirectory() as directory:
            original=Path(directory)/'source.cbz';result=Path(directory)/'paged.cbz';self.make(original);paginate(original,result)
            with ZipFile(result) as z:
                plan=json.loads(z.read(MARKER));self.assertEqual(plan['version'],2);self.assertEqual(plan['codec'],'jpeg')
                for page in plan['pages']:
                    self.assertGreaterEqual(page['psnrDb'],40);self.assertLessEqual(page['meanError'],2)
                    with Image.open(BytesIO(z.read(page['name']))) as im:self.assertEqual(im.format,'JPEG');self.assertEqual(im.size,(page['width'],page['height']))

    def test_legacy_compaction_keeps_page_boundaries_metadata_and_source(self):
        with tempfile.TemporaryDirectory() as directory:
            original=Path(directory)/'old.cbz';result=Path(directory)/'compact.cbz';self.make(original,tall=False)
            plan={'version':1,'sourceImages':[],'pages':[]}
            with ZipFile(original,'a') as z:
                for index,name in enumerate(('2.png','10.png')):
                    with Image.open(BytesIO(z.read(name))) as image:
                        rgb=image.convert('RGB');plan['sourceImages'].append({'width':image.width,'height':image.height,'sha256':hashlib.sha256(rgb.tobytes()).hexdigest()})
                        plan['pages'].append({'name':name,'source':index,'top':0,'bottom':image.height,'width':image.width,'height':image.height})
                z.writestr(MARKER,json.dumps(plan))
            before=original.read_bytes();self.assertTrue(verify(original));compact(original,result);self.assertEqual(original.read_bytes(),before);self.assertTrue(verify(result))
            with ZipFile(result) as z,ZipFile(original) as old:
                after=json.loads(z.read(MARKER));self.assertEqual(z.read('ComicInfo.xml'),old.read('ComicInfo.xml'))
                self.assertEqual([{k:r[k] for k in ('source','top','bottom','width','height')} for r in after['pages']],[{k:r[k] for k in ('source','top','bottom','width','height')} for r in plan['pages']])
            with self.assertRaises(ValueError):compact(result,Path(directory)/'again.cbz')

    def test_invalid_quality_and_same_file_are_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            original=Path(directory)/'source.cbz';result=Path(directory)/'paged.cbz';self.make(original);before=original.read_bytes()
            with self.assertRaises(ValueError):paginate(original,original)
            self.assertEqual(original.read_bytes(),before);paginate(original,result)
            with ZipFile(result,'a') as z:
                plan=json.loads(z.read(MARKER));plan['pages'][0]['psnrDb']=0
                with self.assertWarns(UserWarning):z.writestr(MARKER,json.dumps(plan))
            with self.assertRaises(ValueError):verify(result)

if __name__=='__main__':unittest.main()
