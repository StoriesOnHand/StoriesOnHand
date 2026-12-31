"""File operations must see mapped playback, including paused sessions."""
from pathlib import Path
from unittest.mock import patch
import json,secrets,tempfile,unittest
from storiesonhand_web.inventory import LibraryInventory


class Reply:
 def __init__(self,data,status=200):self.data=data;self.status_code=status
 def __enter__(self):return self
 def __exit__(self,*args):pass
 def iter_content(self,_):yield json.dumps(self.data).encode()


class PlaybackGuardTests(unittest.TestCase):
 def setUp(self):
  self.temp=tempfile.TemporaryDirectory();self.addCleanup(self.temp.cleanup);self.root=Path(self.temp.name);self.video=self.root/'library';self.video.mkdir();self.movie=self.video/'Film.mkv';self.movie.write_bytes(b'fixture')
  self.config={'public_url':'https://app.example.invalid','data_dir':str(self.root),'engine':{'library_root':str(self.video)},
   'media_providers':{'jellyfin':{'url':'https://server.example.invalid','server_id':'fictional'}},
   'user_directory':{'jellyfin':{'api_key':secrets.token_urlsafe(24)}},
   'library_inventory':{'path_mappings':{'jellyfin':{'/media':str(self.video)}}}}
  self.inventory=LibraryInventory(self.config)

 def test_paused_video_is_protected_but_audio_is_not_video_playback(self):
  with patch('storiesonhand_web.inventory.requests.Session') as factory:
   session=factory.return_value;session.get.side_effect=[Reply({'Id':'fictional'}),Reply([
    {'NowPlayingItem':{'Type':'Movie','Path':'/media/Film.mkv'},'PlayState':{'IsPaused':True}},
    {'NowPlayingItem':{'Type':'Audio','Path':'/music/Track.flac'}}])]
   self.assertEqual(self.inventory.active_paths(),{str(self.movie)})
   self.assertNotIn('X-Emby-Token',session.get.call_args_list[0].kwargs['headers']);session.close.assert_called_once()

 def test_unmapped_playback_does_not_claim_library_is_idle(self):
  with patch('storiesonhand_web.inventory.requests.Session') as factory:
   factory.return_value.get.side_effect=[Reply({'Id':'fictional'}),Reply([{'NowPlayingItem':{'Type':'Episode','Path':'/unknown/Episode.mkv'}}])]
   with self.assertRaisesRegex(ValueError,'folder mapping'):self.inventory.active_paths()

 def test_wrong_server_or_failed_status_is_a_refusal(self):
  for reply in (Reply({'Id':'other'}),Reply({},status=503)):
   with self.subTest(status=reply.status_code),patch('storiesonhand_web.inventory.requests.Session') as factory:
    factory.return_value.get.return_value=reply
    with self.assertRaises(ValueError):self.inventory.active_paths()
    self.assertEqual(factory.return_value.get.call_count,1)

 def test_empty_valid_sessions_are_idle_and_no_connectors_need_no_calls(self):
  with patch('storiesonhand_web.inventory.requests.Session') as factory:
   factory.return_value.get.side_effect=[Reply({'Id':'fictional'}),Reply([])]
   self.assertEqual(self.inventory.active_paths(),set())
  self.config['media_providers']={}
  with patch('storiesonhand_web.inventory.requests.Session') as factory:
   self.assertEqual(self.inventory.active_paths(),set());factory.assert_not_called()

 def test_alternate_editions_are_protected_even_while_paused(self):
  other=self.video/'Other.mkv';other.write_bytes(b'fictional edition')
  for provider in ('emby','jellyfin'):
   for field in ('media_providers','user_directory'):
    self.config[field]={provider:next(iter(self.config[field].values()))}
   self.config['library_inventory']['path_mappings']={provider:{'/media':str(self.video)}}
   with self.subTest(provider=provider),patch('storiesonhand_web.inventory.requests.Session') as factory:
    item={'Type':'Movie','Path':'/media/Film.mkv','MediaSources':[{'Path':'/media/Other.mkv'}]}
    rows=[{'NowPlayingItem':item,'PlayState':{'IsPaused':True}}]
    factory.return_value.get.side_effect=[Reply({'Id':'fictional'}),Reply(rows)]*2
    self.assertEqual(self.inventory.active_paths(),{str(self.movie),str(other)})
    item['MediaSources'].append({'Path':'/unmapped/Film.mkv'})
    with self.assertRaises(ValueError):self.inventory.active_paths()

 def test_plex_partial_sessions_or_parts_cannot_report_idle(self):
  self.config.update(media_providers={'plex':{'server_id':'fictional'}},services={'plex':{'url':'https://plex.example.invalid'}},
   user_directory={'plex':{'token':secrets.token_urlsafe(24)}},library_inventory={'path_mappings':{'plex':{'/media':str(self.video)}}})
  def check(payload):
   with patch('storiesonhand_web.plex_inventory.requests.Session') as factory:
    factory.return_value.get.side_effect=[Reply({'MediaContainer':{'machineIdentifier':'fictional'}}),Reply({'MediaContainer':payload})]
    return self.inventory.active_paths()
  self.assertEqual(check({'size':0}),set())
  parts=[{'file':'/media/Film.mkv'},{'file':'/unknown/Other.mkv'}]
  rows=[{'type':'movie','ratingKey':'9','Media':[{'Part':parts}]}]
  for bad in ({},{'size':1},{'totalSize':2,'Metadata':[]},{'size':1,'Metadata':rows}):
   with self.subTest(bad=bad),self.assertRaises(ValueError):check(bad)
  parts[1].clear()
  with self.assertRaises(ValueError):check({'Metadata':rows})
  other=self.video/'Other.mkv';other.write_bytes(b'fictional second part')
  parts[1]['file']='/media/Other.mkv'
  self.assertEqual(check({'size':'1','Metadata':rows}),{str(self.movie),str(other)})

 def test_plex_session_uses_exact_identity_and_real_part_paths(self):
  self.config.update(media_providers={'plex':{'server_id':'fictional'}},services={'plex':{'url':'https://plex.example.invalid'}},
   user_directory={'plex':{'token':secrets.token_urlsafe(24)}},library_inventory={'path_mappings':{'plex':{'/media':str(self.video)}}})
  with patch('storiesonhand_web.plex_inventory.requests.Session') as factory:
   factory.return_value.get.side_effect=[Reply({'MediaContainer':{'machineIdentifier':'fictional'}}),
    Reply({'MediaContainer':{'Metadata':[{'ratingKey':'7','type':'movie','Media':[{'Part':[{'file':'/media/Film.mkv'}]}]}]}})]
   self.assertEqual(self.inventory.active_paths(),{str(self.movie)})

 def test_plex_session_missing_parts_can_fetch_only_fixed_numeric_metadata(self):
  self.config.update(media_providers={'plex':{'server_id':'fictional'}},services={'plex':{'url':'https://plex.example.invalid'}},
   user_directory={'plex':{'token':secrets.token_urlsafe(24)}},library_inventory={'path_mappings':{'plex':{'/media':str(self.video)}}})
  with patch('storiesonhand_web.plex_inventory.requests.Session') as factory:
   factory.return_value.get.side_effect=[Reply({'MediaContainer':{'machineIdentifier':'fictional'}}),
    Reply({'MediaContainer':{'Metadata':[{'ratingKey':'7','type':'movie'}]}}),
    Reply({'MediaContainer':{'Metadata':[{'Media':[{'Part':[{'file':'/media/Film.mkv'}]}]}]}})]
   self.assertEqual(self.inventory.active_paths(),{str(self.movie)})
   self.assertTrue(factory.return_value.get.call_args.args[0].endswith('/library/metadata/7'))
