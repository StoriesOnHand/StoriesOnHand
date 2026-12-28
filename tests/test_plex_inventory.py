"""Read-only Plex inventory acceptance with fictional server metadata/files."""
from contextlib import closing
from pathlib import Path
from unittest.mock import patch
import json
import secrets
import sqlite3
import tempfile
import unittest

from storiesonhand_web.inventory import LibraryInventory
from storiesonhand_web.plex_inventory import PlexInventory


class Response:
    status_code = 200
    def __init__(self, container=None, raw=None, status=200):
        self.status_code = status
        self.raw = raw if raw is not None else json.dumps({'MediaContainer': container or {}}).encode()
    def __enter__(self):return self
    def __exit__(self, *args):pass
    def iter_content(self, _):yield self.raw


class PlexInventoryTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.library = self.root / 'library'
        self.library.mkdir()
        self.config = {'public_url':'https://app.example.invalid', 'data_dir':str(self.root),
            'engine':{'library_root':str(self.library)},
            'media_providers':{'plex':{'server_id':'fictional-server'}},
            'services':{'plex':{'url':'https://plex.example.invalid'}},
            'user_directory':{'plex':{'token':secrets.token_urlsafe(24)}},
            'library_inventory':{'path_mappings':{'plex':{'/media':str(self.library)}}}}
        self.inventory = LibraryInventory(self.config)
        self.session_patch = patch('storiesonhand_web.plex_inventory.requests.Session')
        self.session = self.session_patch.start().return_value
        self.addCleanup(self.session_patch.stop)

    def file(self, name):
        path = self.library / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b'fictional-media')
        return str(path)

    def row(self, identity='10', kind='movie', tmdb='123', path='/media/Film.mkv', **extra):
        return {'ratingKey':identity, 'type':kind, 'Guid':[{'id':'tmdb://'+tmdb}],
            'Media':[{'height':1080, 'videoCodec':'h264', 'Part':[{'file':path}]}], **extra}

    def responses(self, *responses, sections=None):
        self.session.get.side_effect = [Response({'machineIdentifier':'fictional-server'}),
            Response({'Directory':sections if sections is not None else [{'key':'1','type':'movie'}]}), *responses]

    def test_movie_series_and_multi_episode_file_have_exact_file_backed_refs(self):
        movie = self.file('Film.mkv'); episode = self.file('Series/S01E02-E03.mkv')
        self.responses(Response({'Metadata':[self.row()], 'totalSize':1}),
            Response({'Metadata':[self.row('20','show','456')], 'totalSize':1}),
            Response({'Metadata':[self.row('30','episode', path='/media/Series/S01E02-E03.mkv',
                grandparentRatingKey='20', parentIndex=1, index=2, indexEnd=3)], 'totalSize':1}),
            sections=[{'key':'1','type':'movie'}, {'key':'2','type':'show'}])
        rows = self.inventory.media('plex')
        self.assertEqual(rows[0][1]['paths'], [movie]);self.assertEqual(rows[1][1]['paths'], [episode])
        self.assertIn('tmdb:tv:456:s01e03', rows[1][1]['refs'])
        self.assertIn('tmdb:anime:456:s01e02', rows[1][1]['refs'])
        self.assertEqual(rows[0][1]['video'][movie]['height'],1080)
        self.assertFalse(self.session.trust_env)
        self.session.close.assert_called_once()
        for call in self.session.get.call_args_list:
            self.assertFalse(call.kwargs['allow_redirects']);self.assertTrue(call.kwargs['stream'])

    def test_verifies_server_without_a_token_before_reading_private_library(self):
        self.session.get.return_value = Response({'machineIdentifier':'different-server'})
        with self.assertRaisesRegex(ValueError, 'identity changed'):self.inventory.media('plex')
        self.assertEqual(self.session.get.call_count,1)
        self.assertNotIn('X-Plex-Token',self.session.get.call_args.kwargs['headers'])

    def test_legacy_xml_identity_libraries_and_movie_metadata(self):
        self.file('Film.mkv')
        self.session.get.side_effect = [Response(raw=b'<MediaContainer machineIdentifier="fictional-server"/>'),
            Response(raw=b'<MediaContainer><Directory key="1" type="movie"/></MediaContainer>'),
            Response(raw=b'<MediaContainer totalSize="1"><Video ratingKey="10" type="movie" guid="com.plexapp.agents.themoviedb://123?lang=en"><Media height="1080"><Part file="/media/Film.mkv"/></Media></Video></MediaContainer>')]
        rows=self.inventory.media('plex');self.assertEqual(rows[0][1]['refs'],['tmdb:movie:123'])

    def test_missing_outside_and_ambiguous_files_are_not_matched_by_title(self):
        self.file('Film.mkv')
        rows=[self.row(),self.row('11',path='/media/missing.mkv'),self.row('12',path='/media/../../outside.mkv'),
            self.row('13',Guid=[{'id':'tmdb://123'},{'id':'tmdb://999'}]),self.row('14',Guid=[],title='Film')]
        self.responses(Response({'Metadata':rows,'totalSize':len(rows)}))
        self.assertEqual(len(self.inventory.media('plex')),1)

    def test_pagination_reads_each_page_and_rejects_repeated_identity(self):
        self.file('Film.mkv');self.file('Other.mkv')
        self.responses(Response({'Metadata':[self.row()], 'totalSize':2,'offset':0}),
            Response({'Metadata':[self.row('11',path='/media/Other.mkv')], 'totalSize':2,'offset':1}))
        with patch.object(PlexInventory,'PAGE_SIZE',1):rows=self.inventory.media('plex')
        self.assertEqual(len(rows),2)
        self.responses(Response({'Metadata':[self.row()], 'totalSize':2}),Response({'Metadata':[self.row()], 'totalSize':2}))
        with patch.object(PlexInventory,'PAGE_SIZE',1),self.assertRaisesRegex(ValueError,'repeated'):self.inventory.media('plex')

    def test_incomplete_snapshot_does_not_delete_previous_matches(self):
        payload={'kind':'movie','refs':['tmdb:movie:123'],'paths':[self.file('Film.mkv')]}
        with closing(self.inventory.connection()) as db,db:db.execute('INSERT INTO inventory_item VALUES(?,?,?)',('plex','10',json.dumps(payload)))
        self.responses(Response({'Metadata':[], 'totalSize':3}))
        self.inventory.sync()
        with closing(self.inventory.connection()) as db:
            self.assertEqual(db.execute('SELECT count(*) FROM inventory_item').fetchone()[0],1)
            self.assertEqual(db.execute("SELECT ok FROM inventory_status WHERE source='plex'").fetchone()[0],0)

    def test_ignores_progress_user_data_and_non_video_sections(self):
        self.file('Film.mkv')
        self.responses(Response({'Metadata':[self.row(viewCount=123,User={'name':'Fictional viewer'},viewOffset=777)],'totalSize':1}),
            sections=[{'key':'1','type':'movie'},{'key':'3','type':'artist'},{'key':'4','type':'photo'}])
        rows=self.inventory.media('plex');encoded=json.dumps(rows)
        for private_field in ('viewCount','Fictional viewer','viewOffset'):self.assertNotIn(private_field,encoded)
        self.assertEqual(self.session.get.call_count,3)

    def test_oversized_responses_and_invalid_pagination_fail_closed(self):
        self.session.get.return_value=Response(raw=b' '*101)
        with patch.object(PlexInventory,'MAX_RESPONSE',100),self.assertRaisesRegex(ValueError,'oversized'):self.inventory.media('plex')
        for total in (True,-1,'bad',50001):
            self.responses(Response({'Metadata':[],'totalSize':total}))
            with self.subTest(total=total),self.assertRaises(ValueError):self.inventory.media('plex')

    def test_episode_requires_verified_parent_and_numbers(self):
        self.file('Film.mkv')
        self.responses(Response({'Metadata':[self.row('20','show','456')],'totalSize':1}),
            Response({'Metadata':[self.row('30','episode',grandparentRatingKey='missing',parentIndex=1,index=1),
                self.row('31','episode',grandparentRatingKey='20',parentIndex=-1,index=2)],'totalSize':2}),
            sections=[{'key':'2','type':'show'}])
        self.assertEqual(self.inventory.media('plex'),[])

    def test_failed_http_and_global_item_budget_keep_snapshot_unpublished(self):
        self.responses(Response(status=302))
        with self.assertRaises(ValueError):self.inventory.media('plex')
        self.responses(Response({'Metadata':[self.row(),self.row('11')],'totalSize':2}))
        with patch.object(PlexInventory,'MAX_ITEMS',1),self.assertRaises(ValueError):self.inventory.media('plex')

    def test_symlink_outside_library_is_never_inventory_evidence(self):
        outside=self.root/'outside.mkv';outside.write_bytes(b'fictional')
        try:(self.library/'Film.mkv').symlink_to(outside)
        except OSError:self.skipTest('Host does not permit test symlinks.')
        self.responses(Response({'Metadata':[self.row()],'totalSize':1}))
        self.assertEqual(self.inventory.media('plex'),[])
