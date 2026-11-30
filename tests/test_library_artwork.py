"""Fictional legacy artwork recovery and current chapter readiness."""
from contextlib import closing
from pathlib import Path
import secrets,sqlite3,tempfile,unittest
from unittest.mock import Mock,patch
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_web.app import create_app
from owner_fixture import owner_proof

class Catalog:
    def cached(self,key,operation,**kwargs):return operation()
    def details(self,item):return item

class LibraryArtworkTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.addCleanup(self.temp.cleanup)
        self.config={'data_dir':self.temp.name,'public_url':'https://fictional.invalid','session_secret':secrets.token_urlsafe(40),'owner':{'username':'Fictional owner'},'disable_background':True}
        self.app=create_app(self.config,catalog=Catalog());self.client=self.app.test_client()
        self.addCleanup(lambda:self.app.extensions['video_library_work'].executor.shutdown(wait=True))
        self.db=sqlite3.connect(Path(self.temp.name)/'gather.sqlite3');self.db.row_factory=sqlite3.Row;self.addCleanup(self.db.close)
        with self.client.session_transaction(base_url=self.config['public_url']) as session:session.update(user_id=1,owner_session=owner_proof(self.config),csrf='fictional')

    def item(self,provider='hardcover',kind='book'):
        item={'provider':provider,'providerId':'123','kind':kind,'title':'Fictional artwork','ref':f'{provider}:{kind}:123','authors':['Fictional author'],'destination':'Books','cover':None}
        identity=Library(self.db).catalog(kind=kind,provider=provider,provider_id='123',title=item['title'],metadata=item)
        return identity,item

    def get(self,path):return self.client.get(path,base_url=self.config['public_url'])

    def test_reader_jpg_mime_alias_is_served_as_jpeg_and_response_closed(self):
        identity,_=self.item('suwayomi','manga');self.config['services']={'suwayomi':{'url':'https://reader.invalid'}}
        response=Mock(headers={'Content-Type':'image/jpg'},iter_content=Mock(return_value=iter([b'fictional-image'])))
        with patch.object(self.app.extensions['engine'].services,'call',return_value=response):
            with self.get(f'/api/catalog/{identity}/cover') as result:
                self.assertEqual(result.status_code,200);self.assertEqual(result.mimetype,'image/jpeg');self.assertEqual(result.data,b'fictional-image')
        response.close.assert_called_once()

    def test_legacy_book_cover_uses_exact_provider_record_and_approved_artwork_host(self):
        identity,_=self.item();row={'id':123,'title':'Fictional artwork','cached_image':{'url':'https://assets.hardcover.app/fictional.jpg'}}
        with patch('storiesonhand_web.collections.Collections.lookup_book',return_value=row) as lookup:
            result=self.get(f'/api/catalog/{identity}/cover')
        self.assertEqual(result.status_code,302);self.assertEqual(result.location,row['cached_image']['url']);self.assertEqual(lookup.call_args.args[0]['providerId'],'123')

    def test_unapproved_artwork_redirect_and_credentials_are_rejected(self):
        identity,_=self.item()
        for url in ('https://127.0.0.1/private','https://assets.hardcover.app.attacker.invalid/image','https://user:fictional@assets.hardcover.app/image','http://assets.hardcover.app/image'):
            with self.subTest(url=url),patch('storiesonhand_web.collections.Collections.lookup_book',return_value={'id':123,'title':'Fictional','cached_image':{'url':url}}):
                self.assertEqual(self.get(f'/api/catalog/{identity}/cover').status_code,404)

    def test_content_restriction_changed_during_lookup_hides_artwork(self):
        identity,_=self.item()
        def revoke(item):
            ContentPolicies(self.db).save(1,{'allowedKinds':['movie']})
            return {'id':123,'title':'Fictional','cached_image':{'url':'https://assets.hardcover.app/fictional.jpg'}}
        with patch('storiesonhand_web.collections.Collections.lookup_book',side_effect=revoke):self.assertEqual(self.get(f'/api/catalog/{identity}/cover').status_code,403)

    def test_listing_never_waits_for_artwork_and_known_monitored_chapters_can_all_be_ready(self):
        identity,_=self.item();Library(self.db).request(Principal(1,True,True),identity)
        for ready,total,expected in ((3,3,'available'),(2,3,'partial'),(0,3,'missing')):
            summary={'state':'monitoring','ready':ready,'total':total,'message':'Fictional chapter progress','progress':0}
            with self.subTest(ready=ready),patch('storiesonhand_core.acquisition.Jobs.summary',return_value=summary),patch('storiesonhand_web.collections.Collections.lookup_book',side_effect=AssertionError('Artwork must stay lazy')):
                result=self.get('/api/library').json['items'][0]
                self.assertEqual(result['availability'],expected);self.assertEqual(result['inLibrary'],bool(ready));self.assertEqual(result['cover'],f'/api/catalog/{identity}/cover')

    def test_anonymous_artwork_request_never_reaches_provider(self):
        identity,_=self.item()
        with patch('storiesonhand_web.collections.Collections.lookup_book',side_effect=AssertionError('No anonymous provider access')):
            self.assertEqual(self.app.test_client().get(f'/api/catalog/{identity}/cover',base_url=self.config['public_url']).status_code,401)

    def test_shelfmark_import_automatically_gets_a_lazy_cover_endpoint(self):
        identity,item=self.item('shelfmark');Library(self.db).request(Principal(1,True,True),identity)
        with patch('storiesonhand_web.artwork.book_cover',return_value='https://assets.hardcover.app/fictional.jpg') as cover:
            row=self.get('/api/library?page=1').json['items'][0];cover.assert_not_called();self.assertEqual(row['cover'],f'/api/catalog/{identity}/cover')
            result=self.get(row['cover']);self.assertEqual(result.status_code,302);cover.assert_called_once()

    def test_library_page_totals_and_last_page_are_explicit(self):
        for number in range(45):
            item={'kind':'book','provider':'hardcover','providerId':str(number+1),'title':f'Fictional {number}','ref':f'hardcover:book:{number+1}','authors':['Fictional Author'],'destination':'Books'}
            identity=Library(self.db).catalog(kind='book',provider='hardcover',provider_id=str(number+1),title=item['title'],metadata=item);Library(self.db).request(Principal(1,True,True),identity)
        first=self.get('/api/library?page=1').json;last=self.get('/api/library?page=99').json
        self.assertEqual((first['total'],first['totalPages'],len(first['items'])),(45,2,40));self.assertTrue(first['hasMore'])
        self.assertEqual((last['page'],len(last['items'])),(2,5));self.assertFalse(last['hasMore'])

    def test_library_totals_never_count_restricted_categories(self):
        identity,_=self.item();Library(self.db).request(Principal(1,True,True),identity);ContentPolicies(self.db).save(1,{'allowedKinds':['movie']})
        data=self.get('/api/library?page=1').json;self.assertEqual((data['total'],data['totalPages'],data['items']),(0,1,[]))

    def test_policy_revoked_during_rating_lookup_is_not_counted(self):
        identity,item=self.item('tmdb','movie');Library(self.db).request(Principal(1,True,True),identity)
        def revoke(row):
            with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:ContentPolicies(db).save(1,{'allowedKinds':['book']})
            return dict(row,usRatings=['PG'],usRatingChecked=True)
        for route in ('/api/library?page=1','/api/requests/shared?page=1'):
            ContentPolicies(self.db).save(1,{'allowedKinds':['movie'],'movieRating':'PG'})
            with patch.object(Catalog,'details',side_effect=revoke):data=self.get(route).json
            self.assertEqual((data['total'],data['items']),(0,[]))

    def test_reader_stream_rechecks_content_and_disabled_account_before_returning_image(self):
        identity,_=self.item('suwayomi','manga');self.config['services']={'suwayomi':{'url':'https://reader.invalid'}}
        for disabled in (False,True):
            ContentPolicies(self.db).save(1,{'allowedKinds':['manga']})
            def changed_stream(size):
                if disabled:
                    with self.db:self.db.execute('UPDATE gather_user SET disabled=1 WHERE id=1')
                else:ContentPolicies(self.db).save(1,{'allowedKinds':['movie']})
                yield b'fictional-image'
            response=Mock(headers={'Content-Type':'image/jpg'},iter_content=Mock(side_effect=changed_stream))
            with self.subTest(disabled=disabled),patch.object(self.app.extensions['engine'].services,'call',return_value=response):
                result=self.get(f'/api/catalog/{identity}/cover');self.assertEqual(result.status_code,403);self.assertNotEqual(result.data,b'fictional-image');response.close.assert_called_once()
