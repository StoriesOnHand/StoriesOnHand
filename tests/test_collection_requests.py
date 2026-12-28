from contextlib import closing
import json
from pathlib import Path
import secrets
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

from storiesonhand_core.accounts import Accounts
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.library import Library,Principal
from storiesonhand_web.app import create_app
from storiesonhand_web.collections import Collections
from storiesonhand_web.engine import Engine
from owner_fixture import owner_proof


def book(number):
    return {'kind':'book','provider':'openlibrary','providerId':f'OL{number}W','title':f'Book {number}',
            'authors':['Jane Author'],'ref':f'openlibrary:book:OL{number}W','destination':'Books'}


class CachedCatalog:
    def cached(self,key,operation,**options):return operation()
    def details(self,item):return item
    def search(self,q,kind,allow_mature=False):return {'items':[book(1)],'providers':[]}
    def discover(self,kind,allow_mature=False):return [book(1)]


class ResolverTests(unittest.TestCase):
    def setUp(self):self.resolver=Collections({},CachedCatalog())

    def test_series_fetches_all_pages_and_preserves_originating_work(self):
        root={'id':1,'title':'Book 1','contributions':[{'author':{'id':2,'name':'Jane Author'}}],
              'featured_book_series':{'series':{'id':9,'name':'Example Series','primary_books_count':30}}}
        calls=[]
        def query(text,variables):
            calls.append(variables)
            if 'GetSeriesBooks' not in text:return {'books':[root]}
            rows=[{'position':i,'book':{'id':i,'title':f'Book {i}','contributions':[{'author':{'name':'Jane Author'}}]}} for i in range(variables['offset']+1,min(variables['offset']+26,31))]
            return {'series':[{'primary_books_count':30,'book_series':rows}]}
        with patch.object(self.resolver,'lookup_book',return_value=root),patch.object(self.resolver,'hardcover',side_effect=query):
            plan=self.resolver.resolve(book(1),'hardcover:series:9')
        self.assertTrue(plan['complete']);self.assertEqual(len(plan['members']),30)
        self.assertEqual(plan['members'][0]['ref'],book(1)['ref'])
        self.assertEqual([v['offset'] for v in calls],[0,25])

    def test_twelve_book_series_cannot_be_reported_complete_with_six(self):
        option={'ref':'hardcover:series:9','title':'Series','type':'book_series'}
        rows=[{'position':i,'book':{'id':i,'title':f'Book {i}','contributions':[{'author':{'name':'Jane Author'}}]}} for i in range(1,7)]
        with patch.object(self.resolver,'options',return_value=[option]),patch.object(self.resolver,'hardcover',return_value={'series':[{'primary_books_count':12,'book_series':rows}]}):
            plan=self.resolver.resolve(book(1),option['ref'])
        self.assertFalse(plan['complete']);self.assertEqual(plan['expectedCount'],12);self.assertEqual(len(plan['members']),6)

    def test_duplicate_position_or_novella_is_not_a_missing_main_volume(self):
        option={'ref':'hardcover:series:9','title':'Series','type':'book_series'}
        rows=[{'position':p,'book':{'id':i,'title':str(i),'contributions':[{'author':{'name':'Jane Author'}}]}} for i,p in enumerate([1,1,1.5,3],1)]
        with patch.object(self.resolver,'options',return_value=[option]),patch.object(self.resolver,'hardcover',return_value={'series':[{'primary_books_count':3,'book_series':rows}]}):
            plan=self.resolver.resolve(book(1),option['ref'])
        self.assertFalse(plan['complete']);self.assertEqual([m['seriesPosition'] for m in plan['members']],[3])

    def test_unrelated_collection_cannot_be_fetched_by_forged_ref(self):
        with patch.object(self.resolver,'options',return_value=[]),patch.object(self.resolver,'hardcover') as remote:
            with self.assertRaises(ValueError):self.resolver.resolve(book(1),'hardcover:series:999')
        remote.assert_not_called()

    def test_oversized_catalog_stops_before_fetching_every_page(self):
        from storiesonhand_web.catalog import CatalogUnavailable
        option={'ref':'hardcover:author:9','title':'Author','type':'author'}
        with patch.object(self.resolver,'options',return_value=[option]),patch.object(self.resolver,'hardcover',return_value={'authors':[{'contributions_aggregate':{'aggregate':{'count':2000}},'contributions':[]}]}) as remote:
            with self.assertRaises(CatalogUnavailable):self.resolver.resolve(book(1),option['ref'])
        self.assertEqual(remote.call_count,1)


