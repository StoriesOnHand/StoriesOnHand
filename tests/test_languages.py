import json
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch
from storiesonhand_core.acquisition import Jobs,assess
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.languages import LanguagePreferences,browser_language,language,verify_streams
from storiesonhand_web.engine import Engine
from storiesonhand_web.services import InvalidDownload

class LanguageTests(unittest.TestCase):
 def setUp(self):
  self.db=sqlite3.connect(':memory:');self.db.row_factory=sqlite3.Row;self.library=Library(self.db);self.jobs=Jobs(self.db)
  self.item={'kind':'movie','provider':'tmdb','providerId':'1','ref':'tmdb:movie:1','title':'Example Film','year':'2024','language':'ja'}
  self.identity=self.library.catalog(kind='movie',provider='tmdb',provider_id='1',title='Example Film',metadata=self.item)
 def tearDown(self):self.db.close()
 def test_browser_language_uses_quality_and_regional_tags(self):
  self.assertEqual(browser_language('fr-CA, en;q=0.8'),'fr');self.assertEqual(browser_language('de;q=0,es-MX;q=0.9,en;q=0.5'),'es')
  self.assertIsNone(browser_language('xx;q=1,en;q=invalid'));self.assertEqual(language('jpn'),'ja')
 def test_explicit_preference_is_not_overwritten_by_another_browser(self):
  p=LanguagePreferences(self.db);p.save(1,{'preferredLanguage':'fr','foreignAudio':'original'});p.detect(1,'de-DE')
  self.assertEqual(p.policy(1),{'language':'fr','foreignAudio':'original'});self.assertEqual(p.policy(2)['language'],'en')
 def test_same_title_different_languages_never_share_a_job(self):
  p=LanguagePreferences(self.db);p.detect(1,'en-US');p.detect(2,'fr-FR');p.detect(3,'en-GB')
  ids=[self.library.request(Principal(i,True),self.identity) for i in [1,2,3]]
  jobs=[self.jobs.enqueue(i,self.identity) for i in ids]
  self.assertEqual(jobs[0],jobs[2]);self.assertNotEqual(jobs[0],jobs[1])
 def test_language_snapshot_survives_settings_change_and_episode_expansion(self):
  p=LanguagePreferences(self.db);p.detect(1,'fr-FR');r=self.library.request(Principal(1,True),self.identity)
  self.jobs.enqueue(r,self.identity);p.save(1,{'preferredLanguage':'de'})
  child=self.jobs.enqueue(r,self.identity,{'key':'s01e01','season':1,'episode':1})
  self.assertEqual(json.loads(self.db.execute('SELECT unit FROM acquisition_job WHERE id=?',(child,)).fetchone()[0])['_language']['language'],'fr')
 def test_deleted_request_id_cannot_reuse_someone_elses_language(self):
  p=LanguagePreferences(self.db);p.detect(1,'fr-FR');p.detect(2,'de-DE')
  old=self.library.request(Principal(1,True),self.identity);self.jobs.enqueue(old,self.identity)
  self.jobs.detach(old)
  with self.db:self.db.execute('DELETE FROM request WHERE id=?',(old,))
  new=self.library.request(Principal(2,True),self.identity);job=self.jobs.enqueue(new,self.identity)
  self.assertEqual(json.loads(self.db.execute('SELECT unit FROM acquisition_job WHERE id=?',(job,)).fetchone()[0])['_language']['language'],'de')
 def release(self,suffix):return {'title':'Example.Film.2024.2160p.WEB-DL.'+suffix,'protocol':'usenet','size':19*1024**3}
 def test_dual_audio_scores_above_original_with_matching_subtitles(self):
  unit={'_language':{'language':'en','foreignAudio':'dual'}}
  a=assess(self.release('Japanese.English.English.Subs'),self.item,unit)
  b=assess(self.release('Japanese.English.Subs'),self.item,unit)
  self.assertTrue(a['eligible']);self.assertTrue(b['eligible']);self.assertGreater(a['score'],b['score'])
  unknown=assess(self.release('Japanese.English'),self.item,unit)
  self.assertGreater(b['score'],unknown['score'])
 def test_provider_tracks_override_title_claims_and_separate_captions(self):
  from storiesonhand_core.languages import release_languages
  release=dict(self.release('Japanese.English.Subs'),languages=['fr'],subtitleLanguages=['de'])
  self.assertEqual(release_languages(release),({'fr'},{'de'}))
  self.assertFalse(assess(release,self.item,{'_language':{'language':'en','foreignAudio':'dual'}})['eligible'])
  self.assertEqual(release_languages(self.release('JPN.Subs:English')),({'ja'},{'en'}))
  self.assertEqual(release_languages(self.release('JPN.[Subs:English]')),({'ja'},{'en'}))
  self.assertEqual(release_languages(self.release('Japanese.[Subtitles:English]')),({'ja'},{'en'}))
  self.assertEqual(release_languages({'title':'The_French_Connection_1971_ENG'},['The French Connection']),({'en'},set()))

 def test_known_wrong_audio_or_subtitles_cannot_auto_download(self):
  unit={'_language':{'language':'en','foreignAudio':'dual'}}
  self.assertFalse(assess(self.release('French.French.Subs'),self.item,unit)['eligible'])
  self.assertFalse(assess(self.release('Japanese.French.Subs'),self.item,unit)['eligible'])
 def test_language_word_in_movie_title_is_not_audio_evidence(self):
  item=dict(self.item,title='The French Connection',language='en',year='1971')
  release=dict(self.release(''),title='The.French.Connection.1971.2160p.WEB-DL')
  self.assertTrue(assess(release,item,{'_language':{'language':'en','foreignAudio':'dual'}})['eligible'])
 def test_reading_editions_follow_native_language(self):
  item=dict(self.item,kind='book',authors=['Jane Author'])
  r={'title':'Jane.Author.Example.Film.French.EPUB','size':2000000,'protocol':'usenet'}
  self.assertFalse(assess(r,item,{'_language':{'language':'en','foreignAudio':'dual'}})['eligible'])
  self.assertTrue(assess(r,item,{'_language':{'language':'fr','foreignAudio':'dual'}})['eligible'])
 def test_real_streams_require_original_audio_and_native_subtitles(self):
  item=dict(self.item,_language={'language':'en','foreignAudio':'dual'})
  streams=[{'codec_type':'audio','tags':{'language':'jpn'}},{'codec_type':'audio','tags':{'language':'eng'}},{'codec_type':'subtitle','tags':{'language':'eng'}}]
  verify_streams(streams,item)
  with self.assertRaises(ValueError):verify_streams(streams[:2],item)
  with self.assertRaises(ValueError):verify_streams(streams[1:],item)
  verify_streams(streams[:1],dict(item,_externalSubtitles=['en']))
 def test_chinese_audio_with_english_dialogue_needs_no_dub(self):
  item=dict(self.item,kind='tv',language='zh',_language={'language':'en','foreignAudio':'dual'})
  audio={'codec_type':'audio','tags':{'language':'cmn'}}
  sub={'codec_type':'subtitle','tags':{'language':'eng'}}
  verify_streams([audio,sub],item)
  verify_streams([audio,dict(sub,tags={'language':'und','title':'English (SDH)'})],item)
  for invalid in (dict(sub,disposition={'forced':1}),dict(sub,tags={'language':'eng','title':'Forced'}),dict(sub,tags={'language':'fr','title':'English'})):
   with self.assertRaisesRegex(ValueError,'Subtitles'):verify_streams([audio,invalid],item)
 def test_sidecar_subtitles_are_language_tagged_and_bounded(self):
  with tempfile.TemporaryDirectory() as folder:
   file=Path(folder)/'Film.mkv';file.write_bytes(b'example')
   good=Path(folder)/'Film.en.srt';good.write_text('1\n00:00:01,000 --> 00:00:03,000\nHello\n',encoding='utf-8')
   (Path(folder)/'Film.fr.srt').write_text('invalid',encoding='utf-8')
   (Path(folder)/'Other.en.srt').write_text(good.read_text(),encoding='utf-8')
   self.assertEqual(Engine.subtitle_files(file),[(good,'en')])
