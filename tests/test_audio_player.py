"""Native audiobook authorization, verified file delivery and resume fixtures."""
from contextlib import closing
import json
from pathlib import Path
import shutil
import sqlite3
import subprocess
import unittest

import test_book_reader as fixture
from storiesonhand_core.accounts import AuthSessions
from storiesonhand_web.book_reader import edition_key


class NativeAudioTests(unittest.TestCase):
    url='https://library.example.invalid'
    get=fixture.BookReaderTests.get
    change=fixture.BookReaderTests.change
    login=fixture.BookReaderTests.login

    def setUp(self):
        fixture.BookReaderTests.setUp(self)
        self.identity=52
        self.parts=[self.reading/'Part 10.mp3',self.reading/'Part 2.mp3']
        self.data=b'Fictional audio bytes, not a real audiobook.'
        for part in self.parts:part.write_bytes(self.data)
        self.edition=edition_key(self.parts[1],self.parts[1].stat())
        self.endpoint=f'/api/catalog/{self.identity}/audio/{self.edition}'
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            item={'kind':'audiobook','title':'Fictional audio','ref':'hardcover:audiobook:52'}
            db.execute('INSERT INTO catalog VALUES(?,?,?,?,?,?)',(self.identity,'audiobook','hardcover','52',item['title'],json.dumps(item)))
            db.execute("""INSERT INTO acquisition_job(catalog_id,unit_key,unit,state,imported,updated)
                VALUES(?,'audio','{}','available',?,'2026-12-02')""",(self.identity,json.dumps(
                {'files':[part.name for part in self.parts],'existing':True})))
        self.login()

    def account_client(self,identity,admin=False):
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            if identity!=1:
                db.execute('INSERT OR IGNORE INTO gather_user(id,username,display_name,is_admin) VALUES(?,?,?,?)',
                           (identity,'fixture-'+str(identity),'Fixture member',int(admin)))
            proof=AuthSessions(db,self.app.secret_key).create(identity,{'provider':'fixture','server_id':'isolated','remote_id':str(identity)})
        client=self.app.test_client()
        with client.session_transaction(base_url=self.url) as user:
            user.update(user_id=identity,media_session=proof,csrf='fixture')
        return client

    def test_authorized_stream_has_ranges_and_offline_download(self):
        catalog=self.get(f'/api/catalog/{self.identity}/readers').json
        self.assertEqual([row['label'] for row in catalog['audio']],['Part 2','Part 10'])
        self.assertNotIn(str(self.root),json.dumps(catalog))
        with self.get(self.endpoint+'/stream',headers={'Range':'bytes=2-7'}) as piece:
            self.assertEqual(piece.status_code,206)
            self.assertEqual(piece.data,self.data[2:8])
            self.assertEqual(piece.headers['Content-Range'],f'bytes 2-7/{len(self.data)}')
            self.assertEqual(piece.mimetype,'audio/mpeg')
            self.assertIn('no-store',piece.headers['Cache-Control'])
        with self.get(self.endpoint+'/stream?download=1') as copy:
            self.assertEqual(copy.status_code,200)
            self.assertIn('attachment',copy.headers['Content-Disposition'])
            self.assertEqual(copy.data,self.data)
        self.assertEqual(self.get(self.endpoint+'/stream',headers={'Range':'bytes=2000-2001'}).status_code,416)

    def test_explicitly_ordered_recording_and_finished_part_resume(self):
        # Files are recorded in reverse order. Playback uses the part numbers,
        # but only within this recording, never across a second imported edition.
        first,second=self.reading/'Part 1.mp3',self.parts[1]
        first.write_bytes(self.data+b' opening')
        opening=edition_key(first,first.stat())
        def install(parts):
            with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
                db.execute('UPDATE acquisition_job SET imported=? WHERE catalog_id=?',
                           (json.dumps({'files':[p.name for p in parts],'existing':True}),self.identity))
        self.assertNotIn('parts',self.get(self.endpoint+'/position').json)
        install([second,first])
        self.assertEqual(self.get(self.endpoint+'/position').json['parts'],[
            {'edition':opening,'label':'Part 1'},{'edition':self.edition,'label':'Part 2'}])
        path=f'/api/catalog/{self.identity}/audio/{opening}/position'
        self.assertEqual(self.change(path,{'position':90,'duration':90,'finished':True,'revision':None}).status_code,200)
        response=self.get(f'/api/catalog/{self.identity}/readers').json
        self.assertEqual([r['edition'] for r in response['audio'] if r['resume']],[self.edition])
        install([first,second,Path('Part 3.mp3')])
        self.assertNotIn('parts',self.get(self.endpoint+'/position').json)
        install([first,second,first])
        self.assertNotIn('parts',self.get(self.endpoint+'/position').json)
        install([first,second])
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            db.execute("""INSERT INTO acquisition_job(catalog_id,unit_key,unit,state,imported,updated)
                VALUES(?,'other-edition','{}','available',?,'2026-12-02')""",
                (self.identity,json.dumps({'files':[second.name,self.parts[0].name],'existing':True})))
        self.assertNotIn('parts',self.get(self.endpoint+'/position').json)

    def test_offline_shell_is_public_but_audio_and_progress_are_account_bound(self):
        visitor=self.app.test_client()
        with visitor.get('/offline-audiobooks/',base_url=self.url) as shell:
            self.assertEqual(shell.status_code,200)
            self.assertIn(b'Offline audiobooks',shell.data)
            self.assertIn("media-src 'self' blob:",shell.headers['Content-Security-Policy'])
        with visitor.get('/offline-audiobooks/worker.js',base_url=self.url) as worker:
            self.assertEqual(worker.status_code,200)
            self.assertRegex(worker.data,rb'storiesonhand-offline-player-[a-f0-9]{16}')
            self.assertNotIn(b'ASSET_REVISION',worker.data)
        self.assertEqual(visitor.get(self.endpoint+'/stream?offline=1',base_url=self.url).status_code,401)
        with self.get(self.endpoint+'/stream?offline=1') as data:
            self.assertEqual(data.headers['X-SOH-Audio-Owner'],'1')
            self.assertEqual(data.data,self.data)
            self.assertIn('no-store',data.headers['Cache-Control'])
        with self.get(self.endpoint+'/stream') as data:
            self.assertNotIn('X-SOH-Audio-Owner',data.headers)
        self.assertEqual(self.get(self.endpoint+'/position?offline=1').json['owner'],'1')
        self.assertNotIn('owner',self.get(self.endpoint+'/position').json)
        from unittest.mock import patch
        with patch('storiesonhand_web.audio_player.OFFLINE_BYTES',1):
            self.assertEqual(self.get(self.endpoint+'/stream?offline=1').status_code,413)

    def test_offline_position_requires_the_current_authenticated_owner(self):
        client=self.account_client(1)
        path=self.endpoint+'/position?offline=1'
        payload={'position':25.0,'duration':90.0,'finished':False,'revision':None}
        for owner in (None,'2'):
            headers={'X-CSRF-Token':'fixture'}
            if owner:headers['X-SOH-Audio-Owner']=owner
            self.assertEqual(client.post(path,json=payload,headers=headers,base_url=self.url).status_code,403)
            self.assertEqual(self.get(path).json['position'],0)
        result=client.post(path,json=payload,
             headers={'X-CSRF-Token':'fixture','X-SOH-Audio-Owner':'1'},base_url=self.url)
        self.assertEqual(result.status_code,200,result.json)
        self.assertEqual(result.json['owner'],'1')
        self.assertEqual(self.get(path).json['position'],25)

    def test_cross_device_resume_and_stale_progress_conflict(self):
        peer=self.account_client(1);headers={'X-CSRF-Token':'fixture'}
        path=self.endpoint+'/position'
        old=peer.get(path,base_url=self.url).json
        payload={'position':25.0,'duration':90.0,'finished':False,'revision':None}
        first=self.change(path,payload)
        self.assertEqual(first.status_code,200,first.json)
        self.assertIsNone(old['revision'])
        late=peer.post(path,json=dict(payload,position=12.0),headers=headers,base_url=self.url)
        self.assertEqual(late.status_code,409)
        revision=peer.get(path,base_url=self.url).json['revision']
        self.assertEqual(revision,first.json['revision'])
        self.assertEqual(peer.post(path,json=dict(payload,position=90.0,finished=True,revision=revision),
                                  headers=headers,base_url=self.url).status_code,200)
        self.assertTrue(self.get(path).json['finished'])
        self.assertEqual(self.get(path).json['position'],90)

    def test_file_and_position_access_are_separate_from_catalog_visibility(self):
        viewer=self.account_client(2)
        self.assertEqual(viewer.get(f'/api/catalog/{self.identity}/readers',base_url=self.url).json['audio'],[])
        self.assertEqual(viewer.get(self.endpoint+'/stream',base_url=self.url).status_code,403)
        self.assertEqual(viewer.get(self.endpoint+'/position',base_url=self.url).status_code,403)
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            db.execute("INSERT INTO blocked_title VALUES('hardcover:audiobook:52',?,'fixture')",(self.identity,))
        self.assertEqual(self.get(self.endpoint+'/stream').status_code,403)

    def test_changed_file_and_impossible_positions_fail_closed(self):
        path=self.endpoint+'/position'
        for change in ({'position':31},{'duration':50*3600},{'position':True},{'finished':True}):
            self.assertEqual(self.change(path,dict({'position':2,'duration':30,'finished':False,'revision':None},**change)).status_code,400)
        self.parts[1].write_bytes(self.data+b' changed')
        self.assertEqual(self.get(self.endpoint+'/stream').status_code,403)
        self.assertEqual(self.get(path).status_code,403)

    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'),'FFmpeg is needed for a synthetic audio fixture')
    def test_short_encoded_mp3_survives_stream_delivery(self):
        part=self.parts[1]
        subprocess.run(['ffmpeg','-v','error','-y','-f','lavfi','-i','sine=frequency=380:duration=0.2',
                        '-c:a','libmp3lame',str(part)],check=True,capture_output=True,timeout=15)
        edition=edition_key(part,part.stat())
        received=self.root/'received.mp3'
        with self.get(f'/api/catalog/{self.identity}/audio/{edition}/stream') as stream:
            self.assertEqual(stream.status_code,200)
            received.write_bytes(stream.data)
        probe=subprocess.run(['ffprobe','-v','error','-show_entries','stream=codec_name','-of','json',str(received)],
                             check=True,capture_output=True,text=True,timeout=15)
        self.assertEqual(json.loads(probe.stdout)['streams'][0]['codec_name'],'mp3')

    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'),'FFmpeg is needed for a synthetic M4B chapter fixture')
    def test_embedded_m4b_chapters_are_read_from_verified_handle(self):
        part=self.reading/'Fixture chapters.m4b'
        metadata=self.root/'fixture-metadata.txt'
        metadata.write_text(';FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=400\ntitle=Fictional opening\n'
                            '[CHAPTER]\nTIMEBASE=1/1000\nSTART=400\nEND=800\ntitle=Fictional closing\n',encoding='utf-8')
        subprocess.run(['ffmpeg','-v','error','-y','-f','lavfi','-i','sine=frequency=380:duration=0.8',
                        '-i',str(metadata),'-map_chapters','1','-c:a','aac','-f','ipod',str(part)],
                       check=True,capture_output=True,timeout=15)
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            db.execute('UPDATE acquisition_job SET imported=? WHERE catalog_id=?',
                       (json.dumps({'files':[part.name],'existing':True}),self.identity))
        media=edition_key(part,part.stat())
        result=self.get(f'/api/catalog/{self.identity}/audio/{media}/chapters')
        self.assertEqual(result.status_code,200,result.json)
        self.assertEqual(result.json['items'],[{'start':0.0,'title':'Fictional opening'},{'start':0.4,'title':'Fictional closing'}])


@unittest.skipUnless(shutil.which('node'),'Node is required for browser playback tests')
class AudioBrowserTests(unittest.TestCase):
    def test_resume_and_lifecycle(self):
        result=subprocess.run(['node','--test',str(Path(__file__).with_name('browser_audio_player.cjs'))],
                              text=True,capture_output=True,timeout=15)
        self.assertEqual(result.returncode,0,result.stdout+result.stderr)
