import json
import unittest
from unittest.mock import patch

import test_request_visibility as fixture
from storiesonhand_core.library import Library
from storiesonhand_web.video_repair import fresh


class RepairTests(unittest.TestCase):
    tearDown = fixture.VisibilityTests.tearDown
    get = fixture.VisibilityTests.get
    base = '/api/admin/video-repair'

    def setUp(self):
        fixture.VisibilityTests.setUp(self)
        self.item = dict(kind='movie', provider='tmdb', providerId='451', title='Pilot’s Watch',
                         ref='tmdb:movie:451', description='Original', year='2025', rating=6,
                         cover='https://image.tmdb.org/t/p/w342/current.jpg', certification='PG',
                         releaseDate='2030-10-01')
        self.identity = self.save()
        self.route = self.base+'/'+str(self.identity)
        self.provider = patch('test_web.FakeCatalog.tmdb', create=True, return_value={
            'id':451,'overview':'<p>Fresh</p>','vote_average':8,'poster_path':'/new.jpg',
            'backdrop_path':'//invalid.example/image','release_date':'2000-01-01'}).start()
        self.addCleanup(patch.stopall)

    def save(self):
        return Library(self.db).catalog(kind='movie',provider='tmdb',provider_id='451',
                                        title=self.item['title'],metadata=self.item.copy())

    def read(self):
        return json.loads(self.db.execute('SELECT metadata FROM catalog WHERE id=?',(self.identity,)).fetchone()[0])

    def post(self, data, admin=True, csrf=True):
        return (self.admin if admin else self.member).post(self.route,json=data,base_url='https://gather.test',
            headers={'X-CSRF-Token':'fixture'} if csrf else {})

    def test_boundaries(self):
        self.assertEqual(self.get(self.base+'?q=Pilot').status_code,403)
        self.assertEqual(self.post({'preview':True},False).status_code,403)
        self.assertEqual(self.post({'preview':True},csrf=False).status_code,403)
        self.provider.assert_not_called()
        self.assertEqual(self.get(self.base+'?q=Pilot%27s',True).json['items'][0]['id'],self.identity)
        self.provider.return_value={'id':999,'overview':'Incorrect'}
        self.assertEqual(self.post({'preview':True}).status_code,400)

    def test_only_selected_fields_and_empty_refresh(self):
        original=self.read()
        data=self.post({'preview':True}).json
        self.assertEqual(set(data['changes']),{'cover','description','rating'})
        self.assertEqual(self.read(),original)
        token=data['preview']
        self.assertEqual(self.post({'preview':token,'fields':['releaseDate']}).status_code,400)
        self.assertEqual(self.post({'preview':'bad','fields':['cover']}).status_code,400)
        change={'preview':token,'fields':['description','cover']}
        self.assertEqual(self.post(change).status_code,200)
        self.assertEqual(self.read(),dict(original,description='Fresh',cover='https://image.tmdb.org/t/p/w342/new.jpg'))
        self.assertEqual(self.post(change).status_code,409)
        self.provider.assert_called_once_with('movie/451')
        self.item.update(cover=None,description='')
        self.save()
        self.assertEqual(self.read()['description'],'Fresh')
        self.assertTrue(self.read()['cover'].endswith('/new.jpg'))

    def test_keyless_identity(self):
        item=dict(provider='cinemeta',providerId='tt1234567',kind='movie')
        with patch('storiesonhand_web.keyless.fetch',return_value={'meta':{
                'id':'tt1234567','name':'Test','type':'movie','description':'Example'}}) as fetch:
            self.assertEqual(fresh(None,item)['description'],'Example')
            fetch.return_value['meta']['id']='tt1234568'
            with self.assertRaises(ValueError):
                fresh(None,item)