class GroupTests(unittest.TestCase):
    def setUp(self):
        self.db=sqlite3.connect(':memory:');self.db.row_factory=sqlite3.Row;self.lib=Library(self.db)
        self.members=[self.lib.catalog(kind='book',provider='openlibrary',provider_id=f'OL{i}W',title=f'Book {i}',metadata=book(i)) for i in range(1,13)]
        self.owner=Principal(1,True,True)

    def tearDown(self):self.db.close()

    def group(self,owner=None,**changes):
        options=dict(root_catalog_id=self.members[0],source_ref='hardcover:series:9',title='Twelve books',members=self.members,expected_count=12,source_complete=True)
        return self.lib.request_group(owner or self.owner,**dict(options,**changes))

    def test_full_group_request_is_idempotent(self):
        a,first=self.group();b,second=self.group()
        self.assertEqual(a,b);self.assertEqual(first,second);self.assertEqual(len(first),12)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],12)

    def test_incomplete_source_requires_explicit_known_only_intent(self):
        with self.assertRaises(ValueError):self.group(members=self.members[:6],source_complete=False)
        group,ids=self.group(members=self.members[:6],source_complete=False,allow_partial=True)
        self.assertEqual(len(ids),6)
        row=self.db.execute('SELECT source_complete FROM collection c JOIN collection_request g ON g.collection_id=c.id WHERE g.id=?',(group,)).fetchone()
        self.assertEqual(row[0],0)

    def test_failure_rolls_back_the_whole_group(self):
        with self.assertRaises(ValueError):self.group(members=[*self.members[:-1],99999])
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],0)
        self.assertEqual(self.db.execute('SELECT count(*) FROM collection_request').fetchone()[0],0)

    def test_group_delete_preserves_preexisting_and_other_users_requests(self):
        original=self.lib.request(self.owner,self.members[0])
        group,ids=self.group();other=self.lib.request(Principal(2,True),self.members[1])
        jobs=Jobs(self.db);job=jobs.enqueue(ids[1],self.members[1]);jobs.enqueue(other,self.members[1]);jobs.update(job,state='downloading',client_id='client-fixture')
        self.assertTrue(self.lib.delete_group(self.owner,group))
        self.assertIsNotNone(self.db.execute('SELECT id FROM request WHERE id=?',(original,)).fetchone())
        self.assertIsNotNone(self.db.execute('SELECT id FROM request WHERE id=?',(other,)).fetchone())
        self.assertEqual(self.db.execute('SELECT detached FROM acquisition_job WHERE id=?',(job,)).fetchone()[0],0)

    def test_other_user_cannot_delete_a_group(self):
        group,_=self.group()
        with self.assertRaises(PermissionError):self.lib.delete_group(Principal(2,True),group)

    def test_account_linking_preserves_groups_and_memberships(self):
        accounts=Accounts(self.db,{'username':'owner'});source=accounts.external('plex','server','member','Member')['id']
        target,_=self.group();self.group(Principal(source,True))
        accounts.merge(self.owner,target_id=1,source_ids=[source])
        self.assertEqual(self.db.execute('SELECT count(*) FROM collection_request').fetchone()[0],1)
        self.assertEqual(self.db.execute('SELECT count(*) FROM collection_request_member WHERE group_id=?',(target,)).fetchone()[0],12)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request WHERE owner_id=1').fetchone()[0],12)

    def test_collection_queue_recovers_in_bounded_batches_without_duplicates(self):
        members=[self.lib.catalog(kind='book',provider='openlibrary',provider_id=f'OL{i}W',title=f'Book {i}',metadata=book(i)) for i in range(1,46)]
        self.group(members=members,expected_count=45)
        jobs=Jobs(self.db);engine=Engine({},CachedCatalog())
        engine.enqueue_collections(self.db)
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)
        jobs.set_enabled(True)
        engine.enqueue_collections(self.db)
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],20)
        restarted=Engine({},CachedCatalog())
        restarted.enqueue_collections(self.db);restarted.enqueue_collections(self.db);restarted.enqueue_collections(self.db)
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],45)
        self.assertEqual(self.db.execute('SELECT count(*) FROM job_subscription').fetchone()[0],45)

    def test_paused_dispatch_never_contacts_the_download_client(self):
        from storiesonhand_web.engine import RequestsPaused
        _,requests=self.group();jobs=Jobs(self.db);identity=jobs.enqueue(requests[0],self.members[0])
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone()
        engine=Engine({},CachedCatalog())
        with patch.object(engine.services,'submit') as submit:
            with self.assertRaises(RequestsPaused):engine.dispatch(self.db,job,999)
            submit.assert_not_called()


class CollectionApiTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.config={'data_dir':self.temp.name,'public_url':'https://storiesonhand.test','session_secret':secrets.token_urlsafe(40),'owner':{'username':'owner','password_hash':'unused'}}
        self.app=create_app(self.config,catalog=CachedCatalog());self.client=self.app.test_client()
        with self.client.session_transaction(base_url='https://storiesonhand.test') as s:s.update(owner_session=owner_proof(self.config),user_id=1,csrf='fixture')
        self.root=self.get('/api/search?q=Book').json['items'][0]['catalogId']
        self.plan={'ref':'hardcover:series:9','title':'Twelve books','type':'book_series','complete':True,'expectedCount':12,'reason':'Full catalog','members':[book(i) for i in range(1,13)]}

    def tearDown(self):self.temp.cleanup()
    def get(self,path):return self.client.get(path,base_url='https://storiesonhand.test')
    def post(self,path,data):return self.client.post(path,json=data,base_url='https://storiesonhand.test',headers={'X-CSRF-Token':'fixture','Origin':'https://storiesonhand.test'})

    def test_complete_series_is_one_group_and_partial_progress_is_honest(self):
        with patch('storiesonhand_web.app.Collections.resolve',return_value=self.plan):
            result=self.post(f'/api/catalog/{self.root}/collections/request',{'ref':self.plan['ref']})
        self.assertEqual(result.status_code,201)
        rows=self.get('/api/requests').json;self.assertEqual(rows['items'],[]);self.assertEqual(len(rows['collections']),1)
        group=rows['collections'][0];self.assertEqual(group['total'],12);self.assertEqual(len(group['items']),12)
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            db.row_factory=sqlite3.Row;jobs=Jobs(db);jobs.enqueue(group['items'][0]['id'],self.root);jobs.update(1,state='available',progress=100)
        group=self.get('/api/requests').json['collections'][0]
        self.assertEqual(group['state'],'partial');self.assertEqual(group['ready'],1)

    def test_preview_does_not_create_requests(self):
        with patch('storiesonhand_web.app.Collections.resolve',return_value=self.plan):result=self.get(f'/api/catalog/{self.root}/collections/preview?ref=hardcover:series:9')
        self.assertEqual(result.status_code,200);self.assertEqual(len(result.json['items']),12)
        self.assertEqual(self.get('/api/requests').json['collections'],[])

    def test_selected_titles_never_create_the_rest_or_start_collection_monitoring(self):
        route=f'/api/catalog/{self.root}/collections'
        with patch('storiesonhand_web.app.Collections.resolve',return_value=self.plan):
            shown=self.get(route+'/preview?ref='+self.plan['ref']).json['items']
            self.assertEqual(self.post(route+'/request',{'ref':self.plan['ref'],'catalogIds':[-3]}).status_code,400)
            for index in (3,8,3):
                response=self.post(route+'/request',{'ref':self.plan['ref'],'catalogIds':[shown[index]['catalogId']]})
                self.assertEqual(response.status_code,201)
                self.assertFalse(response.json['completeCatalog'])
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            self.assertEqual(db.execute('SELECT count(*) FROM request').fetchone()[0],2)
            self.assertEqual(db.execute('SELECT count(*) FROM collection_request').fetchone()[0],1)
            self.assertEqual(db.execute('SELECT count(*) FROM reading_collection_monitor').fetchone()[0],0)

    def test_overlapping_collections_stay_whole_and_appear_on_one_page_each(self):
        for index,members in enumerate(([book(1),book(2)],[book(2),book(3)]),1):
            plan=dict(self.plan,ref=f'hardcover:series:{index}',title=f'Fictional collection {index}',members=members,expectedCount=2)
            with patch('storiesonhand_web.app.Collections.resolve',return_value=plan):self.assertEqual(self.post(f'/api/catalog/{self.root}/collections/request',{'ref':plan['ref']}).status_code,201)
        pages=[self.get(f'/api/library?page={page}&per_page=1').json for page in (1,2)]
        self.assertEqual([p['total'] for p in pages],[2,2]);self.assertEqual([len(p['collections']) for p in pages],[1,1])
        self.assertNotEqual(pages[0]['collections'][0]['id'],pages[1]['collections'][0]['id']);self.assertEqual([len(p['collections'][0]['items']) for p in pages],[2,2])

    def test_age_restricted_bulk_request_fails_atomically(self):
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            db.row_factory=sqlite3.Row;p=ContentPolicies(db);p.save(1,{'age':12});p.audience(book(1)['ref'],8)
        with patch('storiesonhand_web.app.Collections.resolve',return_value=self.plan):result=self.post(f'/api/catalog/{self.root}/collections/request',{'ref':self.plan['ref']})
        self.assertEqual(result.status_code,403)
        self.assertEqual(self.get('/api/requests').json['collections'],[])
