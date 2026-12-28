"""Bulk folder profile changes use authenticated requests and fictional folders."""
from pathlib import Path
import sqlite3
import unittest

import test_web as fixtures


class FolderProfileTests(unittest.TestCase):
    get=fixtures.WebTests.get
    post=fixtures.WebTests.post
    login=fixtures.WebTests.login
    route='/api/admin/folders/profiles/'

    def setUp(self):
        fixtures.WebTests.setUp(self)
        self.login()
        response=self.get('/api/admin/profiles').get_json()
        self.target=response['defaults']['anime']
        self.db=sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')
        self.files=[]
        with self.db:
            for kind,name in [('tv','Fictional shows'),('anime','Fictional anime'),('book','Fictional books')]:
                folder=Path(self.temp.name)/name
                folder.mkdir()
                media=folder/'fixture.txt';media.write_bytes(b'fictional inventory only');self.files.append(media)
                self.db.execute('INSERT INTO library_folder(name,path,kind) VALUES(?,?,?)',(name,str(folder),kind))
            self.ids=[r[0] for r in self.db.execute("SELECT id FROM library_folder WHERE name LIKE 'Fictional %' ORDER BY id")]
            self.db.execute('INSERT INTO library_scan_only VALUES(?)',(self.ids[0],))
        self.body={'folderIds':self.ids[:2],'profileId':self.target}

    def tearDown(self):
        self.db.close()
        fixtures.WebTests.tearDown(self)

    def preview(self):
        result=self.post(self.route+'preview',self.body)
        self.assertEqual(result.status_code,200,result.get_json())
        return result.get_json()

    def confirm(self,preview,**fields):
        return self.post(self.route+'apply',{'previewId':preview['previewId'],'confirm':True,**fields})

    def test_preview_apply_and_inherit_preserve_folders_scan_only_and_files(self):
        before=self.db.execute('SELECT id,name,path,kind FROM library_folder ORDER BY id').fetchall()
        preview=self.preview()
        self.assertEqual(preview['changeCount'],2)
        self.assertTrue(preview['folders'][0]['scanOnly'])
        self.assertEqual(self.confirm(preview,confirm=False).status_code,400)
        self.assertIsNone(self.db.execute('SELECT profile_id FROM library_folder WHERE id=?',(self.ids[0],)).fetchone()[0])
        self.assertEqual(self.confirm(preview).get_json()['updated'],2)
        self.assertEqual(self.confirm(preview).status_code,400)
        for identity in self.ids[:2]:
            self.assertEqual(self.db.execute('SELECT profile_id FROM library_folder WHERE id=?',(identity,)).fetchone()[0],self.target)
        self.assertEqual(self.preview()['changeCount'],0)
        self.body['profileId']=None
        self.assertEqual(self.confirm(self.preview()).get_json()['updated'],2)
        self.assertEqual(self.db.execute('SELECT id,name,path,kind FROM library_folder ORDER BY id').fetchall(),before)
        self.assertEqual(self.db.execute('SELECT folder_id FROM library_scan_only').fetchall(),[(self.ids[0],)])
        self.assertTrue(all(p.read_bytes()==b'fictional inventory only' for p in self.files))

    def test_stale_selection_is_atomic_on_folder_profile_or_scan_policy_change(self):
        for sql,params in [('UPDATE library_folder SET name=name||? WHERE id=?',(' x',self.ids[1])),
                           ('UPDATE quality_profile SET name=name||? WHERE id=?',(' y',self.target)),
                           ('DELETE FROM library_scan_only WHERE folder_id=?',(self.ids[0],))]:
            preview=self.preview()
            with self.db:self.db.execute(sql,params)
            self.assertEqual(self.confirm(preview).status_code,400)
            self.assertEqual(self.db.execute('SELECT count(*) FROM library_folder WHERE profile_id IS NOT NULL').fetchone()[0],0)

    def test_expired_superseded_and_demoted_previews_cannot_be_applied(self):
        preview=self.preview()
        newer=self.preview()
        self.assertEqual(self.confirm(preview).status_code,400)
        with self.db:self.db.execute('UPDATE folder_profile_preview SET expires=0')
        self.assertEqual(self.confirm(newer).status_code,400)
        with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
        self.assertEqual(self.confirm(newer).status_code,403)
        self.assertEqual(self.post(self.route+'preview',self.body).status_code,403)

    def test_partial_write_is_rolled_back_and_preview_can_be_retried(self):
        from storiesonhand_web.folder_profiles import FolderProfiles
        preview=self.preview()
        self.db.row_factory=sqlite3.Row
        service=FolderProfiles(self.db)
        with self.db:
            self.db.execute(f'''CREATE TRIGGER fictional_failure BEFORE UPDATE OF profile_id ON library_folder
                WHEN NEW.id={self.ids[1]} BEGIN SELECT RAISE(ABORT,'fictional interruption'); END''')
        with self.assertRaises(sqlite3.IntegrityError):
            service.apply(1,{'previewId':preview['previewId'],'confirm':True})
        self.assertEqual(self.db.execute('SELECT count(*) FROM library_folder WHERE profile_id IS NOT NULL').fetchone()[0],0)
        with self.db:self.db.execute('DROP TRIGGER fictional_failure')
        self.assertEqual(self.confirm(preview).get_json()['updated'],2)

    def test_invalid_unsupported_or_missing_selections_are_rejected(self):
        invalid=[{'folderIds':self.ids,'profileId':self.target},
                 {'folderIds':[self.ids[0],self.ids[0]],'profileId':None},
                 {'folderIds':[self.ids[1]],'profileId':1},
                 {'folderIds':[999999],'profileId':None},
                 {'folderIds':[True],'profileId':None},
                 {'folderIds':self.ids[:1]},
                 {'folderIds':self.ids[:1],'profileId':False}]
        for body in invalid:
            with self.subTest(body=body):
                self.assertEqual(self.post(self.route+'preview',body).status_code,400)
