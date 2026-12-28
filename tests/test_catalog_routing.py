"""Folder matches never guess a tag or write into a scan-only destination."""
import json
import sqlite3
import unittest

from storiesonhand_core.library import Principal
from storiesonhand_core.profiles import Profiles, library_folder


class CatalogRoutingTests(unittest.TestCase):
    def setUp(self):
        self.db=sqlite3.connect(':memory:');self.db.row_factory=sqlite3.Row
        self.addCleanup(self.db.close)
        self.profiles=Profiles(self.db)
        self.owner=Principal(1,is_admin=True)
        self.generic=self.add('Movies',[])
        self.sf=self.add('Sci-fi',['genre:878'])
        self.korean=self.add('Korean sci-fi',['genre:878','origin:KR','spoken:ko'])
        self.item={'provider':'tmdb','kind':'movie','destination':'Movies','genreIds':[878],
                   'originCountries':['KR'],'spokenLanguages':['en','ko']}

    def add(self,name,tags):
        identity=self.profiles.save_folder(self.owner,name=name,path='/library/'+name,kind='movie')
        with self.db:self.db.execute('UPDATE library_folder SET routing_tags=? WHERE id=?',(json.dumps(tags),identity))
        return identity

    def test_specific_wins_and_admin_override_has_precedence(self):
        self.assertEqual(library_folder(self.db,self.item)['id'],self.korean)
        self.assertEqual(library_folder(self.db,dict(self.item,_requestOptions={'folderId':self.generic}))['id'],self.generic)
        self.assertEqual(library_folder(self.db,dict(self.item,spokenLanguages=['en']))['id'],self.sf)
        self.assertEqual(library_folder(self.db,dict(self.item,genreIds=[]))['id'],self.generic)

    def test_tied_matches_are_not_guessed_and_scan_only_is_excluded(self):
        tie=self.add('Other folder',['genre:878','origin:KR','spoken:ko'])
        self.assertIsNone(library_folder(self.db,self.item))
        with self.db:self.db.execute('INSERT INTO library_scan_only VALUES(?)',(tie,))
        self.assertEqual(library_folder(self.db,self.item)['id'],self.korean)
        self.assertIsNone(library_folder(self.db,dict(self.item,_requestOptions={'folderId':tie})))

    def test_production_country_does_not_match_an_origin_rule(self):
        self.assertEqual(library_folder(self.db,dict(self.item,originCountries=[],productionCountries=['KR']))['id'],self.sf)
