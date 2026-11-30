"""Fictional client/container paths; no network or real downloads."""
from pathlib import Path
import json,sqlite3,tempfile,unittest,secrets
from unittest.mock import patch
from storiesonhand_web.download_paths import relative_remote,validate_mapping,resolve,fingerprint,job_client
from storiesonhand_web.connections import ConnectionSettings
from storiesonhand_web.services import ServiceError

class DownloadPathTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.root=Path(self.temp.name);self.config={'session_secret':secrets.token_urlsafe(40),'engine':{'downloads_root':str(self.root)},'download_clients':{}}
    def tearDown(self):self.temp.cleanup()
    def test_posix_matching_has_component_boundaries(self):
        self.assertEqual(relative_remote('/complete/books/title.epub','/complete'),('books','title.epub'))
        for path in ['/complete2/title','/complete/../private','complete/title','/Complete/title']:
            with self.assertRaises(ValueError):relative_remote(path,'/complete')
    def test_windows_drive_and_unc_use_case_insensitive_roots(self):
        self.assertEqual(relative_remote('D:\\Completed\\Books\\Title.epub','d:/completed'),('Books','Title.epub'))
        self.assertEqual(relative_remote('\\\\server\\Media\\complete\\Title.epub','//SERVER/media/complete'),('Title.epub',))
        for path in ['D:Completed\\Title','E:/Completed/Title','D:/Completed/../Private']:
            with self.assertRaises(ValueError):relative_remote(path,'D:/Completed')
    def test_each_client_maps_to_its_own_subfolder(self):
        for client in ['sabnzbd','qbittorrent']:(self.root/client).mkdir()
        self.config['download_clients']={name:{'remote_download_root':'D:/Finished' if name=='qbittorrent' else '/done','local_download_root':str(self.root/name)} for name in ['sabnzbd','qbittorrent']}
        for name,source in [('sabnzbd','/done/Title.epub'),('qbittorrent','d:/finished/Title.epub')]:
            root,path=resolve(self.config,name,source);self.assertEqual(root,self.root.resolve());self.assertEqual(path,self.root/name/'Title.epub')
    def test_legacy_mapping_remains_compatible(self):
        self.assertEqual(resolve(self.config,None,'/data/downloads/book.epub')[1],self.root/'book.epub')
        self.config['engine']['client_media_root']='/media'
        self.assertEqual(resolve(self.config,'sabnzbd','/media/downloads/book.epub')[1],self.root/'book.epub')
    def test_explicit_mapping_never_falls_back_to_another_client(self):
        self.config['download_clients']={'sabnzbd':{'remote_download_root':'/done','local_download_root':str(self.root)}}
        with self.assertRaises(ServiceError):resolve(self.config,'sabnzbd','/data/downloads/book.epub')
    def test_shared_torrent_uses_qb_mapping_without_changing_ownership(self):
        job={'client_id':'qbittorrent-shared:fictionalhash'}
        self.config['download_clients']={'qbittorrent':{'remote_download_root':'D:/Finished','local_download_root':str(self.root)}}
        self.assertEqual(resolve(self.config,job_client(job),'D:/Finished/book.epub')[1],self.root/'book.epub')
        self.assertEqual(job['client_id'],'qbittorrent-shared:fictionalhash')
    def test_local_mapping_cannot_escape_download_mount(self):
        for location in [str(self.root.parent),'../../private','/downloads/../private']:
            with self.assertRaises(ValueError):validate_mapping(self.config,'/done',location)
        with self.assertRaises(ValueError):relative_remote('/done/book\0.epub','/done')
    def test_symlink_escape_is_blocked_at_resolution(self):
        with tempfile.TemporaryDirectory() as outside:
            link=self.root/'linked'
            try:link.symlink_to(outside,target_is_directory=True)
            except OSError:self.skipTest('Host cannot create symlinks')
            with self.assertRaises(ServiceError):resolve(self.config,None,'/data/downloads/linked/file.epub')
    def test_mapping_fingerprint_changes_without_including_credentials(self):
        before=fingerprint(self.config);self.config['download_clients']={'sabnzbd':{'api_key':secrets.token_urlsafe(40)}};self.assertEqual(fingerprint(self.config),fingerprint(dict(self.config,download_clients={})))
        self.config['download_clients']['sabnzbd']['remote_download_root']='/different';self.assertNotEqual(fingerprint(self.config),before)
    def test_client_mapping_saved_encrypted_and_restored(self):
        settings=ConnectionSettings(self.config,self.temp.name);credential=secrets.token_urlsafe(30)
        with patch.object(settings,'probe',return_value={}),patch('storiesonhand_web.connections.Services') as services:
            services.return_value.sab.return_value={'config':{'categories':[{'name':'gather'}]}}
            settings.save('sabnzbd',{'url':'http://client.example.invalid','credential':credential,'remote_download_root':'D:/Finished','local_download_root':str(self.root)})
        fresh=dict(self.config,download_clients={});ConnectionSettings(fresh,self.temp.name)
        self.assertEqual(resolve(fresh,'sabnzbd','d:/finished/Book.epub')[1],self.root/'Book.epub')
        self.assertTrue(credential not in json.dumps(settings.describe()));self.assertTrue(credential.encode() not in settings.path.read_bytes())
    def test_qb_category_must_remain_inside_selected_remote_root(self):
        settings=ConnectionSettings(self.config,self.temp.name)
        body={'url':'http://client.example.invalid','credential':secrets.token_urlsafe(30),'username':'fixture','remote_download_root':'D:/Finished','local_download_root':str(self.root),'save_path':'D:/Finished/stories'}
        self.assertEqual(settings.candidate('qbittorrent',body)['save_path'],'D:/Finished/stories')
        with self.assertRaises(ValueError):settings.candidate('qbittorrent',dict(body,save_path='D:/Elsewhere'))
