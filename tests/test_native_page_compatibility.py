"""Original fictional primary-page shapes; never fetch chapters or images live."""
from pathlib import Path
from io import BytesIO
from zipfile import ZipFile
from unittest.mock import patch
import tempfile,unittest
from storiesonhand_web.raster import Image
from storiesonhand_web.native_reading import NativeReading,Document,series_url,series_key
from storiesonhand_web.native_chapters import NativeChapters
from storiesonhand_web.services import ServiceError

FIXTURES=Path(__file__).parent/'fixtures'/'native-reading'
WEBTOON='https://www.webtoons.com/en/canvas/fictional-sky-ledger/list?title_no=987654321'
TOONILY='https://toonily.com/serie/fictional-lantern-voyage/'


def html(name):return (FIXTURES/(name+'.html')).read_text(encoding='utf-8')
def item(source,url):return {'nativeSource':{'source':source,'url':url,'key':series_key(source,url)}}


class NativePageCompatibilityTests(unittest.TestCase):
    def setUp(self):self.reader=NativeReading({'native_reading_sources':['toonily','webtoon']})

    def test_mobile_canvas_links_relative_navigation_and_last_page(self):
        with patch.object(self.reader,'fetch',side_effect=[html('webtoon-list-page1'),html('webtoon-list-page2')]) as fetch:
            first=self.reader.chapters(item('webtoon',WEBTOON),1)
            second=self.reader.chapters(item('webtoon',WEBTOON),2)
        self.assertEqual([chapter['number'] for chapter in first['items']],[1,2]);self.assertTrue(first['hasMore'])
        self.assertEqual(first['items'][1]['name'],'The second letter')
        self.assertEqual([chapter['number'] for chapter in second['items']],[3]);self.assertFalse(second['hasMore'])
        self.assertTrue(fetch.call_args.args[0].endswith('&page=2'))

    def test_legacy_toonily_series_and_chapter_links_normalize_to_one_identity(self):
        self.assertEqual(series_url(TOONILY.replace('/serie/','/webtoon/')),('toonily',TOONILY))
        with patch.object(self.reader,'fetch',side_effect=[html('toonily-series'),html('toonily-chapters')]) as fetch:
            result=self.reader.chapters(item('toonily',TOONILY),allow_mature=True)
        self.assertEqual([chapter['number'] for chapter in result['items']],[1,1.5,2]);self.assertFalse(result['hasMore'])
        self.assertEqual(result['items'][2]['name'],'Chapter 2 - Arrival')
        self.assertEqual(result['items'][2]['url'],TOONILY+'chapter-2/')
        self.assertTrue(fetch.call_args.kwargs['post'])
        with patch.object(self.reader,'fetch',return_value=html('toonily-series')):
            resolved=self.reader.resolve(TOONILY,allow_mature=True)
        self.assertEqual(resolved['nativeSource']['key'],series_key('toonily',TOONILY))

    def test_lazy_image_variants_preserve_order_and_ignore_advertisements(self):
        chapter=self.reader.chapter_identity('toonily',TOONILY,TOONILY+'chapter-1/')
        with patch.object(self.reader,'fetch',return_value=html('toonily-reader')):
            images=self.reader.images(chapter,allow_mature=True)
        self.assertEqual(images,['https://data.tnlycdn.com/fictional/lantern/first.jpg','https://data.tnlycdn.com/fictional/lantern/second.jpg'])

    def test_challenge_page_never_falls_back_to_chapter_post_or_other_source(self):
        with patch.object(self.reader,'fetch',return_value=html('access-challenge')) as fetch,self.assertRaises(ServiceError):
            self.reader.chapters(item('toonily',TOONILY),allow_mature=True)
        self.assertEqual(fetch.call_count,1)
        with patch.object(self.reader,'fetch',return_value=html('access-challenge')),self.assertRaises(ServiceError):self.reader.resolve(TOONILY,True)

    def test_pagination_requires_the_same_verified_parent(self):
        first=html('webtoon-list-page1')
        for replacement in ('https://private.invalid/list?title_no=987654321&page=2','?title_no=1&page=2','?title_no=987654321&page=0'):
            changed=first.replace('?title_no=987654321&amp;page=2',replacement)
            with patch.object(self.reader,'fetch',return_value=changed):self.assertFalse(self.reader.chapters(item('webtoon',WEBTOON))['hasMore'])

    def test_repeated_previous_page_stops_before_cataloging_it_as_a_later_page(self):
        with patch.object(self.reader,'fetch',return_value=html('webtoon-list-page1')),self.assertRaises(ServiceError):self.reader.chapters(item('webtoon',WEBTOON),2)

    def test_conflicting_episode_identity_is_never_resolved_by_first_link(self):
        first=html('webtoon-list-page1')
        duplicate='<li class="_episodeItem"><a href="/en/canvas/fictional-sky-ledger/different-first/viewer?title_no=987654321&amp;episode_no=1">A conflicting first chapter</a></li>'
        with patch.object(self.reader,'fetch',return_value=first+duplicate),self.assertRaises(ServiceError):self.reader.chapters(item('webtoon',WEBTOON))

    def test_nested_title_text_keeps_the_publisher_word_order(self):
        document=Document('<h1>Fictional <span>Lantern</span> Voyage</h1>')
        self.assertEqual(next(node.text() for node in document.nodes() if node.tag=='h1'),'Fictional Lantern Voyage')

    def test_hidden_gate_template_does_not_override_public_viewer_images(self):
        chapter=self.reader.chapter_identity('toonily',TOONILY,TOONILY+'chapter-1/')
        with patch.object(self.reader,'fetch',return_value='<div id="age_gate" hidden>Inactive template</div>'+html('toonily-reader')):
            self.assertEqual(len(self.reader.images(chapter,allow_mature=True)),2)
        with patch.object(self.reader,'fetch',return_value='<form id="age_gate">Verify age</form>'+html('toonily-reader')),self.assertRaises(ServiceError):self.reader.images(chapter,allow_mature=True)

    def test_webtoon_empty_search_uses_public_ranking_and_canvas_cards(self):
        page='<ul class="challenge_lst"><li><a href="'+WEBTOON+'"><span class="subj">Fictional Sky Ledger</span></a></li></ul>'
        with patch.object(self.reader,'fetch',return_value=page) as fetch:
            self.assertEqual(len(self.reader.search('','webtoon')),1)
        self.assertEqual(fetch.call_args.args[0],'https://www.webtoons.com/en/ranking/trending')

    def test_fictional_primary_reader_page_runs_through_checked_archive_generation(self):
        chapter=self.reader.chapter_identity('toonily',TOONILY,TOONILY+'chapter-1/')
        with patch.object(self.reader,'fetch',return_value=html('toonily-reader')):images=self.reader.images(chapter,allow_mature=True)
        pictures=[]
        for color in ('#7da9cd','#f4d188'):
            output=BytesIO()
            with Image.new('RGB',(128,256),color) as picture:picture.save(output,format='JPEG')
            pictures.append(output.getvalue())
        with tempfile.TemporaryDirectory() as directory,patch.object(self.reader,'fetch',side_effect=pictures) as fetch:
            path=Path(directory)/'fictional.cbz'
            NativeChapters.archive(self.reader,chapter,images,path,{'title':'Fictional Lantern Voyage','kind':'manhwa'},lambda:False,lambda n:None)
            self.assertEqual(fetch.call_count,2)
            with ZipFile(path) as archive:
                self.assertIsNone(archive.testzip());self.assertEqual(len([n for n in archive.namelist() if n.endswith('.jpg')]),2)
                self.assertIn(chapter['url'].encode(),archive.read('ComicInfo.xml'))
