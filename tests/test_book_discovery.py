from contextlib import closing
import json
import sqlite3
import unittest
from unittest.mock import patch

from storiesonhand_core.library import Library,Principal
from storiesonhand_web.catalog import Catalog,CatalogUnavailable
from storiesonhand_web.books import Books,genre_rows,illustrated_format
from storiesonhand_web.collections import Collections


def row(identity=1,title='Example Book',genres=None):
    return {'id':identity,'title':title,'cached_tags':{'Genre':genres or [{'tag':'Fantasy','count':20}],
            'Content Warning':[{'tag':'Something else','count':99}]},'contributions':[{'author':{'name':'Jane Author'}}],
            'cached_image':{'url':'https://assets.hardcover.app/example.jpg'},'editions':[{'isbn_13':'9780000000000'}]}


class BookDiscoveryTests(unittest.TestCase):
    def setUp(self):self.catalog=Catalog({'hardcover_key':'test-fixture'});self.books=Books(self.catalog.config,self.catalog)

    def test_nested_genres_are_read_instead_of_dictionary_keys(self):
        item=Collections({},self.catalog).book(row())
        self.assertEqual(item['subjects'],['Fantasy']);self.assertNotIn('Content Warning',item['subjects'])

    def test_stray_comics_tag_does_not_reclassify_a_prose_novel(self):
        self.assertIsNone(illustrated_format({'Genre':[{'tag':'Classics','count':40},{'tag':'Comics','count':1}]}))
        self.assertIsNone(illustrated_format({'Genre':[{'tag':'Romance','count':100},{'tag':'Manga','count':1},{'tag':'Comics','count':2}]}))

    def test_comics_require_dominant_positive_classification(self):
        graphic=row(2,'A Graphic Novel',[{'tag':'Graphic Novels','count':20},{'tag':'Fantasy','count':15}])
        manga=row(3,'A Manga',[{'tag':'Manga','count':40},{'tag':'Comics','count':10}])
        prose=row(1,'The Prose Novel',[{'tag':'Classics','count':40},{'tag':'Comics','count':1}])
        self.assertEqual([item['title'] for item in self.books.items([prose,graphic,manga],'comic')],['A Graphic Novel'])
        self.assertEqual([item['title'] for item in self.books.items([prose,graphic,manga],'book')],['The Prose Novel'])

    def test_book_and_audiobook_browse_reuse_public_metadata_cache(self):
        with patch.object(self.books.api,'hardcover',return_value={'books':[row()]}) as api:
            a=self.books.browse('book');b=self.books.browse('audiobook')
        self.assertEqual(api.call_count,1);self.assertEqual(a[0]['kind'],'book');self.assertEqual(b[0]['kind'],'audiobook')

    def test_search_uses_full_supported_fields_without_fragile_sort(self):
        def query(text,variables):
            if 'queryType' in variables:
                self.assertNotIn('sort',variables);self.assertEqual(len(variables['fields'].split(',')),5)
                return {'search':{'results':json.dumps({'hits':[{'document':{'id':'2'}},{'document':{'id':'1'}}]})}}
            return {'books':[row(1,'One'),row(2,'Two')]}
        with patch.object(self.books.api,'hardcover',side_effect=query):items=self.books.search('Example','book')
        self.assertEqual([item['title'] for item in items],['Two','One'])

    def test_rejected_or_malformed_search_is_not_a_successful_empty_result(self):
        for result in ({'search':{'results':None,'error':'rejected'}},{'search':{'results':'broken'}},
                       {'search':{'results':{'hits':[]},'error':'rejected'}},{'search':{'results':{'hits':[None]}}},
                       {'search':{'results':[{'document':{'id':1}}]*25}},{'search':{'results':{'hits':[{'id':'9'*100}]}}}):
            with patch.object(self.books.api,'hardcover',return_value=result):
                with self.assertRaises(CatalogUnavailable):self.books.search('Example','book')

    def test_provider_failure_uses_open_library_fallback(self):
        with patch('storiesonhand_web.books.Books.search',side_effect=CatalogUnavailable()),patch.object(self.catalog,'openlibrary_search',return_value=[{'title':'Fallback'}]) as fallback:
            self.assertEqual(self.catalog.book_search('Example')[0]['title'],'Fallback');fallback.assert_called_once()

    def test_work_identity_and_request_are_preserved_across_providers(self):
        with closing(sqlite3.connect(':memory:')) as db:
            library=Library(db)
            old=library.catalog(kind='book',provider='openlibrary',provider_id='OL1W',title='Example Book',metadata={'authors':['Jane Author'],'ref':'openlibrary:book:OL1W'})
            request=library.request(Principal(1,True),old)
            item=self.books.items([row()],'book')[0]
            current=library.catalog(kind=item['kind'],provider=item['provider'],provider_id=item['providerId'],title=item['title'],metadata=item)
            self.assertEqual(current,old);self.assertEqual(library.request(Principal(1,True),current),request)
            saved=json.loads(db.execute('SELECT metadata FROM catalog WHERE id=?',(old,)).fetchone()[0])
            self.assertEqual(saved['ref'],'openlibrary:book:OL1W');self.assertEqual(saved['metadataSource'],{'provider':'hardcover','providerId':'1'})

    def test_ambiguous_same_author_titles_are_not_silently_merged(self):
        with closing(sqlite3.connect(':memory:')) as db:
            library=Library(db)
            for identity in ('OL1W','OL2W'):library.catalog(kind='book',provider='openlibrary',provider_id=identity,title='Collected Poems',metadata={'authors':['Jane Author']})
            identity=library.catalog(kind='book',provider='hardcover',provider_id='3',title='Collected Poems',metadata={'authors':['Jane Author']})
            self.assertEqual(db.execute('SELECT count(*) FROM catalog').fetchone()[0],3)
