"""Recycle-bin controls use existing session, admin and CSRF boundaries."""
import unittest
import test_video_operation_routes as fixtures


class RecycleRouteTests(unittest.TestCase):
    post=fixtures.VideoOperationRouteTests.post
    get=fixtures.VideoOperationRouteTests.get

    setUp=fixtures.VideoOperationRouteTests.setUp

    def test_retention_zero_through_thirty_and_shell(self):
        route='/api/admin/library/recycle-bin'
        with self.get(1,'/settings/recycle-bin') as shell:self.assertEqual(shell.status_code,200)
        self.assertEqual(self.get(1,route).json['retentionDays'],7)
        for days in (0,1,30):
            response=self.post(1,route+'/policy',{'retentionDays':days})
            self.assertEqual(response.status_code,200)
            self.assertEqual(self.get(1,route).json['retentionDays'],days)
        self.assertEqual(self.post(1,route+'/policy',{'retentionDays':31}).status_code,400)
        self.assertEqual(self.get(1,route+'?offset=-1').status_code,400)

    def test_member_and_csrf_protection(self):
        route='/api/admin/library/recycle-bin'
        self.assertEqual(self.get(self.member,route).status_code,403)
        self.assertEqual(self.post(self.member,route+'/policy',{'retentionDays':0}).status_code,403)
        self.assertEqual(self.post(1,route+'/policy',{'retentionDays':0},False).status_code,403)
        for operation in ('restore','purge'):
            self.assertEqual(self.post(self.member,route+'/'+'a'*32+'/'+operation,{'confirmation':'Fictional'}).status_code,403)
        self.assertEqual(self.get(1,route).json['retentionDays'],7)


class SeasonRemovalRouteTests(unittest.TestCase):
    post=fixtures.VideoOperationRouteTests.post

    def setUp(self):
        from unittest.mock import patch
        original=fixtures.create_app
        def configured(config,**kwargs):
            config['engine'].update(import_mode='shared-library',library_write_roots=[str(self.root/'library'/'TV')])
            return original(config,**kwargs)
        with patch.dict('os.environ',{'STORIESONHAND_VIDEO_ONLY':'1'}),patch.object(fixtures,'create_app',configured):
            fixtures.VideoOperationRouteTests.setUp(self)

    def test_only_selected_seasons_can_be_removed(self):
        from unittest.mock import patch
        from storiesonhand_core.library import Library
        root=self.root/'library'/'TV'
        root.mkdir(parents=True,exist_ok=True)
        files=[root/f'Sample S{n:02}E01.mkv' for n in range(1,4)]
        for path in files:path.write_bytes(b'fiction')
        item={'kind':'tv','provider':'tmdb','providerId':'457','ref':'tmdb:tv:457','title':'Sample'}
        identity=Library(self.db).catalog(kind='tv',provider='tmdb',provider_id='457',title='Sample',metadata=item)
        self.db.commit()
        url=f'/api/admin/catalog/{identity}/'
        with patch('storiesonhand_web.inventory.LibraryInventory.matches',return_value=list(map(str,files))):
            plan=self.post(1,url+'removal-preview',{}).json
        payload={'planId':plan['planId'],'confirmation':'Sample'}
        for invalid in ({},{'seasons':[]},{'seasons':[1],'removeRequests':True},{'seasons':[1],'entireSeries':True}):
            self.assertEqual(self.post(1,url+'remove-library',{**payload,**invalid}).status_code,400)
        self.assertTrue(all(p.exists() for p in files))
        result=self.post(1,url+'remove-library',dict(payload,seasons=[1,3]))
        self.assertEqual(result.status_code,200,result.json)
        self.assertEqual([p.exists() for p in files],[False,True,False])
