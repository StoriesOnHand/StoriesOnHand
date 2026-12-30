import json
from contextlib import closing
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch
from zipfile import ZipFile

from storiesonhand_core.library import Library, Principal
from storiesonhand_core.profiles import Profiles
from storiesonhand_core.acquisition import Jobs
from storiesonhand_web.engine import Engine
from storiesonhand_web.library_delivery import LibraryDelivery
from storiesonhand_web.services import ServiceError
from storiesonhand_core.naming import Naming


class SharedLibraryDeliveryTests(unittest.TestCase):
    def test_request_label_before_library_folders_are_configured(self):
        with closing(sqlite3.connect(':memory:')) as db:
            Jobs(db)
            self.assertEqual(LibraryDelivery(self.config).request_library(db,1,dict(self.item,destination='Books')),'Books')

    def test_request_label_uses_actual_delivered_folder_when_catalog_label_changes(self):
        target=self.books/'kept.epub';target.write_bytes(b'fixture')
        with closing(sqlite3.connect(self.base/'gather.sqlite3')) as db:
            lib=Library(db);identity=lib.catalog(kind='book',provider='example',provider_id='1',title='Example')
            request=lib.request(Principal(1,True),identity);jobs=Jobs(db);job=jobs.enqueue(request,identity)
            jobs.update(job,state='available',imported=json.dumps({'root':'library','files':[str(target.relative_to(self.root))]}))
            result=LibraryDelivery(self.config).request_library(db,request,dict(self.item,destination='Changed catalog label'))
        self.assertEqual(result,'Books');self.assertNotIn(str(self.root),result)

    def test_missing_or_outside_import_cannot_claim_actual_library(self):
        with closing(sqlite3.connect(self.base/'gather.sqlite3')) as db:
            lib=Library(db);identity=lib.catalog(kind='book',provider='example',provider_id='1',title='Example')
            request=lib.request(Principal(1,True),identity);jobs=Jobs(db);job=jobs.enqueue(request,identity)
            for relative in ('../../outside.epub','reading/ebooks/missing.epub'):
                jobs.update(job,state='available',imported=json.dumps({'root':'library','files':[relative]}))
                self.assertEqual(LibraryDelivery(self.config).request_library(db,request,dict(self.item,destination='Expected')),'Expected')

    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.addCleanup(self.temp.cleanup)
        self.base=Path(self.temp.name);self.root=self.base/'libraries';self.books=self.root/'reading'/'ebooks';self.books.mkdir(parents=True)
        self.downloads=self.base/'downloads';self.downloads.mkdir()
        self.testing=self.base/'testing';self.testing.mkdir()
        self.config={'data_dir':str(self.base),'engine':{'import_mode':'shared-library','library_root':str(self.root),
            'library_write_roots':[str(self.root/'reading'),str(self.root/'video')],
            'test_library':str(self.testing),'downloads_root':str(self.downloads)}}
        with closing(sqlite3.connect(self.base/'gather.sqlite3')) as db:
            Library(db)
            Profiles(db).save_folder(Principal(1,is_admin=True),name='Books',path='/placeholder',kind='book')
            with db:db.execute('UPDATE library_folder SET path=?',(str(self.books),))
        self.item={'title':'A Sample Book','authors':['A Writer'],'kind':'book','destination':'Books'}
        self.job={'catalog_id':1,'selected_release':2,'unit':'{}'}
        self.source=self.downloads/'example.epub'
        with ZipFile(self.source,'w') as archive:
            archive.writestr('mimetype','application/epub+zip')
            archive.writestr('META-INF/container.xml','<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>')
            archive.writestr('content.opf','<package xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>A Sample Book</dc:title><dc:creator>A Writer</dc:creator></metadata></package>')

    def test_reading_folders_are_visible_without_video_profiles(self):
        with closing(sqlite3.connect(self.base/'gather.sqlite3')) as db:
            db.row_factory=sqlite3.Row
            folder=Profiles(db).folders()[0]
        self.assertEqual(folder['kind'],'book');self.assertEqual(folder['effectiveProfile'],'Original format')

    def test_shared_copy_is_validated_and_does_not_move_seeding_source(self):
        original=self.source.read_bytes()
        engine=Engine(self.config,None)
        with patch('storiesonhand_web.engine.shutil.disk_usage') as usage:
            usage.return_value.free=1024**4
            imported=engine.import_files(self.job,'/data/downloads/example.epub',self.item)
            self.assertEqual(engine.import_files(self.job,'/data/downloads/example.epub',self.item),imported)
        target=self.root/imported[0]
        self.assertEqual(target,self.books/'A Writer'/'A Sample Book'/'A Sample Book - A Writer.epub')
        self.assertEqual(target.read_bytes(),original);self.assertEqual(self.source.read_bytes(),original)

    def test_equal_sized_different_existing_file_is_never_overwritten(self):
        target=LibraryDelivery(self.config).destination(self.item,self.job)/'A Sample Book - A Writer.epub'
        target.parent.mkdir(parents=True);protected=b'x'*self.source.stat().st_size;target.write_bytes(protected)
        with patch('storiesonhand_web.engine.shutil.disk_usage') as usage:
            usage.return_value.free=1024**4
            with self.assertRaises(ServiceError):Engine(self.config,None).import_files(self.job,'/data/downloads/example.epub',self.item)
        self.assertEqual(target.read_bytes(),protected)

    def test_destination_must_match_a_configured_kind_and_mount(self):
        delivery=LibraryDelivery(self.config)
        with self.assertRaises(ServiceError):delivery.folder(dict(self.item,kind='movie'))
        with closing(sqlite3.connect(self.base/'gather.sqlite3')) as db,db:db.execute('UPDATE library_folder SET path=?',(str(self.base),))
        with self.assertRaises(ServiceError):delivery.folder(self.item)

    def test_path_traversal_is_rejected_even_in_isolated_mode(self):
        self.config['engine'].pop('import_mode')
        with self.assertRaises(ServiceError):LibraryDelivery(self.config).destination(dict(self.item,destination='../../outside'),self.job)

    def test_video_episode_uses_season_folder_and_unambiguous_filename(self):
        folder=self.root/'video'/'tv';folder.mkdir(parents=True)
        with closing(sqlite3.connect(self.base/'gather.sqlite3')) as db,db:
            db.execute('INSERT INTO library_folder(name,path,kind) VALUES(?,?,?)',('TV Shows',str(folder),'tv'))
        item={'title':'Example Show','year':2024,'kind':'tv','destination':'TV Shows'}
        job=dict(self.job,unit=json.dumps({'season':2,'episode':3}))
        delivery=LibraryDelivery(self.config)
        self.assertEqual(delivery.destination(item,job),folder/'Example Show (2024)'/'Season 02')
        self.assertEqual(delivery.filename(Path('release.mkv'),item,job),'Example Show (2024) - S02E03.mkv')
        with self.assertRaises(ServiceError):delivery.filename(Path('release.mkv'),item,self.job)

    def test_version_labels_follow_complete_movie_prefix(self):
        from storiesonhand_core.naming import video_presets,render,values
        from storiesonhand_core.video_editions import marker
        delivery=LibraryDelivery(self.config)
        delivery.naming=video_presets()['Jellyfin / Emby']
        for title in ('Fixture','風'*120):
            item=dict(kind='movie',title=title,year='2024',provider='tmdb',providerId='42',
                      _variant='4k',_namingMetadata={'quality':'2160p'},_requestOptions={'edition':'extended'})
            video=delivery.filename(Path('example.mkv'),item,self.job)
            prefix=render(delivery.naming['movieFolder'],values(item,{}),delivery.naming)[0]
            self.assertIn(' (2024) [tmdbid-42]'+marker(item),video)
            if title=='Fixture':self.assertTrue(video.startswith(prefix+marker(item)))
            self.assertTrue(video.endswith(' - 4K.mkv'))
            self.assertLessEqual(len(video.encode()),255)

    def test_bracketed_release_and_sidecar_follow_the_same_version(self):
        from storiesonhand_core.naming import video_presets
        delivery=LibraryDelivery(self.config)
        delivery.naming=video_presets()['Jellyfin / Emby']
        item=dict(kind='movie',title='Fixture (2024)',year='2024',provider='tmdb',providerId='42',_variant='4k')
        video=self.base/'Fixture [2160p].mkv'
        sub=video.with_suffix('.EN.FORCED.srt')
        sub.write_text('1 --> 2')
        self.assertEqual(Engine.subtitle_files(video),[(sub,'en')])
        filename=delivery.filename(video,item,self.job)
        self.assertEqual(filename,'Fixture (2024) [tmdbid-42] - 4K.mkv')
        self.assertEqual(delivery.filename(sub,item,self.job,video_source=video),filename[:-4]+'.en.forced.srt')

    def test_movie_and_subtitle_use_same_template_and_preserve_flags(self):
        item={'title':'A Movie','year':2024,'kind':'movie'}
        delivery=LibraryDelivery(self.config)
        video=Path('random-release.mkv')
        self.assertEqual(delivery.filename(video,item,self.job),'A Movie (2024).mkv')
        self.assertEqual(delivery.filename(Path('random-release.en.forced.srt'),item,self.job,video_source=video),'A Movie (2024).en.forced.srt')

    def test_rename_off_preserves_release_stem_and_sidecar_pairing(self):
        with closing(sqlite3.connect(self.base/'gather.sqlite3')) as db:
            Naming(db).save(Principal(1,is_admin=True),{'renameMovies':False})
        delivery=LibraryDelivery(self.config);item={'title':'A Movie','kind':'movie'}
        video=Path('kept-release.mkv')
        self.assertEqual(delivery.filename(video,item,self.job),'kept-release.mkv')
        self.assertEqual(delivery.filename(Path('kept-release.en.sdh.srt'),item,self.job,video_source=video),'kept-release.en.sdh.srt')

    def test_missing_category_can_be_created_only_inside_existing_approved_mount(self):
        self.books.rmdir()
        self.assertEqual(LibraryDelivery(self.config).folder(self.item),self.books)
        self.assertTrue(self.books.is_dir())
        self.books.rmdir();self.books.parent.rmdir()
        with self.assertRaises(ServiceError):LibraryDelivery(self.config).folder(self.item)
        self.assertFalse(self.books.parent.exists())

    def test_disabled_folder_creation_does_not_make_category(self):
        self.books.rmdir()
        with closing(sqlite3.connect(self.base/'gather.sqlite3')) as db:
            Naming(db).save(Principal(1,is_admin=True),{'createMissingFolders':False})
        with self.assertRaises(ServiceError):LibraryDelivery(self.config).folder(self.item)
        self.assertFalse(self.books.exists())


if __name__=='__main__':unittest.main()
