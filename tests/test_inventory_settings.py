"""Private mapping persistence and strict mounted-path validation."""
from contextlib import closing
from pathlib import Path
from unittest.mock import patch
import json
import tempfile
import unittest

from storiesonhand_web.inventory import LibraryInventory
from storiesonhand_web.inventory_settings import InventoryConfiguration


class InventorySettingsTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.addCleanup(self.temp.cleanup)
        self.root=Path(self.temp.name);self.library=self.root/'library';self.library.mkdir();self.existing=self.root/'existing';self.existing.mkdir()
        self.config={'data_dir':str(self.root),'engine':{'library_root':str(self.library),'existing_root':str(self.existing)},'library_inventory':{'enabled':False}}
        self.inventory=LibraryInventory(self.config);self.settings=InventoryConfiguration(self.inventory)
        self.body={'enabled':False,'intervalSeconds':600,'pathMappings':{'plex':[{'serverPath':'/media','localPath':str(self.library)}]},'readingRoots':[{'kind':'book','path':str(self.library)}]}

    def test_settings_survive_restart_without_configuration_file_writes(self):
        result=self.settings.save(self.body);self.assertEqual(result['pathMappings'],self.body['pathMappings'])
        config={'data_dir':str(self.root),'engine':self.config['engine'],'library_inventory':{}}
        restarted=LibraryInventory(config);self.assertEqual(InventoryConfiguration(restarted).describe()['pathMappings'],self.body['pathMappings'])
        self.assertFalse((self.root/'settings.json').exists())

    def test_server_windows_paths_match_linux_mounts_without_parent_escape(self):
        body=dict(self.body,pathMappings={'plex':[{'serverPath':r'C:\Media','localPath':str(self.library)}]})
        self.settings.save(body);movie=self.library/'Film.mkv';movie.write_bytes(b'fixture')
        self.assertEqual(self.inventory.local_path('plex',r'c:\media\Film.mkv'),str(movie))
        self.assertIsNone(self.inventory.local_path('plex',r'C:\Media\..\Film.mkv'))

    def test_rejects_outside_relative_missing_and_secret_bearing_mappings(self):
        for source,target in [('relative',str(self.library)),('/media',str(self.root)),('/media','relative'),('/media',str(self.library/'missing')),('https://user:pass@example.invalid',str(self.library)),('/media/../other',str(self.library))]:
            with self.subTest(source=source,target=target),self.assertRaises(ValueError):
                self.settings.save(dict(self.body,pathMappings={'plex':[{'serverPath':source,'localPath':target}]}))

    def test_rejects_invalid_shapes_intervals_and_duplicate_paths(self):
        for body in [dict(self.body,intervalSeconds=True),dict(self.body,intervalSeconds=60),dict(self.body,enabled=1),dict(self.body,password='fictional'),dict(self.body,pathMappings={'unknown':[]}),dict(self.body,pathMappings={'plex':self.body['pathMappings']['plex']*2})]:
            with self.subTest(keys=list(body)),self.assertRaises(ValueError):self.settings.save(body)

    def test_changed_mapping_invalidates_old_snapshot_unchanged_mapping_does_not(self):
        self.settings.save(self.body)
        with closing(self.inventory.connection()) as db,db:db.execute('INSERT INTO inventory_item VALUES(?,?,?)',('plex','1',json.dumps({'kind':'movie','refs':['tmdb:movie:1'],'paths':[]})))
        self.settings.save(self.body)
        with closing(self.inventory.connection()) as db:self.assertEqual(db.execute('SELECT count(*) FROM inventory_item').fetchone()[0],1)
        self.settings.save(dict(self.body,pathMappings={}))
        with closing(self.inventory.connection()) as db:self.assertEqual(db.execute('SELECT count(*) FROM inventory_item').fetchone()[0],0)

    def test_does_not_race_a_running_snapshot_or_create_outside_folders(self):
        self.inventory.lock.acquire()
        try:
            with self.assertRaisesRegex(ValueError,'refresh is running'):self.settings.save(self.body)
        finally:self.inventory.lock.release()
        self.assertFalse((self.library/'missing').exists())

    def test_changed_mount_after_restart_disables_matching_until_reviewed(self):
        self.settings.save(self.body)
        replacement=self.root/'new-library';replacement.mkdir()
        config={'data_dir':str(self.root),'engine':{'library_root':str(replacement),'existing_root':str(self.existing)},'library_inventory':{'enabled':True}}
        restarted=LibraryInventory(config);self.assertTrue(restarted.configuration_error);self.assertFalse(config['library_inventory']['enabled'])

    def test_overlapping_mappings_use_most_specific_source(self):
        general=self.library/'general';specific=self.library/'special';general.mkdir();specific.mkdir()
        self.settings.save(dict(self.body,pathMappings={'plex':[{'serverPath':'/media','localPath':str(general)},{'serverPath':'/media/kids','localPath':str(specific)}]}))
        file=specific/'Film.mkv';file.write_bytes(b'fixture')
        self.assertEqual(self.inventory.local_path('plex','/media/kids/Film.mkv'),str(file))

    def test_enabling_matching_starts_only_one_background_worker(self):
        with patch('storiesonhand_web.inventory.threading.Thread') as thread:
            self.settings.save(dict(self.body,enabled=True));self.settings.save(dict(self.body,enabled=True))
            self.assertEqual(thread.call_count,1)

    def test_reading_roots_allow_existing_mount_but_reject_other_parents(self):
        self.settings.save(dict(self.body,readingRoots=[{'kind':'book','path':str(self.existing)}]))
        with self.assertRaises(ValueError):self.settings.save(dict(self.body,readingRoots=[{'kind':'book','path':str(self.existing.parent/'outside')}]))

    def test_auto_inventory_reads_only_one_healthy_server_with_fallback(self):
        self.config['library_inventory']['path_mappings']={p:{'/media':str(self.library)} for p in ('jellyfin','emby','plex')}
        with patch.object(self.inventory,'media',return_value=[]) as fetch:
            self.inventory.sync();self.assertEqual(fetch.call_count,1);self.assertEqual(fetch.call_args.args[0],'jellyfin')
        with patch.object(self.inventory,'media',side_effect=[ValueError('Unavailable'),[]]) as fetch:
            self.inventory.sync();self.assertEqual(fetch.call_count,2);self.assertEqual(fetch.call_args.args[0],'emby')

    def test_distinct_libraries_can_explicitly_scan_all_servers(self):
        self.config['library_inventory'].update(primary_source='all',path_mappings={p:{'/media':str(self.library)} for p in ('jellyfin','emby','plex')})
        with patch.object(self.inventory,'media',return_value=[]) as fetch:self.inventory.sync();self.assertEqual(fetch.call_count,3)
        self.config['library_inventory']['primary_source']='plex'
        with patch.object(self.inventory,'media',return_value=[]) as fetch:self.inventory.sync();self.assertEqual(fetch.call_count,1);self.assertEqual(fetch.call_args.args[0],'plex')

    def test_identical_approved_paths_work_without_a_translation(self):
        path=self.library/'Film.mkv';path.write_bytes(b'fixture')
        self.assertEqual(self.inventory.local_path('plex',str(path)),str(path))
        outside=self.root/'outside.mkv';outside.write_bytes(b'fixture')
        self.assertIsNone(self.inventory.local_path('plex',str(outside)))

    def test_automatic_source_drops_redundant_cached_copies_only_after_success(self):
        self.config['library_inventory']['path_mappings']={p:{'/media':str(self.library)} for p in ('jellyfin','emby','plex')}
        with closing(self.inventory.connection()) as db,db:
            for source in ('emby','plex'):db.execute('INSERT INTO inventory_item VALUES(?,?,?)',(source,'old',json.dumps({'kind':'movie','paths':[],'refs':[]})))
        with patch.object(self.inventory,'media',side_effect=ValueError('Unavailable')):self.inventory.sync()
        with closing(self.inventory.connection()) as db:self.assertEqual(db.execute('SELECT count(*) FROM inventory_item').fetchone()[0],2)
        with patch.object(self.inventory,'media',return_value=[]):self.inventory.sync()
        with closing(self.inventory.connection()) as db:self.assertEqual(db.execute('SELECT count(*) FROM inventory_item').fetchone()[0],0)
