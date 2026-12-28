"""Fictional files only: retention, no-overwrite restore and expiry recovery."""
import json
import os
import unittest
from pathlib import Path
from unittest.mock import patch

import test_library_removal as fixtures
from storiesonhand_core.library import Principal
from storiesonhand_core.acquisition import Jobs
from storiesonhand_web.library_removal import fingerprint, retired
from storiesonhand_web.recycle_bin import DIRECTORY, RecycleBin
from storiesonhand_web.services import ServiceError


class RecycleBinTests(unittest.TestCase):
    plan=fixtures.LibraryRemovalTests.plan
    execute=fixtures.LibraryRemovalTests.execute
    def setUp(self):
        fixtures.LibraryRemovalTests.setUp(self)
        self.bin = RecycleBin(self.service)

    def remove(self, days=7):
        self.bin.set_policy(self.owner, {'retentionDays': days})
        return self.execute(self.plan())

    def batch(self):
        return self.db.execute('SELECT * FROM media_recycle_batch ORDER BY created DESC LIMIT 1').fetchone()

    def stored(self):
        return json.loads(self.batch()['manifest'])

    def test_retention_range_and_member_rejection(self):
        for days in (0, 1, 7, 30):
            self.assertEqual(self.bin.set_policy(self.owner, {'retentionDays': days}), {'retentionDays': days})
        for body in ({'retentionDays': -1}, {'retentionDays': 31}, {'retentionDays': True}, {'retentionDays': '7'}, {'retentionDays': 1.5}, {}):
            with self.assertRaises(ValueError): self.bin.set_policy(self.owner, body)
        with self.assertRaises(PermissionError): self.bin.set_policy(Principal(2), {'retentionDays': 0})
        with self.assertRaises(PermissionError): self.bin.list(Principal(2))

    def test_immediate_deletion_has_no_retained_copy(self):
        self.bin.set_policy(self.owner, {'retentionDays': 0})
        plan = self.plan()
        self.assertEqual(plan['retentionDays'], 0)
        self.assertGreater(plan['estimatedReclaimedBytes'], 0)
        result = self.execute(plan)
        self.assertIsNone(result['recycleId'])
        self.assertFalse(self.video.exists())
        self.assertEqual(self.bin.list(self.owner)['items'], [])
        self.assertFalse((self.category / DIRECTORY).exists())
        self.assertTrue(self.seed.exists())

    def test_retained_files_are_same_inode_and_restore_original_names(self):
        expected = fingerprint(self.video)
        plan = self.plan()
        self.assertEqual(plan['estimatedReclaimedBytes'], 0)
        result = self.execute(plan)
        batch = self.batch()
        self.assertAlmostEqual(batch['expires'] - batch['created'], 7 * 86400)
        entry = next(e for e in self.stored() if Path(e['path']).suffix == '.mkv')
        self.assertEqual(fingerprint(self.root / entry['stored'])[:4], expected[:4])
        self.assertFalse(self.video.exists())
        response = self.bin.restore(self.owner, result['recycleId'], 'Example')
        self.assertEqual(response['restoredFiles'], 2)
        self.assertEqual(fingerprint(self.video)[:4], expected[:4])
        self.assertTrue(self.sub.exists())
        self.assertTrue(retired(self.db, self.item['ref']))
        self.assertEqual(Jobs(self.db).summary(self.request)['state'],'available')
        self.assertTrue(self.seed.exists())
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0], 1)
        self.assertEqual(self.db.execute('SELECT value FROM taste_feedback').fetchone()[0], 1)

    def test_restore_conflict_is_preflighted_before_any_file_moves(self):
        result = self.remove()
        self.folder.mkdir()
        self.video.write_bytes(b'keep new replacement')
        with self.assertRaises(ServiceError): self.bin.restore(self.owner, result['recycleId'], 'Example')
        self.assertFalse(self.sub.exists())
        self.assertEqual(self.video.read_bytes(), b'keep new replacement')
        self.assertEqual(len(list((self.category / DIRECTORY / result['recycleId']).iterdir())), 2)

    def test_policy_change_requires_new_delete_preview(self):
        plan = self.plan()
        self.bin.set_policy(self.owner, {'retentionDays': 0})
        with self.assertRaises(ServiceError): self.execute(plan)
        self.assertTrue(self.video.exists())

    def test_expiry_respects_current_retention_and_extending_keeps_files(self):
        result = self.remove(1)
        with self.db: self.db.execute('UPDATE media_recycle_batch SET created=created-172800,expires=expires-172800')
        self.bin.set_policy(self.owner, {'retentionDays': 30})
        self.bin.cleanup_expired()
        self.assertEqual(self.batch()['state'], 'recycled')
        self.bin.set_policy(self.owner, {'retentionDays': 0})
        self.bin.cleanup_expired()
        self.assertEqual(self.batch()['state'], 'purged')
        self.assertTrue(self.seed.exists())
        self.assertTrue(self.other.exists())

    def test_changed_retained_file_is_not_purged_or_restored(self):
        result = self.remove()
        entry = self.stored()[0]
        path = self.root / entry['stored']
        path.write_bytes(b'changed retained contents')
        for operation in (self.bin.restore, self.bin.purge):
            with self.assertRaises(ServiceError): operation(self.owner, result['recycleId'], 'Example')
        self.assertEqual(path.read_bytes(), b'changed retained contents')

    def test_purge_hardlinks_keeps_seeding_source(self):
        self.video.unlink()
        os.link(self.seed, self.video)
        alias = self.folder / 'Second name.mkv'
        os.link(self.video, alias)
        self.inventory.matches = lambda _: [str(self.video), str(alias)]
        result = self.remove()
        self.bin.purge(self.owner, result['recycleId'], 'Example')
        self.assertEqual(self.batch()['state'], 'purged')
        self.assertTrue(self.seed.exists())

    def test_interrupted_rename_recovered_without_overwriting(self):
        from storiesonhand_web import recycle_bin
        actual = recycle_bin.move
        def crash(*args,**kwargs):
            actual(*args,**kwargs)
            raise SystemExit('simulated process stop')
        with patch.object(recycle_bin, 'move', side_effect=crash):
            with self.assertRaises(SystemExit): self.execute(self.plan())
        batch = self.batch()
        self.assertEqual(batch['state'], 'moving')
        self.bin.restore(self.owner, batch['id'], 'Example')
        self.assertTrue(self.video.exists())
        self.assertTrue(self.sub.exists())
        self.assertTrue(self.seed.exists())

    def test_interrupted_purge_resumes_after_unlink_before_journal(self):
        result = self.remove()
        actual = self.service.unlink_verified
        def crash(*args,**kwargs):
            actual(*args,**kwargs)
            raise SystemExit('simulated process stop')
        with patch.object(self.service, 'unlink_verified', side_effect=crash):
            with self.assertRaises(SystemExit): self.bin.purge(self.owner, result['recycleId'], 'Example')
        self.assertEqual(self.batch()['state'], 'purging')
        self.bin.purge(self.owner, result['recycleId'], 'Example')
        self.assertEqual(self.batch()['state'], 'purged')
        self.assertTrue(self.seed.exists())

    def test_automatic_cleanup_rechecks_expiry_before_unlink(self):
        result = self.remove()
        with self.db: self.db.execute('UPDATE media_recycle_batch SET expires=0')
        actual = self.service.authorize
        calls = 0
        def extend(*args):
            nonlocal calls
            actual(*args)
            calls += 1
            if calls == 2:
                with self.db: self.db.execute('UPDATE media_recycle_batch SET expires=9999999999')
        with patch.object(self.service, 'authorize', side_effect=extend): self.bin.cleanup_expired()
        self.assertTrue(all((self.root / e['stored']).exists() for e in self.stored()))

    def test_failed_batch_does_not_starve_other_expired_batches(self):
        first = self.remove()
        self.folder.mkdir()
        self.video.write_bytes(b'new fictional file')
        second = self.remove()
        damaged = json.loads(self.db.execute('SELECT manifest FROM media_recycle_batch WHERE id=?', (first['recycleId'],)).fetchone()[0])[0]
        (self.root / damaged['stored']).write_bytes(b'changed')
        with self.db: self.db.execute('UPDATE media_recycle_batch SET expires=0')
        with self.assertRaises(ServiceError): self.bin.cleanup_expired()
        self.bin.cleanup_expired()
        self.assertEqual(self.db.execute('SELECT state FROM media_recycle_batch WHERE id=?', (second['recycleId'],)).fetchone()[0], 'purged')

    def test_revoked_admin_keeps_files(self):
        result = self.remove()
        with self.db:
            self.db.execute('CREATE TABLE gather_user(id INTEGER PRIMARY KEY,is_admin INTEGER,disabled INTEGER,merged_into INTEGER)')
            self.db.execute('INSERT INTO gather_user VALUES(1,0,0,NULL)')
        for operation in (self.bin.restore, self.bin.purge):
            with self.assertRaises(PermissionError): operation(self.owner, result['recycleId'], 'Example')
        self.assertTrue(all((self.root / e['stored']).exists() for e in self.stored()))

    def test_retained_files_are_excluded_from_inventory_and_ordinary_removal(self):
        from storiesonhand_web.inventory import LibraryInventory
        self.remove()
        path = self.root / self.stored()[0]['stored']
        with self.assertRaises(ServiceError): self.service.safe(path)
        self.assertNotIn(path, list(LibraryInventory.reading_files(self.category)))
        inventory = object.__new__(LibraryInventory)
        inventory.config = self.config
        self.assertIsNone(inventory.local_path('plex', str(path)))

    def test_private_folder_symlink_cannot_redirect_recycling(self):
        target = self.base / 'protected'
        target.mkdir()
        try: (self.category / DIRECTORY).symlink_to(target, target_is_directory=True)
        except OSError: self.skipTest('Symlink creation not permitted on this host')
        with self.assertRaises((ServiceError,OSError)): self.execute(self.plan())
        self.assertTrue(self.video.exists())
        self.assertEqual(list(target.iterdir()), [])

    def add_actor(self):
        with self.db:
            self.db.execute('CREATE TABLE gather_user(id INTEGER PRIMARY KEY,is_admin INTEGER,disabled INTEGER,merged_into INTEGER)')
            self.db.execute('INSERT INTO gather_user VALUES(1,1,0,NULL)')

    def test_final_purge_guard_rejects_demotion_after_path_checks(self):
        result=self.remove();self.add_actor();actual=self.bin._stored;calls=0
        def demote(*args):
            nonlocal calls
            path=actual(*args);calls+=1
            if calls==3:
                with self.db:self.db.execute('UPDATE gather_user SET is_admin=0')
            return path
        with patch.object(self.bin,'_stored',side_effect=demote),self.assertRaises(PermissionError):
            self.bin.purge(self.owner,result['recycleId'],'Example')
        self.assertTrue(all((self.root/e['stored']).exists() for e in self.stored()))

    def test_list_rejects_demotion_during_title_read(self):
        self.remove();self.add_actor();actual=self.bin._item
        def demote(*args):
            item=actual(*args)
            with self.db:self.db.execute('UPDATE gather_user SET is_admin=0')
            return item
        with patch.object(self.bin,'_item',side_effect=demote),self.assertRaises(PermissionError):self.bin.list(self.owner)

    def test_final_immediate_delete_guard_rejects_new_retention(self):
        self.bin.set_policy(self.owner,{'retentionDays':0});plan=self.plan()
        actual=self.service.unlink_verified
        def extend(*args,**kwargs):
            self.db.execute("UPDATE engine_setting SET value=? WHERE key='recycle-retention'",(json.dumps({'days':30,'actor':self.owner.id}),))
            return actual(*args,**kwargs)
        with patch.object(self.service,'unlink_verified',side_effect=extend),self.assertRaises(ServiceError):self.execute(plan)
        self.assertTrue(self.video.exists());self.assertTrue(self.sub.exists())

    def test_final_stage_guard_rejects_demotion_after_anchored_stat(self):
        from storiesonhand_web import recycle_bin
        self.add_actor();actual=recycle_bin.move
        def demote(*args,**kwargs):
            self.db.execute('UPDATE gather_user SET is_admin=0')
            return actual(*args,**kwargs)
        with patch.object(recycle_bin,'move',side_effect=demote),self.assertRaises(ServiceError):self.execute(self.plan())
        self.assertTrue(self.video.exists());self.assertTrue(self.sub.exists())

    def test_separate_hardlink_batches_can_be_purged_in_either_order(self):
        first,second=self.two_linked_batches()
        self.bin.purge(self.owner,first,'Example')
        self.bin.purge(self.owner,second,'Example')
        self.assertTrue(self.seed.exists())

    def two_linked_batches(self):
        alias=self.category/'Separate fictional alias.mkv'
        os.link(self.video,alias)
        first=self.remove()['recycleId']
        self.inventory.matches=lambda _: [str(alias)]
        second=self.remove()['recycleId']
        return first,second

    def test_restoring_one_batch_keeps_other_hardlinked_batch_purgeable(self):
        first,second=self.two_linked_batches()
        self.bin.restore(self.owner,first,'Example')
        self.bin.purge(self.owner,second,'Example')
        self.assertTrue(self.video.exists());self.assertTrue(self.sub.exists())

    def test_cross_batch_purge_recovery_after_unlink(self):
        first,second=self.two_linked_batches();actual=self.service.unlink_verified;calls=0
        def crash(*args,**kwargs):
            nonlocal calls
            actual(*args,**kwargs);calls+=1
            if calls==2:raise SystemExit('simulated crash')
        with patch.object(self.service,'unlink_verified',side_effect=crash),self.assertRaises(SystemExit):self.bin.purge(self.owner,first,'Example')
        self.bin.purge(self.owner,first,'Example')
        self.bin.purge(self.owner,second,'Example')
        self.assertTrue(self.seed.exists())

    def test_cross_batch_restore_recovery_after_rename(self):
        from storiesonhand_web import recycle_bin
        first,second=self.two_linked_batches();actual=recycle_bin.move
        def crash(*args,**kwargs):
            result=actual(*args,**kwargs)
            if Path(args[1]).suffix=='.mkv':raise SystemExit('simulated crash after restoring linked media')
            return result
        with patch.object(recycle_bin,'move',side_effect=crash),self.assertRaises(SystemExit):self.bin.restore(self.owner,first,'Example')
        self.bin.restore(self.owner,first,'Example')
        self.bin.purge(self.owner,second,'Example')
        self.assertTrue(self.video.exists());self.assertTrue(self.sub.exists())
