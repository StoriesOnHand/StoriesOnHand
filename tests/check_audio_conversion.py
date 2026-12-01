"""Exercise the real optional encoder with generated audio, no network or user files."""
from contextlib import nullcontext
from array import array
import json
from pathlib import Path
import subprocess
import sqlite3
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0,str(Path(__file__).resolve().parents[1]))

from storiesonhand_web.engine import Engine, JobChanged
from storiesonhand_web.services import ServiceError
from storiesonhand_core.library import Principal
from storiesonhand_core.profiles import Profiles


def main():
    with TemporaryDirectory() as path:
        root=Path(path)
        downloads=root/'downloads';downloads.mkdir()
        staged=downloads/'fictional';staged.mkdir()
        testing=root/'testing';testing.mkdir()
        for name,track,frequency in (('a-second.mp3','2/2','620'),('z-first.mp3','1/2','430')):
            subprocess.run(['ffmpeg','-v','error','-f','lavfi','-i','sine=frequency='+frequency+':duration=16',
                            '-metadata','album=Fictional Book','-metadata','track='+track,
                            '-c:a','libmp3lame',str(staged/name)],check=True,timeout=10)
        expected={p:p.read_bytes() for p in staged.iterdir()}
        config={'data_dir':str(root),'disable_background':True,'engine':{
            'downloads_root':str(downloads),'test_library':str(testing),'minimum_free_gb':0}}
        engine=Engine(config,None,None)
        item={'kind':'audiobook','title':'Fictional Book','authors':['A. Example'],'destination':'Audiobooks',
              'language':'en','_language':{'language':'en','foreignAudio':'original'},
              '_readingProfile':{'maximumGB':1,'convertM4b':True}}
        job={'catalog_id':1,'id':1,'selected_release':'fixture','unit':'{}'}
        def run(cancelled=None):
            return engine.import_files(job,'',item,local_source=staged,cancelled=cancelled,publication_guard=nullcontext)
        try:run(lambda:True)
        except JobChanged:pass
        else:raise AssertionError('Cancellation must stop conversion.')
        assert not list(testing.rglob('*.m4b'))
        imported=run()
        assert len(imported)==1 and imported[0].endswith('.m4b')
        output=testing/imported[0]
        probed=json.loads(subprocess.check_output(['ffprobe','-v','error','-show_format','-show_chapters',
                                                  '-of','json',str(output)],timeout=10))
        assert 31 < float(probed['format']['duration']) < 34
        chapters=[chapter.get('tags',{}).get('title') for chapter in probed['chapters']]
        assert chapters==['Part 01','Part 02'],chapters
        assert probed['format']['tags']['artist']=='A. Example'
        for start,expected_hz in ((1,430),(20,620)):
            samples=array('h',subprocess.check_output(['ffmpeg','-v','error','-ss',str(start),'-i',str(output),
                          '-t','0.2','-ac','1','-ar','44100','-f','s16le','-'],timeout=10))
            crossings=sum(a<0<=b for a,b in zip(samples,samples[1:]))
            assert abs(crossings*5-expected_hz)<20
        first=output.read_bytes()
        assert run()==imported and output.read_bytes()==first
        output.write_bytes(b'Different existing file')
        try:run()
        except ServiceError as error:assert 'already uses this filename' in str(error)
        else:raise AssertionError('An existing named file must never be overwritten.')
        assert output.read_bytes()==b'Different existing file'
        assert all(p.read_bytes()==value for p,value in expected.items())
        assert not list(testing.rglob('.stories-audio-*'))
        other=testing/'Scan-only';other.mkdir()
        (testing/'Audiobooks').rename(testing/'Original fixture')
        (testing/'Audiobooks').symlink_to(other,target_is_directory=True)
        try:run()
        except ServiceError as error:assert 'approved, direct library folder' in str(error)
        else:raise AssertionError('An intermediate link must never redirect a conversion.')
        assert list(other.iterdir())==[]
        with sqlite3.connect(engine.database) as db:
            folder=Profiles(db).save_folder(Principal(1,True,True),name='Audiobooks',path='/fixture-books',kind='audiobook')
            db.execute('UPDATE library_folder SET path=? WHERE id=?',(str(testing/'Audiobooks'),folder))
        config['engine'].update(import_mode='shared-library',library_root=str(testing),
                                library_write_roots=[str(testing/'Audiobooks')])
        try:run()
        except ServiceError as error:assert 'approved, direct library folder' in str(error)
        else:raise AssertionError('A symlinked write root must never authorize another shared-library folder.')
        assert list(other.iterdir())==[]
    print('Verified album order, chapters, metadata, safe retry, cancellation and source preservation.')


if __name__=='__main__':
    main()
