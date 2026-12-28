"""Run inside an isolated container with a second tmpfs at /tmp/soh-move/Archive."""
import json
import sqlite3
import sys
from contextlib import closing
from pathlib import Path
from unittest.mock import Mock

sys.path.insert(0,str(Path(__file__).resolve().parents[1]))

from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.library import Library, Principal
from storiesonhand_core.profiles import Profiles
from storiesonhand_web.engine import Engine
from storiesonhand_web.video_library_actions import VideoLibraryActions


def main():
    root = Path('/tmp/soh-move')
    archive = root / 'Archive'
    assert root.is_mount() and archive.is_mount() and root.stat().st_dev != archive.stat().st_dev
    movies = root / 'Movies'
    movies.mkdir()
    downloads = root / 'Downloads'
    downloads.mkdir()
    original = movies / 'Fictional (2024).mkv'
    original.write_bytes(b'fictional library move test')
    sidecar = original.with_suffix('.en.srt')
    sidecar.write_bytes(b'1\n00:00:01,000 --> 00:00:02,000\nFictional\n')
    admin = Principal(1, True, True)
    item = {'kind':'movie','title':'Fictional','provider':'tmdb','providerId':'123',
            'ref':'tmdb:movie:123','destination':'Movies','year':2024}
    config = {'data_dir':str(root),'disable_background':True,'engine':{
        'import_mode':'shared-library','library_root':str(root),
        'library_write_roots':[str(movies),str(archive)],'downloads_root':str(downloads)}}
    inventory = Mock()
    inventory.entries.return_value = []
    inventory.active_paths.return_value = set()
    with closing(sqlite3.connect(root / 'gather.sqlite3')) as db:
        db.row_factory = sqlite3.Row
        library, jobs, profiles = Library(db), Jobs(db), Profiles(db)
        catalog_id = library.catalog(kind='movie',provider='tmdb',provider_id='123',
                                     title=item['title'],metadata=item)
        request = library.request(admin, catalog_id)
        job = jobs.enqueue(request, catalog_id)
        jobs.update(job,state='available',imported=json.dumps(
            {'root':'library','existing':False,'files':[str(original.relative_to(root))]}))
        for index,path in enumerate((movies,archive)):
            folder = profiles.save_folder(admin,name=path.name,path=f'/fixture-{index}',kind='movie')
            with db:db.execute('UPDATE library_folder SET path=? WHERE id=?',(str(path),folder))
        actions = VideoLibraryActions(Engine(config,None,inventory),db)
        plan = actions.move_preview(admin,catalog_id,item,folder)
        assert plan['fileCount'] == 2 and 'crossing filesystems' in plan['message']
        expected = {p.name:p.read_bytes() for p in (original,sidecar)}
        assert list(archive.iterdir()) == []
        assert actions.execute(admin,catalog_id,item,plan['planId'],item['title'])['movedFiles'] == 2
        assert {p.name:p.read_bytes() for p in archive.iterdir()} == expected
        assert list(movies.iterdir()) == [] and list(downloads.iterdir()) == []
        assert json.loads(db.execute('SELECT imported FROM acquisition_job WHERE id=?',(job,)).fetchone()[0])['files'] == [
            str((archive / original.name).relative_to(root))]
    print('Verified original-to-destination transfer across two isolated Linux filesystems.')


if __name__ == '__main__':
    main()
