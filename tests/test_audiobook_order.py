"""Disc playback and physical imports with disposable fictional media."""
from pathlib import Path
import json
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from storiesonhand_core.audiobook_order import tagged_order,path_sequence
from storiesonhand_web.audio_player import playlist
from storiesonhand_web.engine import Engine
from storiesonhand_web.services import InvalidDownload


class AudiobookOrderTests(unittest.TestCase):
    def test_only_one_complete_disc_layout_can_play_through(self):
        root=Path('/fixture')
        group=[(root,Path(p)) for p in ('Book/CD 2/Track 1.mp3','Book/CD 1/Track 2.mp3','Book/CD 1/Track 1.mp3')]
        files=dict(zip('abc',group))
        self.assertEqual(playlist(files,[group],'a'),('c','b','a'))
        self.assertEqual(playlist(files,[group,group[:2]],'a'),())
        self.assertEqual(playlist(dict(a=group[0],b=group[1]),[group],'a'),())
        for paths in (
            ('Book/Disc 1 - Track 1.mp3','Book/Disc 3 - Track 1.mp3'),
            ('Book/CD 1/Track 1.mp3','Other book/CD 2/Track 1.mp3'),
            ('Book/CD 1/Track 2.mp3','Book/CD 1/Track 1.mp3','Book/CD 2/Track 2.mp3'),
            ('Book/Disc 1 - Track 1.mp3','Book/CD 2/Track 1.mp3'),
        ):
            with self.subTest(paths=paths):self.assertEqual(path_sequence([(root,Path(p)) for p in paths]),())

    def test_tag_totals_and_order_are_explicit(self):
        make=lambda disc,track:{'format':{'duration':'20','tags':{'disc':disc,'track':track}}}
        self.assertEqual(tagged_order([make('2/2','1/1'),make('1/2','1/1')]),((2,1),(1,1)))
        for records in ([make('1/3','1/1'),make('2/3','1/1')],
                        [make('1/2','1/2'),make('2/2','1/1')],
                        [make('2','1'),make('1','none')]):
            self.assertEqual(tagged_order(records),())

    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'),'FFmpeg needed for fictional multipart media')
    def test_downloaded_discs_with_duplicate_basenames_are_imported_without_changes(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);source=root/'downloads'/'recording';library=root/'library'
            engine=Engine({'data_dir':directory,'engine':{'downloads_root':str(source.parent),'test_library':str(library)}},None)
            for disc,tone in ((1,520),(2,640)):
                file=source/f'source-{disc}'/'Audio.mp3';file.parent.mkdir(parents=True)
                subprocess.run(['ffmpeg','-v','error','-f','lavfi','-i',f'sine=frequency={tone}:duration=16',
                    '-metadata','album=Fictional Book','-metadata',f'disc={disc}/2','-metadata','track=1/1',
                    '-c:a','libmp3lame',str(file)],check=True,capture_output=True,timeout=20)
            job={'catalog_id':1,'selected_release':2,'unit':json.dumps({'_language':{'language':'en'}})}
            item={'kind':'audiobook','title':'Fictional Book','destination':'Audiobooks'}
            before={file:file.read_bytes() for file in source.rglob('*.mp3')}
            review=engine.import_files(job,None,item,local_source=source,preview=True)
            self.assertFalse(library.exists())
            self.assertEqual([Path(row['destination']).name for row in review['files']],
                             ['Disc 01 - Track 01.mp3','Disc 02 - Track 01.mp3'])
            with patch('storiesonhand_web.storage.shutil.disk_usage') as space:
                space.return_value.free=1024**4
                delivered=engine.import_files(job,None,item,local_source=source,review_digest=review['digest'])
            files=[library/name for name in delivered]
            self.assertEqual([path.name for path in files],['Disc 01 - Track 01.mp3','Disc 02 - Track 01.mp3'])
            self.assertEqual([path.read_bytes() for path in files],[value for _,value in sorted(before.items())])
            self.assertEqual({file:file.read_bytes() for file in before},before)
            with patch.object(engine,'validate_file',return_value={'format':{'duration':'40'}}):
                with self.assertRaisesRegex(InvalidDownload,'share a filename'):
                    engine.import_files(job,None,item,local_source=source)
