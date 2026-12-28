"""Public bibliographic fixtures, never a copy of a household's library."""
import copy
import json
from pathlib import Path
import unittest
from unittest.mock import patch

from storiesonhand_core.bibliographies import PUBLISHER_SERIES
from storiesonhand_web.collections import Collections
from tests.test_collection_requests import CachedCatalog


class PublisherSeriesTests(unittest.TestCase):
    def setUp(self):
        self.rows=json.loads((Path(__file__).parent/'fixtures/house_of_night_catalog.json').read_text(encoding='utf-8'))['rows']
        self.item={'kind':'book','provider':'hardcover','providerId':'165884','ref':'hardcover:book:165884',
            'title':'Marked','authors':['P. C. Cast','Kristin Cast']}
        self.option={'ref':'hardcover:series:2716','title':'House of Night','type':'book_series'}

    def plan(self,rows=None,item=None,option=None,total=12):
        resolver=Collections({},CachedCatalog());rows=self.rows if rows is None else rows;calls=[]
        def fetch(query,variables):
            calls.append(variables['offset'])
            return {'series':[{'primary_books_count':total,'book_series':rows[variables['offset']:variables['offset']+25]}]}
        with patch.object(resolver,'options',return_value=[option or self.option]),patch.object(resolver,'hardcover',side_effect=fetch):
            result=resolver.resolve(item or self.item,(option or self.option)['ref'])
        return result,calls

    def test_real_catalog_shape_resolves_exactly_twelve_main_novels_across_pages(self):
        plan,calls=self.plan()
        self.assertEqual(calls,[0,25]);self.assertTrue(plan['complete']);self.assertEqual(plan['expectedCount'],12)
        self.assertEqual([m['title'] for m in plan['members']],PUBLISHER_SERIES[self.option['ref']]['titles'])
        self.assertEqual([m['seriesPosition'] for m in plan['members']],list(range(1,13)))
        self.assertEqual(len({m['providerId'] for m in plan['members']}),12)
        self.assertEqual(plan['missingPositions'],[]);self.assertEqual(plan['conflictingPositions'],[])
        self.assertTrue(plan['bibliographySource'].startswith('https://us.macmillan.com/'))

    def test_missing_latter_six_are_not_fabricated_or_reported_complete(self):
        plan,_=self.plan([r for r in self.rows if r['position'] is not None and r['position']<=6])
        self.assertFalse(plan['complete']);self.assertEqual(len(plan['members']),6)
        self.assertEqual(plan['expectedCount'],12);self.assertEqual(plan['missingPositions'],list(range(7,13)))

    def test_same_title_wrong_author_does_not_fill_missing_volume(self):
        rows=copy.deepcopy(self.rows)
        wrong=copy.deepcopy(next(r for r in rows if r['book']['title']=='Revealed'))
        wrong['book']['id']=999999;wrong['book']['contributions']=[{'author':{'name':'Unrelated Author'}}]
        rows.append(wrong)
        plan,_=self.plan(rows)
        self.assertFalse(plan['complete']);self.assertEqual(plan['missingPositions'],[11])

    def test_wrong_root_author_cannot_activate_publisher_override(self):
        plan,_=self.plan(item=dict(self.item,authors=['Unrelated Author']))
        self.assertFalse(plan['complete']);self.assertNotIn('bibliographySource',plan)

    def test_series_name_alone_cannot_activate_override_on_an_unrelated_provider_id(self):
        plan,_=self.plan(option=dict(self.option,ref='hardcover:series:999'))
        self.assertTrue(plan['complete']);self.assertNotIn('bibliographySource',plan)

    def test_audio_collection_keeps_kind_and_real_work_identity(self):
        plan,_=self.plan(item=dict(self.item,kind='audiobook',ref='hardcover:audiobook:165884'))
        self.assertTrue(plan['complete']);self.assertTrue(all(m['kind']=='audiobook' for m in plan['members']))

    def test_open_library_origin_is_preserved_instead_of_requesting_a_duplicate_marked(self):
        item=dict(self.item,provider='openlibrary',providerId='OL1W',ref='openlibrary:book:OL1W')
        plan,_=self.plan(item=item)
        self.assertEqual(plan['members'][0]['ref'],'openlibrary:book:OL1W');self.assertTrue(plan['complete'])

    def test_house_of_night_does_not_require_a_publisher_exception(self):
        with patch.dict(PUBLISHER_SERIES,{},clear=True):plan,_=self.plan()
        self.assertTrue(plan['complete']);self.assertEqual(len(plan['members']),12)
        self.assertNotIn('bibliographySource',plan)
