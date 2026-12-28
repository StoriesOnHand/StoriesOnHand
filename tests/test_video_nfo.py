from contextlib import contextmanager
from unittest import TestCase
from unittest.mock import patch
from xml.etree.ElementTree import fromstring

import test_video_operation_routes as fixture
from storiesonhand_web.library_delivery import LibraryDelivery
from storiesonhand_web.video_nfo import document


class VideoMetadataTests(TestCase):
    setUp=fixture.VideoOperationRouteTests.setUp
    post=fixture.VideoOperationRouteTests.post

    def configure(self,value):
        return self.post(1,'/api/admin/library/video-policy',{'writeNfo':value})

    def inputs(self):
        engine=self.app.extensions['engine']
        LibraryDelivery(engine.config).root.mkdir(parents=True,exist_ok=True)
        engine.config['engine']['minimum_free_gb']=0  # Keep fixture independent of runner capacity.
        root=self.root/'downloads';root.mkdir()
        engine.config['engine']['downloads_root']=str(root)
        source=root/'Fictional.mkv';source.write_bytes(b'fictional video'*22)
        job={'id':42,'catalog_id':1,'selected_release':1,'unit':'{}'}
        item={'kind':'movie','title':'Fictional <&> \x00Journey','description':'A fictional journey.',
              'year':2024,'provider':'tmdb','providerId':'42','destination':'Movies','genres':['Fiction']}
        return engine,source,job,item

    def test_opt_in_writes_paired_xml_only_for_newly_imported_video(self):
        self.assertEqual(self.post(self.member,'/api/admin/library/video-policy',{'writeNfo':True}).status_code,403)
        self.assertEqual(self.configure('yes').status_code,400)
        engine,source,job,item=self.inputs()
        self.assertTrue(self.configure(True).get_json()['writeNfo'])
        with patch.object(engine,'validate_file',return_value={}):
            files=engine.import_files(job,None,item,local_source=source)
        self.assertEqual(len(files),1)
        video=LibraryDelivery(engine.config).root/files[0]
        nfo=video.with_suffix('.nfo')
        xml=fromstring(nfo.read_bytes())
        self.assertEqual(xml.tag,'movie')
        self.assertEqual(xml.findtext('title'),'Fictional <&> Journey')
        self.assertEqual(xml.find('uniqueid').attrib,{'type':'tmdb','default':'true'})
        self.assertEqual(xml.findtext('uniqueid'),'42')
        self.assertEqual(xml.findtext('genre'),'Fiction')
        self.assertEqual(video.read_bytes(),source.read_bytes())
        self.assertEqual(list(source.parent.iterdir()),[source])
        nfo.unlink()
        with patch.object(engine,'validate_file',return_value={}):
            self.assertEqual(engine.import_files(job,None,item,local_source=source),files)
        self.assertFalse(nfo.exists(),'retrying an existing video cannot adopt it for new sidecar writes')

    def test_existing_staging_name_is_preserved_on_collision(self):
        from types import SimpleNamespace
        engine,source,job,item=self.inputs()
        folder=LibraryDelivery(engine.config).destination(item,job)
        folder.mkdir(parents=True)
        existing=folder/'.gather-fixture'
        existing.write_bytes(b'existing content')
        with patch.object(engine,'validate_file',return_value={}),patch('storiesonhand_web.engine.uuid.uuid4',return_value=SimpleNamespace(hex='fixture')),self.assertRaises(FileExistsError):
            engine.import_files(job,None,item,local_source=source)
        self.assertEqual(existing.read_bytes(),b'existing content')

    def test_download_changed_by_another_process_after_validation_is_rejected(self):
        from storiesonhand_web.services import ServiceError
        engine,source,job,item=self.inputs()
        def changed(*args):
            source.write_bytes(b'new bytes after probing')
            return {}
        with patch.object(engine,'validate_file',side_effect=changed),self.assertRaisesRegex(ServiceError,'changed after validation'):
            engine.import_files(job,None,item,local_source=source)
        self.assertFalse(list(LibraryDelivery(engine.config).root.rglob('*.mkv')))

    def test_default_import_writes_only_the_video(self):
        engine,source,job,item=self.inputs()
        with patch.object(engine,'validate_file',return_value={}):
            files=engine.import_files(job,None,item,local_source=source)
        video=LibraryDelivery(engine.config).root/files[0]
        self.assertEqual(list(video.parent.iterdir()),[video])

    def test_existing_sidecar_is_never_replaced_even_for_a_new_video(self):
        engine,source,job,item=self.inputs();self.configure(True)
        delivery=LibraryDelivery(engine.config)
        folder=delivery.destination(item,job);folder.mkdir(parents=True)
        nfo=(folder/delivery.filename(source,item,job)).with_suffix('.nfo')
        nfo.write_bytes(b'hand edited')
        with patch.object(engine,'validate_file',return_value={}):
            engine.import_files(job,None,item,local_source=source)
        self.assertEqual(nfo.read_bytes(),b'hand edited')
        self.assertFalse(list(folder.glob('.storiesonhand-nfo-*')))

    def test_pause_sidecar_writes_during_import_honors_live_policy(self):
        engine,source,job,item=self.inputs();self.configure(True)
        checks=0
        @contextmanager
        def guard():
            nonlocal checks
            checks+=1
            if checks==3:self.configure(False)
            yield
        with patch.object(engine,'validate_file',return_value={}):
            files=engine.import_files(job,None,item,local_source=source,publication_guard=guard)
        video=LibraryDelivery(engine.config).root/files[0]
        self.assertTrue(video.is_file())
        self.assertFalse(video.with_suffix('.nfo').exists())
        self.assertFalse(list(video.parent.glob('.storiesonhand-nfo-*')))

    def test_sidecar_failure_keeps_media_and_records_a_diagnostic(self):
        engine,source,job,item=self.inputs();self.configure(True)
        with patch.object(engine,'validate_file',return_value={}),patch('storiesonhand_web.video_nfo.publish',side_effect=OSError('fixture')),self.assertLogs('storiesonhand.problems'):
            files=engine.import_files(job,None,item,local_source=source)
        self.assertTrue((LibraryDelivery(engine.config).root/files[0]).is_file())
        self.assertEqual(self.db.execute('SELECT code FROM diagnostic_problem').fetchone()[0],'metadata.sidecar_failed')

    def test_episode_metadata_does_not_use_series_id_as_an_episode_id(self):
        item={'kind':'anime','title':'Fictional Show','provider':'tmdb','providerId':'7','description':'Series plot'}
        unit={'season':0,'episode':1,'name':'Special','airDate':'2020-01-01'}
        result=fromstring(document(item,unit))
        self.assertEqual(result.tag,'episodedetails')
        self.assertEqual(result.findtext('title'),'Special')
        self.assertEqual(result.findtext('showtitle'),item['title'])
        self.assertEqual(result.findtext('aired'),unit['airDate'])
        self.assertIsNone(result.find('uniqueid'));self.assertIsNone(result.find('plot'))
        self.assertIsNone(document(item,dict(unit,episodeEnd=2)))
        self.assertIsNone(document(dict(item,kind='book'),{}))
