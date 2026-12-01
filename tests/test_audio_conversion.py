"""Ordering and opt-in compatibility without using real media."""
import hashlib
import json
from pathlib import Path
import sqlite3
import unittest
from contextlib import closing

from storiesonhand_core.library import Library
from storiesonhand_core.profiles import Profiles
from storiesonhand_core.reading_identity import ReadingProfiles
from storiesonhand_web.audio_conversion import ordered_parts
from storiesonhand_web.engine import Engine
from storiesonhand_web.services import ServiceError


def record(track=None,disc='1'):
    tags={'disc':disc}
    if track:tags['track']=track
    return {'format':{'duration':'40.5','tags':tags},'streams':[{'codec_type':'audio','channels':1}]}


class AudioConversionTests(unittest.TestCase):
    def test_order_uses_numbered_tags_not_file_names(self):
        files=[Path('a-second.flac'),Path('z-first.mp3')]
        result=ordered_parts(files,[record('02/02'),record('01/02')])
        self.assertEqual([part[1] for part in result],list(reversed(files)))

    def test_multiple_ambiguous_or_incomplete_parts_are_not_reencoded(self):
        files=[Path('one.mp3'),Path('two.flac')]
        for records in ([record(),record('2')],[record('1'),record('1')],[record('1'),record('4')],
                        [record('1'),record('1','3')]):
            with self.subTest(records=records),self.assertRaises(ServiceError):ordered_parts(files,records)

    def test_default_profile_preserves_prior_in_flight_signature(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.row_factory=sqlite3.Row
            Library(db);Profiles(db)
            profile=ReadingProfiles(db)
            item={'kind':'audiobook','destination':'Audiobooks'}
            definition=profile.all()['audiobook']
            self.assertEqual(definition.pop('convertM4b'),False)
            old=hashlib.sha256(json.dumps([definition,None],sort_keys=True).encode()).hexdigest()
            self.assertEqual(Engine.profile_signature(db,item),old)
            profile.save('audiobook',definition)
            self.assertEqual(Engine.profile_signature(db,item),old)
            profile.save('audiobook',dict(definition,convertM4b=True))
            self.assertNotEqual(Engine.profile_signature(db,item),old)
            with self.assertRaises(ValueError):
                profile.save('audiobook',dict(definition,formats=['mp3','m4b'],convertM4b=True))
