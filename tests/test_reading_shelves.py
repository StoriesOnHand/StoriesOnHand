"""Offline reading-shelf compatibility and isolation checks."""
import unittest

import test_video_operation_routes as fixtures
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.library import Library, Principal
from storiesonhand_core.media_types import MediaTypes
from storiesonhand_web.reading_shelves import FORMAT


class ReadingShelfTests(unittest.TestCase):
    post = fixtures.VideoOperationRouteTests.post

    def setUp(self):
        fixtures.VideoOperationRouteTests.setUp(self)
        self.owner = self.member
        self.base = '/api/reading-shelves'
        created = self.post(self.owner, self.base, {'name':'Fictional reading'})
        self.assertEqual(created.status_code, 200)
        self.shelf = self.base+'/'+str(created.json['id'])
        self.book = self.title('openlibrary', 'OL42W', 'book')
        self.manga = self.title('suwayomi', '7', 'manga')

    def title(self, provider, ident, kind, **kw):
        item = dict(provider=provider,providerId=ident,kind=kind,ref=f'{provider}:{kind}:{ident}',title='Fictional title',**kw)
        return Library(self.db).catalog(kind=kind, provider=provider, provider_id=ident, title=item['title'],metadata=item)

    def get(self, identity, route):
        return self.clients[identity].get(route,base_url=self.url)

    def update(self, identity, enabled=True):
        return self.post(self.owner,self.shelf+'/titles',{'catalogId':identity,'enabled':enabled})

    def test_portable_roundtrip_skips_local_ids_and_previews_before_adding(self):
        for ident in [self.book,self.manga,self.book]:
            self.assertEqual(self.update(ident).status_code,200)
        response = self.get(self.owner,self.shelf+'/export')
        self.assertIn('attachment',response.headers['Content-Disposition'])
        self.assertEqual(response.json,{'format':FORMAT,'titles':['openlibrary:book:OL42W'],'localOnly':1})
        new = self.post(self.owner,self.base,{'name':'Weekend'}).json['id']
        route = self.base+'/'+str(new)
        body = {'manifest':response.json,'apply':False}
        body['manifest']['titles'] += ['openlibrary:book:OL10W','openlibrary:book:OL42W']
        self.assertEqual(self.post(self.owner,route+'/import',body).json,{'additions':1,'unavailable':1,'existing':0})
        self.assertEqual(self.get(self.owner,route).json['items'],[])
        body['apply'] = True
        self.assertEqual(self.post(self.owner,route+'/import',body).json['additions'],1)
        self.assertEqual(self.post(self.owner,route+'/import',body).json['existing'],1)
        self.assertEqual(self.db.execute('SELECT COUNT(*) FROM request').fetchone()[0],0)
        self.assertEqual(self.db.execute('SELECT COUNT(*) FROM acquisition_job').fetchone()[0],0)

    def test_mihon_source_review_matches_only_known_visible_public_series(self):
        from storiesonhand_web.native_reading import series_key,series_url
        source='https://mangadex.org/title/00000000-0000-4000-8000-000000000001'
        name,canonical=series_url(source)
        title=self.title('native-reading',series_key(name,canonical),'manga')
        url=self.shelf+'/source-matches'
        body={'urls':[source,'https://fictional.invalid/series/x']}
        self.assertEqual(self.post(self.other,url,body).status_code,400)
        preview=self.post(self.owner,url,body).json['items']
        self.assertEqual(preview[0]['id'],title)
        self.assertIsNone(preview[1])
        self.assertEqual(self.get(self.owner,self.shelf).json['items'],[])
        ContentPolicies(self.db).save(self.owner,{'age':12})
        self.assertEqual(self.post(self.owner,url,body).json['items'],[None,None])
        self.assertEqual(self.db.execute('SELECT COUNT(*) FROM request').fetchone()[0],0)

    def test_rechecks_blocks_permissions_and_instance_categories(self):
        self.update(self.book)
        saved = self.get(self.owner,self.shelf+'/export').json
        ContentPolicies(self.db).save(self.owner,{'age':12})
        self.assertEqual(self.get(self.owner,self.shelf).json['items'],[])
        self.assertEqual(self.get(self.owner,self.shelf+'/export').json['titles'],[])
        ContentPolicies(self.db).audience('openlibrary:book:OL42W',8)
        self.assertEqual(len(self.get(self.owner,self.shelf).json['items']),1)
        with self.db:self.db.execute('INSERT INTO blocked_title VALUES(?,?,?)',('openlibrary:book:OL42W',self.book,'now'))
        result=self.post(self.owner,self.shelf+'/import',{'manifest':saved,'apply':True}).json
        self.assertEqual(result,{'additions':0,'existing':0,'unavailable':1})
        with self.db:self.db.execute('DELETE FROM blocked_title')
        MediaTypes(self.db).save(Principal(1,is_admin=True),{'visibleKinds':['movie']})
        self.assertEqual(self.get(self.owner,self.shelf+'/export').json['titles'],[])

    def test_foreign_shelf_private_even_to_admin(self):
        self.update(self.book)
        self.assertEqual(self.get(self.other,self.base).json['shelves'],[])
        self.assertEqual(self.get(self.other,self.shelf).status_code,400)
        self.assertEqual(self.get(self.other,self.shelf+'/export').status_code,400)
        self.assertEqual(self.post(self.other,self.shelf+'/remove',{'confirmName':'Fictional reading'}).status_code,400)
        self.assertEqual(self.post(self.owner,self.shelf+'/remove',{'confirmName':'incorrect'}).status_code,400)
        self.assertEqual(self.post(self.owner,self.shelf+'/remove',{'confirmName':'Fictional reading'}).status_code,200)
        self.assertTrue(self.db.execute('SELECT 1 FROM catalog WHERE id=?',(self.book,)).fetchone())

    def test_kavita_cbl_lists_review_and_recheck_before_shelving_series(self):
        comic=self.title('example','11','comic')
        with self.db:self.db.execute("UPDATE catalog SET title='Other fixture' WHERE id=?",(self.manga,))
        route=self.shelf+'/cbl'
        xml='<ReadingList><Name>Fixture arc</Name><Books><Book Series="Fictional title" Number="6" Volume="2017"/><Book Series="Unknown" Number="1"/></Books></ReadingList>'
        preview=self.post(self.owner,route,{'file':xml})
        self.assertEqual(preview.status_code,200,preview.json)
        self.assertEqual(preview.json['entries'][0]['match']['id'],comic)
        self.assertEqual(preview.json['entries'][0]['volume'],'2017')
        self.assertIsNone(preview.json['entries'][1]['match'])
        self.assertEqual(self.get(self.owner,self.shelf).json['items'],[])
        approve={'preview':preview.json['preview'],'titles':[comic]}
        self.assertEqual(self.post(self.other,route,approve).status_code,400)
        self.assertEqual(self.post(self.owner,route,dict(approve,titles=[self.book])).status_code,400)
        with self.db:self.db.execute('INSERT INTO blocked_title VALUES(?,?,?)',('example:comic:11',comic,'fixture'))
        self.assertEqual(self.post(self.owner,route,approve).json['unavailable'],1)
        with self.db:self.db.execute('DELETE FROM blocked_title')
        self.assertEqual(self.post(self.owner,route,approve).json['additions'],1)
        self.assertEqual(self.post(self.owner,route,approve).json['existing'],1)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],0)
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)

    def test_multiple_kavita_lists_preview_then_deduplicate_series_for_one_shelf(self):
        route=self.shelf+'/cbl'
        raw='<ReadingList><Name>{}</Name><Books><Book Series="Fictional title" Number="1"/></Books><!--{}--></ReadingList>'
        files=[raw.format('Fixture arc '+str(i),'x'*23000) for i in range(3)]
        preview=self.post(self.owner,route,{'files':files})
        self.assertEqual(preview.status_code,200,preview.json)
        self.assertEqual(preview.json['name'],'3 Kavita reading lists')
        self.assertEqual([entry['sourceList'] for entry in preview.json['entries']],
                         ['Fixture arc 0','Fixture arc 1','Fixture arc 2'])
        self.assertTrue(all(entry['match']['id']==self.manga for entry in preview.json['entries']))
        self.assertEqual(self.get(self.owner,self.shelf).json['items'],[])
        self.assertEqual(self.post(self.owner,route,{'files':files+[files[0]]*2}).status_code,400)
        self.assertEqual(self.post(self.owner,route,{'files':files+['unreadable']}).status_code,400)
        self.assertEqual(self.post(self.owner,route,{'files':['x'*270000]}).status_code,413)
        result=self.post(self.owner,route,{'preview':preview.json['preview'],'titles':[self.manga]*3})
        self.assertEqual(result.json,{'additions':1,'existing':0,'unavailable':0})
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)

    def test_cbl_json_ambiguous_or_invalid_titles_are_not_guessed(self):
        from json import dumps
        self.title('example','11','comic')
        self.title('example','12','webtoon')
        route=self.shelf+'/cbl'
        data={'fileDetails':{'version':1,'UUID':'fictional'},'listDetails':{'name':'Fixture arc'},
              'issueList':[{'seriesName':'Fictional title','issueNumber':'1','seriesStartYear':2017}]}
        item=self.post(self.owner,route,{'file':dumps(data)}).json['entries'][0]
        self.assertTrue(item['ambiguous']);self.assertIsNone(item['match'])
        self.assertEqual(self.post(self.owner,route,{'file':'<!DOCTYPE ReadingList><ReadingList><Books/></ReadingList>'}).status_code,400)
        self.assertEqual(self.post(self.owner,route,{'file':dumps(dict(data,issueList=data['issueList']*201))}).status_code,400)

    def test_cbl_review_matches_explicit_series_year_and_rechecks_changed_metadata(self):
        import json
        original=self.title('example','11','comic',year='1993')
        reboot=self.title('example','12','comic',year='2015')
        route=self.shelf+'/cbl'
        issue={'seriesName':'Fictional title','issueNumber':'1'}
        raw={'listDetails':{'name':'Fixture arc'},'issueList':[
            dict(issue,seriesStartYear=2015),dict(issue,seriesStartYear=1980),issue]}
        preview=self.post(self.owner,route,{'file':json.dumps(raw)}).json
        self.assertEqual(preview['entries'][0]['match']['id'],reboot)
        self.assertEqual(preview['entries'][0]['startYear'],'2015')
        self.assertIsNone(preview['entries'][1]['match'])
        self.assertTrue(preview['entries'][2]['ambiguous'])
        self.assertIsNone(preview['entries'][2]['match'])
        denied=self.post(self.owner,route,{'preview':preview['preview'],'titles':[original]})
        self.assertEqual(denied.status_code,400)
        with self.db:
            self.db.execute("UPDATE catalog SET metadata=json_set(metadata,'$.year','2016') WHERE id=?",(reboot,))
        result=self.post(self.owner,route,{'preview':preview['preview'],'titles':[reboot]})
        self.assertEqual(result.json,{'additions':0,'existing':0,'unavailable':1})
        self.assertEqual(self.get(self.owner,self.shelf).json['items'],[])

    def test_untrusted_manifest_is_data_only(self):
        for refs in [['suwayomi:manga:7'],['https://example.invalid/reader'],['openlibrary:book:OL42W']*501,[{}], [42]]:
            with self.subTest(refs=type(refs[0])):
                self.assertEqual(self.post(self.owner,self.shelf+'/import',{'apply':True,'manifest':{'format':FORMAT,'titles':refs}}).status_code,400)
        self.assertEqual(self.update(self.catalog).status_code,400)
        self.assertEqual(self.post(self.owner,self.base,{'name':'FICTIONAL READING'}).status_code,400)

    def test_migrated_connector_record_exports_native_identity_and_rechecks_alias_block(self):
        key='mangadex-'+'a'*24
        from json import loads,dumps
        item=loads(self.db.execute('SELECT metadata FROM catalog WHERE id=?',(self.manga,)).fetchone()[0])
        item['nativeMigration']={'sourceKey':key,'after':2}
        with self.db:
            self.db.execute('UPDATE catalog SET metadata=? WHERE id=?',(dumps(item),self.manga))
            self.db.execute('INSERT INTO native_cutover_binding VALUES(?,?)',(self.manga,key))
        self.update(self.manga)
        ref='native-reading:manga:'+key
        transfer=self.get(self.owner,self.shelf+'/export').json
        self.assertEqual(transfer['titles'],[ref])
        self.update(self.manga,False)
        self.assertEqual(self.post(self.owner,self.shelf+'/import',{'manifest':transfer,'apply':True}).json['additions'],1)
        with self.db:self.db.execute('INSERT INTO blocked_title VALUES(?,?,?)',(ref,self.book,'now'))
        self.assertEqual(self.get(self.owner,self.shelf+'/export').json['titles'],[])

    def test_free_public_ids_and_login_required(self):
        free=self.title('free-source','gutenberg:12','book')
        self.assertEqual(self.update(free).status_code,200)
        self.assertEqual(self.get(self.owner,self.shelf+'/export').json['titles'],['free-source:book:gutenberg:12'])
        self.assertEqual(self.app.test_client().get(self.shelf+'/export',base_url=self.url).status_code,401)
        self.assertEqual(self.post(self.owner,self.base,{'name':'Refused'},proof=False).status_code,403)


    def test_merge_keeps_individual_shelves_and_resolves_duplicate_names(self):
        source_name='Fictional Reading'
        other_shelf=self.post(self.other,self.base,{'name':source_name}).json['id']
        self.post(self.other,self.base,{'name':source_name+' (2)'})
        self.update(self.book)
        self.assertEqual(self.post(self.other,self.base+'/'+str(other_shelf)+'/titles',
                                   {'catalogId':self.manga,'enabled':True}).status_code,200)
        response=self.post(1,'/api/admin/users/merge',{'targetId':self.other,'sourceIds':[self.owner],'confirmed':True})
        self.assertEqual(response.status_code,200)
        shelves=self.get(self.other,self.base).json['shelves']
        self.assertEqual(len(shelves),3)
        self.assertEqual(len({row['name'].casefold() for row in shelves}),3)
        self.assertEqual(self.get(self.other,self.shelf).json['items'][0]['id'],self.book)
        self.assertEqual(self.get(self.other,self.base+'/'+str(other_shelf)).json['items'][0]['id'],self.manga)
        self.assertEqual(self.get(self.owner,self.shelf+'/export').status_code,401)

    def test_merge_rechecks_actor_after_admin_session_is_loaded(self):
        from unittest.mock import patch
        from storiesonhand_core.accounts import Accounts
        original=Accounts.merge
        def revoke_before_lock(accounts, actor, **kwargs):
            with self.db:
                self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=?',(self.other,))
            return original(accounts,actor,**kwargs)
        with patch.object(Accounts,'merge',new=revoke_before_lock):
            result=self.post(self.other,'/api/admin/users/merge',
                             {'targetId':self.other,'sourceIds':[self.owner],'confirmed':True})
        self.assertEqual(result.status_code,403)
        self.assertEqual(self.get(self.owner,self.shelf).status_code,200)
        self.assertEqual(self.get(self.other,self.shelf).status_code,400)

    def test_shelf_outside_database_identifier_range_is_unavailable(self):
        self.assertEqual(self.get(self.owner,self.base+'/'+str(2**63)).status_code,400)
