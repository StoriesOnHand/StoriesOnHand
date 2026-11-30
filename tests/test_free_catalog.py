import unittest
from unittest.mock import patch
from defusedxml import ElementTree as ET
from storiesonhand_web.free_catalog import FreeCatalog,public_license,standard_books


class CatalogFixture:
    def cached(self,key,load,**options):return load()


class FreeCatalogTests(unittest.TestCase):
    def setUp(self):self.catalog=FreeCatalog(CatalogFixture())
    def test_standard_parser_preserves_source_identity_and_real_artwork(self):
        xml='''<html><li typeof="schema:Book" about="/ebooks/example-writer/fictional-book"><a><span property="schema:name">Fictional Book</span></a><p property="schema:author"><a><span property="schema:name">Example Writer</span></a></p><img property="schema:image" src="/images/covers/example-writer_fictional-book/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/cover@2x.jpg"/></li></html>'''
        rows=standard_books(ET.fromstring(xml));self.assertEqual(rows[0]['title'],'Fictional Book');self.assertEqual(rows[0]['authors'],['Example Writer'])
        self.assertTrue(rows[0]['cover'].startswith('https://standardebooks.org/'))
        self.assertNotIn('downloadUrl',rows[0])
        hostile=xml.replace('/ebooks/example-writer/fictional-book','/ebooks/../../private')
        self.assertEqual(standard_books(ET.fromstring(hostile)),[])
    def test_archive_filters_unknown_rights_and_search_injection(self):
        data={'response':{'numFound':1000,'docs':[
            {'identifier':'fictional-film','title':'Fictional Film','licenseurl':'https://creativecommons.org/publicdomain/mark/1.0/'},
            {'identifier':'unknown','title':'Unknown','licenseurl':'All rights reserved'},
            {'identifier':'../escape','title':'Unsafe','licenseurl':'https://creativecommons.org/publicdomain/zero/1.0/'}]}}
        with patch('storiesonhand_web.free_catalog.fetch',return_value=data) as fetch:
            result=self.catalog.browse('archive','anything OR mediatype:audio')
        self.assertEqual(len(result['items']),1);self.assertEqual(result['items'][0]['id'],'archive:fictional-film')
        self.assertFalse(result['advertising']);self.assertFalse(result['subscriptionRequired']);self.assertTrue(result['hasMore'])
        query=fetch.call_args.args[1]['q'];self.assertNotIn(' OR mediatype:audio',query);self.assertIn('mediatype:movies AND',query)
    def test_rights_links_cannot_be_spoofed(self):
        for url in ('https://creativecommons.org.evil.invalid/publicdomain/zero/1.0/','https://user@creativecommons.org/publicdomain/zero/1.0/','https://creativecommons.org:bad/publicdomain/zero/1.0/','https://creativecommons.org/licenses/by-nc/4.0/','https://creativecommons.org/publicdomain/zero/1.0/?token=anything'):
            self.assertIsNone(public_license(url))
        self.assertIsNotNone(public_license('http://creativecommons.org/licenses/by/4.0/'))
    def test_gutenberg_excludes_copyrighted_and_unknown_records(self):
        books=[{'id':1,'title':'Fictional','copyright':False,'media_type':'Text','authors':[]},
               {'id':2,'copyright':True,'media_type':'Text'},{'id':3,'copyright':None,'media_type':'Text'}]
        with patch('storiesonhand_web.free_catalog.fetch',return_value={'results':books,'count':3,'next':'https://not-followed.invalid'}):
            result=self.catalog.browse('gutenberg')
        self.assertEqual([r['id'] for r in result['items']],['gutenberg:1']);self.assertTrue(result['hasMore'])
    def test_bounds_and_sources_are_enforced(self):
        for source,query,page,language in [('commercial','',1,'en'),('archive','x'*151,1,'en'),('standard','',0,'en'),('standard','',1,'../')]:
            with self.assertRaises(ValueError):self.catalog.browse(source,query,page,language)
    def test_featured_remains_available_without_network(self):
        with patch('storiesonhand_web.free_catalog.fetch',side_effect=AssertionError('Network not expected')):
            self.assertEqual(len(self.catalog.browse('featured')['items']),10)
