"""Fictional subtitle providers and temporary media only; no live downloads."""
from contextlib import closing
from pathlib import Path
from unittest.mock import patch,Mock
import json
import os
import sqlite3
import shutil
import subprocess
import time
import unittest

import test_video_workflows as fixtures
from storiesonhand_core.accounts import Accounts
from storiesonhand_core.schema import apply as apply_schema
from storiesonhand_core.community import Community
from storiesonhand_web.subtitles import Subtitles
from storiesonhand_web.subtitle_providers import SubtitleProviders,SubtitleProviderError,clean_srt,movie_hash,remote

SRT=b'1\n00:00:01,000 --> 00:00:03,000\nA fictional caption.\n'


class SubtitleProviderTests(unittest.TestCase):
    def test_release_keys_preserve_international_titles(self):
        from storiesonhand_web.subtitle_providers import release_matches
        for one,two in [('星の島','月の島'),('日出','日落'),('בוקר','לילה'),('가을','여름')]:
            self.assertFalse(release_matches(one,two))
            self.assertFalse(release_matches(one+'.S01E02.1080p',two+'.S01E02.1080p'))
            self.assertTrue(release_matches(one+'.S01E02.mkv',one+' S01E02.srt'))
        self.assertFalse(release_matches('...','---'))
        self.assertTrue(release_matches('Café.1080p','Cafe\u0301 1080p'))

    def test_encoding_evidence_only_orders_manual_choices(self):
        from storiesonhand_web.subtitle_providers import rank_matches
        def choice(release,downloads,exact=False,hashed=False):
            return dict(release=release,downloads=downloads,exact=exact,hashMatch=hashed,hearingImpaired=False)
        rows=[choice('Other.BluRay.1080p',500),choice('Other.WEB-DL.720p',70),
              choice('Other.WEB-DL.1080p',2),choice('Title.WEB-DL.1080p',1,True),
              choice('Verified',0,True,True)]
        rank_matches(rows,{'release':'Title.WEB-DL.1080p'},'any')
        self.assertEqual([r['downloads'] for r in rows],[0,1,2,70,500])
        self.assertFalse(any(r['exact'] for r in rows[2:]))

    def test_malformed_markup_is_bounded_before_tag_parsing(self):
        start=time.monotonic()
        for length in (8000,32000,1_000_000):
            malformed=SRT.replace(b'A fictional caption.',b'<'*length)
            if length>10000:
                with self.assertRaises(SubtitleProviderError):clean_srt(malformed)
            else:clean_srt(malformed)
        self.assertLess(time.monotonic()-start,2)

    def test_episode_queries_use_parent_imdb_and_server_side_variant_filters(self):
        identity={'tmdbId':42,'imdbId':'tt0000042','season':1,'episode':2}
        with patch('storiesonhand_web.subtitle_providers.document',return_value={'data':[]}) as remote:
            SubtitleProviders.opensubtitles(identity,'en',{'api_key':'fictional'},hearing='exclude',forced=True)
        params=remote.call_args.kwargs['params']
        self.assertEqual(params['parent_imdb_id'],42);self.assertNotIn('imdb_id',params)
        self.assertEqual(params['foreign_parts_only'],'only');self.assertEqual(params['hearing_impaired'],'exclude')

    def test_srt_validation_rejects_webpages_bad_times_and_active_markup(self):
        self.assertEqual(clean_srt(SRT),SRT)
        self.assertNotIn(b'<b>',clean_srt(SRT.replace(b'A fictional',b'<b>A fictional</b>')))
        for bad in (b'<html>Denied</html>',SRT.replace(b'03,000',b'00,000'),SRT.replace(b'01,000',b'61,000'),b'x'*4_000_001,SRT+b'\0',SRT.replace(b'caption.',b'<script>unsafe</script>')):
            with self.subTest(size=len(bad)),self.assertRaises(SubtitleProviderError):clean_srt(bad)

    def test_movie_hash_reads_only_the_edges(self):
        import io
        content=b'\0'*131072;stream=io.BytesIO(content)
        self.assertEqual(movie_hash(stream,len(content)),f'{len(content):016x}')
        self.assertIsNone(movie_hash(io.BytesIO(b'small'),5))

    def test_opensubtitles_requires_verified_feature_episode_language_and_single_file(self):
        identity={'tmdbId':42,'season':1,'episode':2,'hash':'0123456789abcdef','release':'Fictional.S01E02.1080p-GROUP'}
        attrs={'language':'en','feature_details':{'parent_tmdb_id':42,'season_number':1,'episode_number':2},'files':[{'file_id':123}],
            'release':'Fictional.S01E02.1080p-GROUP','moviehash_match':False,'download_count':3}
        variants=[attrs,dict(attrs,feature_details={'parent_tmdb_id':99,'season_number':1,'episode_number':2}),dict(attrs,language='es'),dict(attrs,files=[{'file_id':1},{'file_id':2}])]
        with patch('storiesonhand_web.subtitle_providers.document',return_value={'data':[{'attributes':v} for v in variants]}) as remote:
            rows=SubtitleProviders.opensubtitles(identity,'en',{'api_key':'fictional'},hearing='any',forced=False)
        self.assertEqual(len(rows),1);self.assertTrue(rows[0]['exact']);self.assertFalse(rows[0]['hashMatch'])
        self.assertEqual(remote.call_args.kwargs['params']['parent_tmdb_id'],42)

    def test_busy_provider_respects_bounded_retry_after_and_closes(self):
        from storiesonhand_web.subtitle_providers import response_bytes
        for status,header,expected in [(429,'7200',7200),(429,'60',3600),(503,'invalid',900),
                                       (429,'99999999',604800),(503,'Thu, 01 Jan 1970 02:00:00 GMT',7200)]:
            response=Mock(status_code=status,headers={'Retry-After':header})
            with patch('storiesonhand_web.subtitle_providers.time.time',return_value=0), self.assertRaises(SubtitleProviderError) as raised:
                response_bytes(response,1024)
            self.assertEqual(raised.exception.retry_after,expected)
            response.close.assert_called_once()

    def test_only_capable_providers_count_and_longest_outage_wins(self):
        providers=SubtitleProviders({'services':{'subdl':{'api_key':'fictional'}}})
        with patch('storiesonhand_web.subdl.search') as fallback:
            with self.assertRaisesRegex(SubtitleProviderError,'OpenSubtitles'):
                providers.search({'tmdbId':42},'en',forced=True)
            fallback.assert_not_called()
            providers.config['services']['opensubtitles']={'api_key':'fictional'}
            fallback.side_effect=SubtitleProviderError('Busy',retry_after=43200)
            with patch.object(providers,'opensubtitles',side_effect=SubtitleProviderError('Unavailable')):
                with self.assertRaises(SubtitleProviderError) as raised:
                    providers.search({'tmdbId':42},'en')
                self.assertEqual(raised.exception.retry_after,43200)

    def test_bad_rows_and_failed_secondary_provider_keep_valid_choices(self):
        identity=dict(tmdbId=42,tvdbId=5,season=1,episode=2,release='月の島.S01E02')
        attrs=dict(language='en',feature_details=dict(parent_tmdb_id=42,season_number=1,episode_number=2),
                   files=[dict(file_id=42)],release='星の島.S01E02',download_count='unknown')
        data=[None,{},dict(attributes=None),dict(attributes=dict(attrs,files=[None])),
              dict(attributes=dict(attrs,feature_details=None)),dict(attributes=attrs)]
        providers=SubtitleProviders({'services':{'opensubtitles':{'api_key':'fictional'}}})
        with patch('storiesonhand_web.subtitle_providers.document',side_effect=[{'data':data},{'shows':None}]):
            results,partial=providers.search(identity,'en')
        self.assertTrue(partial)
        self.assertEqual(len(results),1)
        self.assertFalse(results[0]['exact'])
        self.assertEqual(results[0]['downloads'],0)

    def test_download_never_sends_api_key_to_signed_file_host_or_follows_external_url(self):
        p=SubtitleProviders({'services':{'opensubtitles':{'api_key':'fictional'}}});candidate={'provider':'opensubtitles','fileId':7}
        with patch('storiesonhand_web.subtitle_providers.document',return_value={'link':'https://www.opensubtitles.com/download/fictional'}),patch('storiesonhand_web.subtitle_providers.remote',return_value=SRT) as remote:
            self.assertEqual(p.download(candidate),SRT);self.assertNotIn('headers',remote.call_args.kwargs)
        for url in ('http://www.opensubtitles.com/download/x','https://www.opensubtitles.com.attacker.invalid/x','https://name@www.opensubtitles.com/x','http://127.0.0.1/x'):
            with patch('storiesonhand_web.subtitle_providers.document',return_value={'link':url}),patch('storiesonhand_web.subtitle_providers.remote') as remote,self.assertRaises(SubtitleProviderError):p.download(candidate)
            remote.assert_not_called()

    def test_only_credential_free_file_redirects_may_use_the_two_download_hosts(self):
        def response(status,location=None):
            value=Mock(status_code=status,headers={'Location':location} if location else {})
            value.iter_content.return_value=[SRT];return value
        for target,allowed in [('https://dl.opensubtitles.com/file',True),('https://www.opensubtitles.com/file',True),('https://attacker.invalid/file',False),('http://dl.opensubtitles.com/file',False),('https://dl.opensubtitles.com:444/file',False),('https://user@dl.opensubtitles.com/file',False)]:
            with self.subTest(target=target),patch('storiesonhand_web.subtitle_providers.requests.Session') as make:
                session=make.return_value.__enter__.return_value
                session.request.side_effect=[response(302,target),response(200)]
                if allowed:self.assertEqual(remote('GET','https://www.opensubtitles.com/download/fictional',file_download=True),SRT)
                else:
                    with self.assertRaises(SubtitleProviderError):remote('GET','https://www.opensubtitles.com/download/fictional',file_download=True)
                    self.assertEqual(session.request.call_count,1)
                for call in session.request.call_args_list:self.assertNotIn('Api-Key',call.kwargs['headers'])
        with patch('storiesonhand_web.subtitle_providers.requests.Session') as make:
            session=make.return_value.__enter__.return_value;session.request.return_value=response(302,'https://dl.opensubtitles.com/file')
            with self.assertRaises(SubtitleProviderError):remote('GET','https://api.opensubtitles.com/api/v1/subtitles',headers={'Api-Key':'fictional'})
            self.assertEqual(session.request.call_count,1)
        with patch('storiesonhand_web.subtitle_providers.requests.Session') as make:
            session=make.return_value.__enter__.return_value;session.request.return_value=response(302,'https://dl.opensubtitles.com/loop')
            with self.assertRaises(SubtitleProviderError):remote('GET','https://www.opensubtitles.com/download/fictional',file_download=True)
            self.assertEqual(session.request.call_count,3)
        with patch('storiesonhand_web.subtitle_providers.requests.Session') as make:
            with self.assertRaises(SubtitleProviderError):remote('GET','https://www.opensubtitles.com/download/fictional',headers={'Api-Key':'fictional'},file_download=True)
            make.assert_not_called()

    def test_gestdown_accepts_only_verified_tvdb_and_safe_relative_download(self):
        responses=[{'shows':[{'id':'fictional-show','tvDbId':88}]},{'matchingSubtitles':[
            {'subtitleId':'subtitle-wrong','language':'es','completed':True,'downloadUri':'/subtitles/download/subtitle-wrong'},
            {'subtitleId':'subtitle-one','version':'Fictional.S01E02-GROUP','completed':True,'downloadUri':'/subtitles/download/subtitle-one','hearingImpaired':False},
            {'subtitleId':'subtitle-two','version':'Fictional','completed':True,'downloadUri':'https://attacker.invalid/file','hearingImpaired':False}]}]
        with patch('storiesonhand_web.subtitle_providers.document',side_effect=responses):
            rows=SubtitleProviders.gestdown({'tvdbId':88,'season':1,'episode':2,'release':'Fictional.S01E02-GROUP'},'en',hearing='any')
        self.assertEqual(len(rows),1);self.assertTrue(rows[0]['exact'])

    def test_gestdown_cataloged_pack_entries_are_individual_srt_files(self):
        ids=['sp_Abc123_entry_Def456','sp_Abc123_ep_2','sp_Abc123','sp_Abc123_entry_../outside']
        data=[{'shows':[{'id':'fictional-show','tvDbId':88}]},{'matchingSubtitles':[
            {'subtitleId':identity,'version':'Fictional.S01E02-GROUP','completed':True,'downloadUri':'/subtitles/download/'+identity}
            for identity in ids]+[{'subtitleId':ids[0],'version':'Fictional','completed':True,'downloadUri':'/subtitles/download/'+ids[1]}]}]
        with patch('storiesonhand_web.subtitle_providers.document',side_effect=data):
            rows=SubtitleProviders.gestdown({'tvdbId':88,'season':1,'episode':2,'release':'Fictional.S01E02-GROUP'},'en',hearing='any')
        self.assertEqual([r['fileId'] for r in rows],ids[:2])
        with patch('storiesonhand_web.subtitle_providers.remote',return_value=SRT) as remote:
            self.assertEqual(SubtitleProviders({}).download(rows[0]),SRT)
        self.assertTrue(remote.call_args.args[1].endswith('/subtitles/download/'+ids[0]))


class SubtitleWorkTests(unittest.TestCase):
    def setUp(self):
        fixtures.VideoWorkflowTests.setUp(self)
        Accounts(self.db,{'username':'Fictional owner'});Community(self.db);self.jobs.set_enabled(True)
        self.path=self.movies/'Fictional.Movie.2024.1080p-GROUP.mkv';self.path.write_bytes(b'fictional-video'*12000)
        self.inventory.entries.return_value=[{'paths':[str(self.path)],'refs':[self.item['ref']]}]
        self.item['imdbId']='tt0000042'
        with self.db:self.db.execute('UPDATE catalog SET metadata=? WHERE id=?',(json.dumps(self.item),self.identity))
        self.config['disable_background']=True
        apply_schema(self.db)
        self.work=Subtitles(self.engine)
        self.candidate={'id':'fictional-choice','provider':'gestdown','fileId':'fictional','uri':'/subtitles/download/fictional','release':self.path.stem,'language':'en','hearingImpaired':False,'forced':False,'exact':True,'hashMatch':False,'downloads':0}
        self.addCleanup(self.work.stop.set)

    def test_folder_language_precedence_and_queued_settings_invalidation(self):
        folder=self.db.execute("SELECT id FROM library_folder WHERE path=?",(str(self.movies),)).fetchone()[0]
        self.work.save_folder(self.db,self.admin,folder,['es'])
        self.assertEqual(self.work.settings(self.db,self.identity,self.path)['languages'],['es'])
        result=self.work.scan(self.db,self.admin,self.identity)
        self.assertEqual(result['queued'],1)
        row=self.db.execute('SELECT * FROM subtitle_job').fetchone()
        self.assertEqual(json.loads(row['policy'])['language'],'es')
        self.work.save_folder(self.db,self.admin,folder,['fr'])
        _,download=self.run_job(row)
        download.assert_not_called()
        self.work.save(self.db,self.admin,{'enabled':False,'languages':['en'],'hearing':'any','forced':False},self.identity)
        self.assertEqual(self.work.settings(self.db,self.identity,self.path)['languages'],['en'])
        self.work.save_folder(self.db,self.admin,folder,[])
        self.assertEqual(self.work.folder_profiles(self.db)[0]['languages'],[])

    def test_alternate_needs_preview_and_keeps_the_existing_file(self):
        original=self.path.with_suffix('.en.srt')
        original.write_bytes(SRT.replace(b'fictional',b'original'))
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity,upgrade=True)['queued'],1)
        row=self.db.execute('SELECT * FROM subtitle_job').fetchone()
        _,download=self.run_job(row);download.assert_not_called()
        row=self.db.execute('SELECT * FROM subtitle_job').fetchone()
        self.assertEqual(row['state'],'review')
        choice=json.loads(row['candidates'])[0]['id']
        media=json.loads(row['identity']);media['timing']={'offsetMs':0,'fromFps':'same','toFps':'same'}
        with self.db:self.db.execute("UPDATE subtitle_job SET identity=?,selected=?,state='queued'",(json.dumps(media),choice))
        self.run_job(self.db.execute('SELECT * FROM subtitle_job').fetchone())
        reviewed=self.db.execute('SELECT * FROM subtitle_job').fetchone()
        self.assertEqual(reviewed['state'],'preview')
        self.assertEqual(list(original.parent.glob('*.srt')),[original])
        media['timingConfirmed']=True;encoded=json.dumps(media)
        with self.db:
            self.db.execute("UPDATE subtitle_job SET identity=?,state='queued'",(encoded,))
            self.db.execute('UPDATE subtitle_preview SET identity=?',(encoded,))
        _,download=self.run_job(self.db.execute('SELECT * FROM subtitle_job').fetchone())
        download.assert_not_called()
        self.assertEqual(original.read_bytes(),SRT.replace(b'fictional',b'original'))
        self.assertEqual([entry.read_bytes() for entry in original.parent.glob('*.alternate-*.srt')],[SRT])

    def test_flag_first_sidecars_require_explicit_unambiguous_language(self):
        for suffix,forced,sdh in (('.forced.ENG.srt',True,False),('.SDH.en.forced.srt',True,True),
                                   ('.default.CC.eng.srt',False,True),('.default.en.srt',False,False)):
            with self.subTest(suffix=suffix):
                sidecar=self.path.with_suffix(suffix)
                sidecar.write_bytes(SRT)
                policy=dict(language='en',forced=forced,hearing='any')
                self.assertTrue(self.work.existing_sidecar(self.path,policy))
                self.assertFalse(self.work.existing_sidecar(self.path,dict(policy,forced=not forced)))
                self.assertEqual(self.work.existing_sidecar(self.path,dict(policy,hearing='exclude')),not sdh)
                sidecar.rename(sidecar.with_suffix('.fixture'))
        for suffix in ('.forced.fr.en.srt','.forced.hi.en.srt','.forced.sdh.srt','.forced.eng.fr.srt','.forced.hi.srt'):
            self.path.with_suffix(suffix).write_bytes(SRT)
        self.assertFalse(self.work.existing_sidecar(self.path,dict(language='en',forced=True,hearing='any')))
        self.assertTrue(self.work.existing_sidecar(self.path,dict(language='hi',forced=True,hearing='exclude')))

    def test_both_english_tracks_persist_independently_across_restart(self):
        self.work.save(self.db,self.admin,dict(enabled=True,languages=['en'],forced=False,bothTracks=True,hearing='prefer'))
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity)['queued'],2)
        def track(forced):
            return next(r for r in self.db.execute('SELECT * FROM subtitle_job')
                        if json.loads(r['policy'])['forced']==forced)
        full=dict(self.candidate,hearingImpaired=True)
        forced=dict(self.candidate,forced=True,fileId='forced')
        wrong=dict(self.candidate,language='fr',hashMatch=True)
        # Skip a candidate on the forced job only. The same provider ID
        # remains eligible on the full track, including after a worker restart.
        forced['fileId']=full['fileId']
        self.run_job(track(True),candidates=[dict(forced,exact=False)])
        review=track(True)
        with self.db:self.work.exclude(self.db,review,json.loads(review['candidates'])[0]['id'])
        self.run_job(track(False),candidates=[wrong,forced,full])
        self.assertEqual(self.path.with_suffix('.en.sdh.srt').read_bytes(),SRT)
        self.work.stop.set()
        restart=fixtures.Engine(self.config,None,self.inventory)
        self.work=Subtitles(restart)
        self.addCleanup(self.work.stop.set)
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity)['queued'],1)
        _,download=self.run_job(track(True),candidates=[forced])
        download.assert_not_called()
        # Exercise the action against the same temporary job database.
        # The full admin and CSRF boundary is tested in test_subtitle_routes.
        from flask import Flask
        from storiesonhand_web.subtitle_routes import register
        app=Flask(__name__)
        app.testing=True
        register(app,restart,lambda:self.db,lambda:self.admin,lambda view:view,lambda _:self.item)
        self.addCleanup(app.extensions['subtitles'].stop.set)
        restored=app.test_client().post('/api/admin/subtitles/'+track(True)['id']+'/restore-exclusions',json={})
        self.assertEqual(restored.status_code,200,restored.text)
        self.assertFalse(self.work.excluded(self.db,track(True)['id']))
        caption=SRT.replace(b'fictional',b'forced')
        self.run_job(track(True),candidates=[wrong,full,forced],download=lambda _:caption)
        self.assertEqual(self.path.with_suffix('.en.forced.srt').read_bytes(),caption)
        def history(forced):
            return [r[0] for r in self.db.execute('SELECT state FROM subtitle_transition WHERE job_id=? ORDER BY seq',(track(forced)['id'],))]
        self.assertIn('release skipped',history(True))
        self.assertIn('all skips cleared',history(True))
        self.assertEqual(history(True)[-1],'available')
        self.assertNotIn('release skipped',history(False))
        self.assertNotIn('all skips cleared',history(False))
        self.assertEqual(self.path.with_suffix('.en.sdh.srt').read_bytes(),SRT)
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity,automatic=True)['queued'],0)
        self.assertEqual(self.db.execute("SELECT count(*) FROM subtitle_job WHERE state='available'").fetchone()[0],2)

    def test_label_only_partial_tracks_leave_full_dialogue_searchable(self):
        from storiesonhand_web.embedded_subtitles import track_choices
        rows = [
            dict(index=i,codec_type='subtitle',codec_name='subrip',
                 tags={'language':code,'title':title},disposition={})
            for i,(code,title) in enumerate([
                ('eng','English (Forced)'),('eng','Signs & Songs'),
                ('eng','Director Commentary'),('und','English [SDH]'),
                ('fra','English'),('und','English / French')])]
        payload=json.dumps(dict(streams=rows)).encode()
        def probe(command, **kwargs):
            kwargs['stdout'].write(payload)
            return subprocess.CompletedProcess(command,0)
        with self.path.open('rb') as video, patch('subprocess.run', side_effect=probe):
            tracks=self.work.embedded(video,self.path)
        self.assertEqual(len(tracks),5)
        self.assertEqual([v['forced'] for v in tracks[:2]],[True,True])
        self.assertTrue(tracks[2]['hearingImpaired'])
        self.assertEqual([v['language'] for v in tracks[2:]],['en','fr',None])
        with patch('storiesonhand_web.embedded_subtitles.run_media',return_value=payload):
            choices=track_choices(None)
        self.assertTrue(choices[1]['forced'])
        self.assertTrue(choices[2]['commentary'])
        self.assertEqual(choices[3]['language'],'en')
        self.assertTrue(choices[3]['hearingImpaired'])

    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'),'FFmpeg fixture required')
    def test_forced_title_without_flag_does_not_suppress_full_search(self):
        caption=self.root/'forced-only.srt'
        caption.write_bytes(SRT)
        output=self.root/'forced-only.mkv'
        subprocess.run(['ffmpeg','-nostdin','-v','error','-f','lavfi','-i','color=black:s=160x90:r=1:d=3',
                        '-i',str(caption),'-map','0:v','-map','1:s','-c:v','mpeg4','-c:s','srt',
                        '-metadata:s:s:0','language=eng','-metadata:s:s:0','title=English (Forced)',
                        '-disposition:s:0','0',str(output)],check=True,timeout=20)
        self.path.write_bytes(output.read_bytes())
        self.work.save(self.db,self.admin,dict(enabled=True,languages=['en'],forced=False,bothTracks=True,hearing='any'))
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity)['queued'],2)
        with patch.object(self.work.providers,'search',return_value=([],False)) as search:
            for job in self.db.execute("SELECT * FROM subtitle_job WHERE state='queued'").fetchall():
                self.work.process(self.db,job)
            search.assert_called_once()
            self.assertFalse(search.call_args.kwargs['forced'])

    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'),'FFmpeg fixture required')
    def test_real_embedded_tracks_share_probe_and_ignore_commentary(self):
        caption=self.root/'fixture.srt'
        caption.write_bytes(SRT)
        output=self.root/'fixture.mkv'
        cmd=['ffmpeg','-nostdin','-v','error','-f','lavfi','-i','color=black:s=160x90:r=1:d=3',
             '-i',str(caption),'-map','0:v','-c:v','mpeg4','-c:s','srt']
        for index,(language,flag) in enumerate([('eng','comment'),('eng','forced'),('eng','hearing_impaired'),('fra','0')]):
            cmd+=['-map','1:s','-metadata:s:s:'+str(index),'language='+language,'-disposition:s:'+str(index),flag]
        subprocess.run(cmd+[str(output)],check=True,timeout=20)
        self.path.write_bytes(output.read_bytes())
        original=self.path.read_bytes()
        def check(hearing,missing):
            self.work.save(self.db,self.admin,dict(enabled=True,languages=['en'],forced=False,bothTracks=True,hearing=hearing))
            self.assertEqual(self.work.scan(self.db,self.admin,self.identity)['queued'],2)
            with patch.object(self.work,'embedded',wraps=self.work.embedded) as probe, \
                 patch.object(self.work.providers,'search',return_value=([],False)) as search, \
                 patch.object(self.work.providers,'download') as fetch:
                jobs=self.db.execute("SELECT * FROM subtitle_job WHERE state='queued'").fetchall()
                self.assertEqual(len(jobs),2)
                for job in jobs:self.work.process(self.db,job)
                probe.assert_called_once()
                fetch.assert_not_called()
                self.assertEqual(search.call_count,int(missing))
                for job in jobs:
                    state=self.db.execute('SELECT state FROM subtitle_job WHERE id=?',(job['id'],)).fetchone()[0]
                    forced=json.loads(job['policy'])['forced']
                    self.assertEqual(state,'missing' if missing and not forced else 'available')
        check('exclude',True)
        check('exclude',True)
        self.work.stop.set()
        self.work=Subtitles(fixtures.Engine(self.config,None,self.inventory))
        self.addCleanup(self.work.stop.set)
        check('prefer',False)
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity,automatic=True)['queued'],0)
        self.assertEqual(self.path.read_bytes(),original)

    def test_full_fallback_forced_outage_and_recovery_remain_independent(self):
        self.work.save(self.db,self.admin,dict(enabled=True,languages=['en'],forced=False,bothTracks=True,hearing='any'))
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity)['queued'],2)
        jobs={json.loads(r['policy'])['forced']:r for r in self.db.execute('SELECT * FROM subtitle_job')}
        full=dict(self.candidate,provider='subdl')
        forced=dict(self.candidate,provider='opensubtitles',fileId=22,forced=True)
        providers=SubtitleProviders({'services':{name:{'api_key':'fictional'} for name in ('opensubtitles','subdl')}})
        with patch.object(self.work,'providers',providers),patch.object(self.work,'embedded',return_value=[]), \
                patch.object(providers,'opensubtitles',side_effect=SubtitleProviderError('Quota',retry_after=43200)) as primary, \
                patch('storiesonhand_web.subdl.search',return_value=[full]) as fallback, \
                patch.object(providers,'download',return_value=SRT) as download:
            self.work.process(self.db,jobs[False])
            self.work.process(self.db,jobs[True])
            fallback.assert_called_once()
            download.assert_called_once()
            self.assertEqual(self.path.with_suffix('.en.srt').read_bytes(),SRT)
            self.assertFalse(self.path.with_suffix('.en.forced.srt').exists())
            row=self.db.execute('SELECT * FROM subtitle_job WHERE id=?',(jobs[True]['id'],)).fetchone()
            self.assertEqual(row['state'],'failed')
            self.assertAlmostEqual(row['due']-row['updated'],43200,delta=1)
            primary.side_effect=None
            primary.return_value=[forced]
            self.work.process(self.db,row)
            self.assertEqual(self.path.with_suffix('.en.forced.srt').read_bytes(),SRT)
            self.assertEqual(self.path.with_suffix('.en.srt').read_bytes(),SRT)
            self.assertEqual([call.args[0]['forced'] for call in download.call_args_list],[False,True])
            fallback.assert_called_once()

    def test_partial_provider_cooldown_survives_empty_search_and_failed_fallback(self):
        row=self.scan()
        with patch.object(self.work,'embedded',return_value=[]), patch.object(self.work.providers,'search') as search, \
                patch.object(self.work.providers,'download',side_effect=SubtitleProviderError('Busy',retry_after=900)):
            for choices,state in [([], 'missing'),([self.candidate],'failed')]:
                search.return_value=(choices,43200)
                self.work.process(self.db,row)
                row=self.db.execute('SELECT * FROM subtitle_job WHERE id=?',(row['id'],)).fetchone()
                self.assertEqual(row['state'],state)
                self.assertAlmostEqual(row['due']-row['updated'],43200,delta=1)

    def test_full_and_forced_are_independent(self):
        self.work.save(self.db,self.admin,dict(enabled=True,languages=['en'],forced=False,bothTracks=True,hearing='any'))
        result=self.work.scan(self.db,self.admin,self.identity)
        self.assertEqual(result['queued'],2)
        jobs={json.loads(r['policy'])['forced']:r for r in self.db.execute('SELECT * FROM subtitle_job')}
        self.assertEqual(set(jobs),{True,False})
        wrong=[dict(self.candidate,language='fr'),dict(self.candidate,forced=True)]
        _,download=self.run_job(jobs[False],candidates=wrong)
        download.assert_not_called()
        _,download=self.run_job(jobs[True],candidates=[self.candidate])
        download.assert_not_called()
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM subtitle_job WHERE state='missing'").fetchone()[0],2)

    def scan(self):
        result=self.work.scan(self.db,self.admin,self.identity)
        self.assertEqual(result['queued'],1)
        return self.db.execute('SELECT * FROM subtitle_job').fetchone()

    def run_job(self,row,*,candidates=None,download=None,embedded=None):
        with patch.object(self.work,'embedded',return_value=embedded or []),patch.object(self.work.providers,'search',return_value=([self.candidate] if candidates is None else candidates,False)) as search,patch.object(self.work.providers,'download',side_effect=download or (lambda _:SRT)) as fetch:
            self.work.process(self.db,row)
        return search,fetch

    def test_excluded_sdh_never_downloads_even_for_exact_hash(self):
        self.work.save(self.db,self.admin,{'enabled':True,'languages':['en'],'hearing':'exclude','forced':False})
        _,fetch=self.run_job(self.scan(),candidates=[dict(self.candidate,hearingImpaired=True,hashMatch=True)])
        fetch.assert_not_called()
        self.assertFalse(self.path.with_suffix('.en.srt').exists())

    def test_match_points_cannot_authorize_download(self):
        from storiesonhand_web.subtitle_providers import match_evidence
        partial=dict(self.candidate,exact=False,release='Show.WEB-DL.1080p',matchScore=100)
        self.assertEqual(match_evidence(partial,partial)['matchScore'],60)
        self.assertEqual(match_evidence(partial,{'release':'Show.BluRay.720p'}),
                         {'matchScore':0,'matchReasons':['Check source','Check resolution']})
        self.assertEqual(match_evidence(self.candidate,partial)['matchScore'],80)
        self.assertEqual(match_evidence(dict(self.candidate,hashMatch=True),partial)['matchScore'],100)
        _,fetch=self.run_job(self.scan(),candidates=[partial])
        fetch.assert_not_called()

    def queue_verified_upgrade(self):
        self.work.save(self.db,self.admin,{'enabled':True,'languages':['en'],'hearing':'any','forced':False,'upgradeDays':14})
        initial=self.scan()
        self.run_job(initial)
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity,automatic=True)['queued'],1)
        row=self.db.execute("SELECT * FROM subtitle_job WHERE json_extract(policy,'$.automaticUpgrade')=1").fetchone()
        original=self.path.with_suffix('.en.srt')
        self.assertEqual(original.read_bytes(),SRT)
        better=dict(self.candidate,fileId='verified-fixture',hashMatch=True)
        return row,original,better

    def test_only_stronger_verified_matches_can_upgrade_older_baselines(self):
        row,_,better=self.queue_verified_upgrade()
        baseline=json.loads(row['identity'])['subtitleBaseline']
        self.assertEqual(baseline.pop('matchScore'),80)
        self.assertTrue(self.work.is_verified_upgrade(better,baseline))
        for score in (100,101,True,-1,'80',None):
            self.assertFalse(self.work.is_verified_upgrade(better,dict(baseline,matchScore=score)))
        self.assertFalse(self.work.is_verified_upgrade(dict(better,hearingImpaired=None),baseline))
        self.assertFalse(self.work.is_verified_upgrade(dict(better,exact=1),baseline))
        self.assertFalse(self.work.is_verified_upgrade(dict(better,hashMatch=False,matchScore=100),baseline))

    def test_automatic_verified_upgrade_is_additive_and_not_repeated(self):
        row,original,better=self.queue_verified_upgrade()
        upgraded=SRT.replace(b'fictional',b'revised')
        _,download=self.run_job(row,candidates=[
            dict(better,fileId='wrong-variant',hearingImpaired=True),dict(better,fileId='unproven',hashMatch=False),better],
            download=lambda _:upgraded)
        self.assertEqual(download.call_args.args[0]['fileId'],'verified-fixture')
        self.assertEqual(original.read_bytes(),SRT)
        self.assertEqual(self.path.with_suffix('.en.verified.srt').read_bytes(),upgraded)
        saved=json.loads(self.db.execute('SELECT identity FROM subtitle_job WHERE id=?',(row['id'],)).fetchone()[0])
        self.assertEqual((saved['subtitleBaseline']['matchScore'],saved['verifiedMatchScore']),(80,100))
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity,automatic=True)['queued'],0)

    def test_existing_sidecar_accepts_reordered_flags_but_never_mixes_subtitle_types(self):
        captions=self.path.with_suffix('.ENG.SDH.Forced.SRT')
        captions.write_bytes(SRT)
        policy={'language':'en','forced':True,'hearing':'prefer'}
        self.assertTrue(self.work.existing_sidecar(self.path,policy))
        self.assertFalse(self.work.existing_sidecar(self.path,dict(policy,hearing='exclude')))
        self.assertFalse(self.work.existing_sidecar(self.path,dict(policy,forced=False)))
        captions.rename(self.path.with_suffix('.en.default.forced.ASS'))
        self.assertTrue(self.work.existing_sidecar(self.path,dict(policy,hearing='exclude')))

    def test_verified_upgrade_refuses_changed_baseline_after_provider_wait(self):
        row,original,better=self.queue_verified_upgrade()
        edited=SRT.replace(b'fictional',b'user edit')
        def changed(_):
            original.write_bytes(edited)
            return SRT.replace(b'fictional',b'revised')
        self.run_job(row,candidates=[better],download=changed)
        self.assertEqual(original.read_bytes(),edited)
        self.assertFalse(self.path.with_suffix('.en.verified.srt').exists())
        self.assertEqual(self.db.execute('SELECT state FROM subtitle_job WHERE id=?',(row['id'],)).fetchone()[0],'failed')

    def test_verified_upgrade_never_overwrites_an_existing_alternate(self):
        row,original,better=self.queue_verified_upgrade()
        alternate=self.path.with_suffix('.en.verified.srt')
        alternate.write_bytes(SRT.replace(b'fictional',b'existing'))
        search,download=self.run_job(row,candidates=[better],download=lambda _:SRT.replace(b'fictional',b'revised'))
        search.assert_not_called()
        download.assert_not_called()
        self.assertEqual(original.read_bytes(),SRT)
        self.assertEqual(alternate.read_bytes(),SRT.replace(b'fictional',b'existing'))

    def test_upgrade_target_created_during_search_prevents_download(self):
        row,original,better=self.queue_verified_upgrade()
        alternate=self.path.with_suffix('.en.verified.srt')
        def search(*args,**kwargs):
            alternate.write_bytes(b'existing alternate')
            return [better],False
        with patch.object(self.work,'embedded',return_value=[]),patch.object(self.work.providers,'search',side_effect=search),patch.object(self.work.providers,'download') as download:
            self.work.process(self.db,row)
        download.assert_not_called()
        self.assertEqual(alternate.read_bytes(),b'existing alternate')
        self.assertEqual(original.read_bytes(),SRT)

    def test_identical_provider_response_cannot_mask_a_user_edit(self):
        row,original,better=self.queue_verified_upgrade()
        def edit(_):
            original.write_bytes(b'my edited captions')
            return SRT
        self.run_job(row,candidates=[better],download=edit)
        self.assertEqual(original.read_bytes(),b'my edited captions')
        self.assertEqual(self.db.execute('SELECT state FROM subtitle_job WHERE id=?',(row['id'],)).fetchone()[0],'failed')
        self.assertFalse(self.path.with_suffix('.en.verified.srt').exists())

    def test_verified_upgrade_requires_new_hash_evidence_and_opt_in(self):
        row,original,better=self.queue_verified_upgrade()
        _,download=self.run_job(row,candidates=[dict(better,hashMatch=False),dict(better,fileId=self.candidate['fileId'])])
        download.assert_not_called()
        self.assertEqual(original.read_bytes(),SRT)
        self.assertFalse(self.path.with_suffix('.en.verified.srt').exists())
        self.work.save(self.db,self.admin,{'enabled':True,'languages':['en'],'hearing':'any','forced':False,'upgradeDays':0})
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity,automatic=True)['queued'],0)

    def test_automatic_upgrade_ignores_unmanaged_and_expired_subtitles(self):
        self.work.save(self.db,self.admin,{'enabled':True,'languages':['en'],'hearing':'any','forced':False,'upgradeDays':2})
        original=self.path.with_suffix('.en.srt')
        original.write_bytes(SRT)
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity,automatic=True)['queued'],0)
        original.unlink()
        initial=self.scan()
        self.run_job(initial)
        with self.db:self.db.execute("UPDATE subtitle_job SET identity=json_set(identity,'$.managedSubtitle.saved',?)",(time.time()-3*86400,))
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity,automatic=True)['queued'],0)

    def test_excluded_provider_file_stays_out_after_rescan(self):
        row=self.scan()
        first=dict(self.candidate,exact=False)
        self.run_job(row,candidates=[first])
        row=self.db.execute('SELECT * FROM subtitle_job').fetchone()
        ephemeral_id=json.loads(row['candidates'])[0]['id']
        with self.db:
            self.work.exclude(self.db,row,ephemeral_id)
        row=self.scan()
        _,download=self.run_job(row,candidates=[dict(first,exact=True,release='Changed release name')])
        download.assert_not_called()
        self.assertEqual(self.db.execute('SELECT state FROM subtitle_job').fetchone()[0],'missing')
        self.assertFalse(self.path.with_suffix('.en.srt').exists())
        row=self.scan()
        other=dict(first,exact=True,provider='subdl')
        _,download=self.run_job(row,candidates=[other])
        download.assert_called_once()
        self.assertEqual(self.path.with_suffix('.en.srt').read_bytes(),SRT)

    def test_skipped_and_duplicate_results_reveal_next_provider_files(self):
        row=self.scan()
        provider=self.work.providers
        results=[dict(self.candidate,provider='opensubtitles',fileId=i,exact=False) for i in range(1,104)]
        with self.db:
            self.db.execute('INSERT INTO subtitle_exclusion VALUES(?,?,?)',(row['id'],'opensubtitles','1'))
        with patch.object(provider,'config',{'services':{'opensubtitles':{'api_key':'fixture'}}}), \
             patch.object(provider,'opensubtitles',return_value=[results[0]]+results), \
             patch.object(self.work,'embedded',return_value=[]),patch.object(provider,'download') as fetch:
            self.work.process(self.db,row)
        stored=self.db.execute('SELECT state,candidates FROM subtitle_job').fetchone()
        self.assertEqual(stored['state'],'review')
        self.assertEqual([r['fileId'] for r in json.loads(stored['candidates'])],list(range(2,102)))
        fetch.assert_not_called()

    def test_rescanning_replaced_video_reconsiders_previous_exclusion(self):
        row=self.scan()
        with self.db:
            self.db.execute('INSERT INTO subtitle_exclusion VALUES(?,?,?)',(row['id'],'gestdown','fictional'))
        self.path.write_bytes(self.path.read_bytes()+b'new encode')
        row=self.scan()
        self.assertEqual(self.work.excluded(self.db,row['id']),set())

    def test_download_outage_uses_next_exact_provider_for_same_track(self):
        other=dict(self.candidate,provider='opensubtitles',fileId=42)
        choices=[self.candidate,dict(self.candidate,fileId='other'),
                 dict(other,language='fr',fileId=43),dict(other,forced=True,fileId=44),
                 dict(other,exact=False,fileId=45),other]
        _,fetch=self.run_job(self.scan(),candidates=choices,
                             download=[SubtitleProviderError('Fixture outage'),SRT])
        self.assertEqual([c.args[0]['fileId'] for c in fetch.call_args_list],['fictional',42])
        self.assertEqual(self.path.with_suffix('.en.srt').read_bytes(),SRT)
        self.assertEqual(self.db.execute('SELECT state FROM subtitle_job').fetchone()[0],'available')

    def test_provider_failures_keep_longest_retry_and_do_not_publish(self):
        choices=[self.candidate,dict(self.candidate,provider='opensubtitles',fileId=42)]
        before=time.time()
        _,fetch=self.run_job(self.scan(),candidates=choices,download=[
            SubtitleProviderError('Wait for quota',retry_after=7200),SubtitleProviderError('Offline')])
        state,due=self.db.execute('SELECT state,due FROM subtitle_job').fetchone()
        self.assertEqual((fetch.call_count,state),(2,'failed'))
        self.assertGreaterEqual(due,before+7200)
        self.assertFalse(self.path.with_suffix('.en.srt').exists())

    def test_restart_during_outage_prevents_another_provider_call(self):
        def stop(candidate):
            self.work.stop.set()
            raise SubtitleProviderError('Offline')
        choices=[self.candidate,dict(self.candidate,provider='opensubtitles',fileId=42)]
        _,fetch=self.run_job(self.scan(),candidates=choices,download=stop)
        self.assertEqual(fetch.call_count,1)
        self.assertFalse(self.path.with_suffix('.en.srt').exists())

    def test_exact_release_is_saved_beside_video_without_changing_it(self):
        source=self.path.read_bytes();row=self.scan();self.run_job(row)
        self.assertEqual(self.db.execute('SELECT state FROM subtitle_job').fetchone()[0],'available')
        self.assertEqual(self.path.with_suffix('.en.srt').read_bytes(),SRT);self.assertEqual(self.path.read_bytes(),source)
        self.assertFalse(list(self.movies.glob('.stories-subtitle-*')))

    def test_server_pause_during_title_override_download_stops_publication(self):
        enabled=dict(self.work.settings(self.db),enabled=True)
        self.work.save(self.db,self.admin,enabled)
        self.work.save(self.db,self.admin,enabled,catalog_id=self.identity)
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity,automatic=True)['queued'],1)
        job=self.db.execute('SELECT * FROM subtitle_job').fetchone()
        def pause(_candidate):
            self.work.save(self.db,self.admin,dict(enabled,enabled=False))
            return SRT
        self.run_job(job,download=pause)
        self.assertFalse(self.path.with_suffix('.en.srt').exists())
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity,automatic=True)['queued'],0)
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity)['queued'],1)

    def test_final_authorization_and_link_keep_the_database_writer_lock(self):
        row=self.scan();link=os.link;observed=[]
        def checked_link(*args,**kwargs):
            observed.append(self.db.in_transaction)
            self.assertTrue(self.db.in_transaction)
            return link(*args,**kwargs)
        with patch('storiesonhand_web.subtitles.os.link',side_effect=checked_link):self.run_job(row)
        self.assertEqual(observed,[True]);self.assertTrue(self.path.with_suffix('.en.srt').exists())

    def test_engine_restart_during_download_prevents_file_publication(self):
        row=self.scan()
        def download(candidate):self.engine.stop.set();return SRT
        self.run_job(row,download=download)
        self.assertFalse(self.path.with_suffix('.en.srt').exists())

    def test_failed_diagnostic_storage_still_backs_off_unexpected_provider_errors(self):
        row=self.scan()
        with patch.object(self.work,'embedded',return_value=[]),patch.object(self.work.providers,'search',side_effect=RuntimeError()),patch.object(self.engine.events,'record',return_value=None):self.work.process(self.db,row)
        result=self.db.execute('SELECT state,attempts,due FROM subtitle_job').fetchone()
        self.assertEqual(result['state'],'failed');self.assertEqual(result['attempts'],1);self.assertGreater(result['due'],time.time()+3000)

    def test_known_hearing_impaired_caption_is_named_separately(self):
        row=self.scan();self.run_job(row,candidates=[dict(self.candidate,hearingImpaired=True)])
        self.assertTrue(self.path.with_suffix('.en.sdh.srt').is_file());self.assertFalse(self.path.with_suffix('.en.srt').exists())
        self.work.save(self.db,self.admin,{'enabled':False,'languages':['en'],'hearing':'exclude','forced':False})
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity)['queued'],1)

    def test_automatic_tick_discovers_files_with_a_live_admin_and_stays_idle_when_disabled(self):
        self.work.tick();self.assertEqual(self.db.execute('SELECT count(*) FROM subtitle_job').fetchone()[0],0)
        self.work.save(self.db,self.admin,{'enabled':True,'languages':['en'],'hearing':'any','forced':False})
        with patch.object(self.work,'embedded',return_value=[]),patch.object(self.work.providers,'search',return_value=([],False)) as search:
            self.work.tick()
        search.assert_called_once();self.assertEqual(self.db.execute('SELECT state FROM subtitle_job').fetchone()[0],'missing')

    def test_automatic_scan_recovers_a_removed_sidecar_without_reprobing_embedded(self):
        self.work.save(self.db,self.admin,dict(self.work.settings(self.db),enabled=True))
        first=self.scan()
        self.run_job(first)
        sidecar=self.path.with_suffix('.en.srt')
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity,automatic=True)['existing'],1)
        sidecar.unlink()
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity,automatic=True)['queued'],1)
        job=self.db.execute('SELECT * FROM subtitle_job').fetchone()
        self.assertEqual(job['id'],first['id'])
        self.assertNotEqual(job['identity'],first['identity'])
        search,download=self.run_job(job,embedded=[{'language':'en','forced':False,'hearingImpaired':False}])
        search.assert_not_called();download.assert_not_called()
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity,automatic=True)['queued'],0)

    def test_empty_sidecar_is_not_a_match_or_overwritten(self):
        empty=self.path.with_suffix('.en.srt')
        empty.touch()
        row=self.scan();self.run_job(row)
        self.assertEqual(empty.read_bytes(),b'')
        self.assertEqual(self.db.execute('SELECT state FROM subtitle_job').fetchone()[0],'failed')

    def test_persistent_missing_subtitles_back_off_but_partial_outages_retry_soon(self):
        row=self.scan()
        with self.db:self.db.execute('UPDATE subtitle_job SET attempts=12 WHERE id=?',(row['id'],))
        row=self.db.execute('SELECT * FROM subtitle_job').fetchone()
        self.run_job(row,candidates=[])
        result=self.db.execute('SELECT state, due-updated AS delay FROM subtitle_job').fetchone()
        self.assertEqual((result['state'],result['delay']),('missing',604800))
        row=self.db.execute('SELECT * FROM subtitle_job').fetchone()
        with patch.object(self.work,'embedded',return_value=[]),patch.object(self.work.providers,'search',return_value=([],True)):
            self.work.process(self.db,row)
        result=self.db.execute('SELECT state, due-updated AS delay FROM subtitle_job').fetchone()
        self.assertEqual((result['state'],result['delay']),('missing',21600))

    def test_two_worker_instances_do_not_duplicate_downloads_after_elapsed_lease_time(self):
        self.scan();second=Subtitles(self.engine);downloads=[]
        def download(candidate):
            downloads.append(candidate['fileId'])
            # No wall-clock lease expiry may let another app generation own this work.
            with patch('storiesonhand_web.subtitles.time.time',return_value=time.time()+1000):second.tick()
            return SRT
        with patch.object(self.work,'embedded',return_value=[]),patch.object(self.work.providers,'search',return_value=([self.candidate],False)),patch.object(self.work.providers,'download',side_effect=download):self.work.tick()
        self.assertEqual(downloads,['fictional']);self.assertTrue(self.path.with_suffix('.en.srt').exists())

    def test_scanner_prioritizes_imports_and_ignores_discovery_only(self):
        def add(n):
            item=dict(self.item,ref='tmdb:movie:'+str(n),providerId=str(n),title='Film '+str(n))
            return self.lib.catalog(kind='movie',provider='tmdb',provider_id=str(n),title=item['title'],metadata=item)
        for n in range(300,317):add(n)
        recent=add(318)
        self.inventory.index={self.item['ref']:[{}]}
        with self.db:
            self.db.execute("""INSERT INTO acquisition_job(catalog_id,unit_key,unit,state,imported,updated)
                VALUES(?, 'title','{}','available','{}','now')""",(recent,))
        self.assertEqual(list(self.work.library_titles(self.db)),[recent,self.identity])
        self.work.save(self.db,self.admin,dict(enabled=True,languages=['en'],forced=False,hearing='any'))
        with patch.object(self.work,'scan',return_value={'hasMore':False}) as scan:
            self.work.tick()
            self.assertEqual([c.args[2] for c in scan.call_args_list],[recent,self.identity])

    def test_both_english_files_published_separately(self):
        self.config.setdefault('services',{})['opensubtitles']={'api_key':'fixture'}
        self.work.save(self.db,self.admin,dict(enabled=True,languages=['en'],forced=False,bothTracks=True,hearing='any'))
        self.work.scan(self.db,self.admin,self.identity)
        jobs=self.db.execute('SELECT * FROM subtitle_job').fetchall()
        self.assertEqual(len(jobs),2)
        selected=[]
        def provider(method,url,**kwargs):
            if url.endswith('/subtitles'):
                selected.append(kwargs['params']['foreign_parts_only'])
                return json.dumps({'data':[{'attributes':dict(language=language,foreign_parts_only=forced,
                    release=self.path.stem,feature_details=dict(imdb_id=42),files=[dict(file_id=key)])}
                    for key,language,forced in [(1,'fr',False),(2,'en',True),(3,'en',False)]]}).encode()
            if url.endswith('/download'):
                return json.dumps({'link':'https://dl.opensubtitles.com/'+str(kwargs['body']['file_id'])}).encode()
            return SRT.replace(b'fictional',('fixture-'+url.rsplit('/',1)[-1]).encode())
        with patch.object(self.work,'embedded',return_value=[]),patch('storiesonhand_web.subtitle_providers.remote',side_effect=provider):
            for job in jobs:self.work.process(self.db,job)
        self.assertCountEqual(selected,['only','exclude'])
        self.assertIn(b'fixture-3',self.path.with_suffix('.en.srt').read_bytes())
        self.assertIn(b'fixture-2',self.path.with_suffix('.en.forced.srt').read_bytes())
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity)['existing'],2)

    def test_automatic_scan_advances_past_first_twenty_files(self):
        paths=[]
        for index in range(23):
            path=self.movies/f'Fictional.Movie.Copy{index}.mkv';path.write_bytes(b'fictional-video');paths.append(str(path))
        self.inventory.entries.return_value=[{'paths':paths,'refs':[self.item['ref']]}]
        self.work.save(self.db,self.admin,{'enabled':True,'languages':['en'],'hearing':'any','forced':False})
        with patch.object(self.work,'process'):
            self.work.tick();self.assertEqual(self.db.execute('SELECT count(*) FROM subtitle_job').fetchone()[0],20)
            self.work.next_scan=0;self.work.tick();self.assertEqual(self.db.execute('SELECT count(*) FROM subtitle_job').fetchone()[0],23)

    def test_matching_audio_skips_only_opted_in_ordinary_subtitles(self):
        self.work.save(self.db,self.admin,{'enabled':False,'languages':['en'],'forced':False,'hearing':'any','skipMatchingAudio':True})
        row=self.scan()
        search,fetch=self.run_job(row,embedded=[{'kind':'audio','language':'en','forced':False,'hearingImpaired':False}])
        search.assert_not_called()
        fetch.assert_not_called()
        self.assertEqual(self.db.execute('SELECT state FROM subtitle_job WHERE id=?',(row['id'],)).fetchone()[0],'skipped')
    def test_existing_sidecar_and_embedded_subtitle_need_no_provider_download(self):
        row=self.scan();search,fetch=self.run_job(row,embedded=[{'language':'en','forced':False,'hearingImpaired':False}]);search.assert_not_called();fetch.assert_not_called()
        self.assertFalse(self.path.with_suffix('.en.srt').exists())
        self.path.with_suffix('.en.srt').write_bytes(SRT)
        self.assertEqual(self.work.scan(self.db,self.admin,self.identity)['existing'],1)

    def test_uncertain_release_waits_for_manual_choice(self):
        row=self.scan();search,fetch=self.run_job(row,candidates=[dict(self.candidate,exact=False)])
        fetch.assert_not_called();self.assertEqual(self.db.execute('SELECT state FROM subtitle_job').fetchone()[0],'review');self.assertFalse(self.path.with_suffix('.en.srt').exists())

    def test_revocation_pause_changed_media_and_changed_settings_prevent_publication(self):
        for change in ('role','pause','file','settings','cancel'):
            with self.subTest(change=change):
                with self.db:self.db.execute('UPDATE gather_user SET is_admin=1 WHERE id=1')
                self.jobs.set_enabled(True);self.path.write_bytes(b'fictional-video'*12000)
                row=self.scan()
                def download(candidate):
                    if change=='role':
                        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as other,other:other.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
                    elif change=='pause':self.jobs.set_enabled(False)
                    elif change=='file':self.path.write_bytes(b'changed video')
                    elif change=='settings':self.work.save(self.db,self.admin,{'enabled':False,'languages':['es'],'hearing':'any','forced':False})
                    else:
                        with self.db:self.db.execute("UPDATE subtitle_job SET state='cancelled' WHERE id=?",(row['id'],))
                    return SRT
                self.run_job(row,download=download)
                self.assertFalse(self.path.with_suffix('.en.srt').exists());self.assertFalse(list(self.movies.glob('.stories-subtitle-*')))
                # Each subtest starts a fresh queue/preferences, never an export.
                with self.db:self.db.execute('DELETE FROM subtitle_job');self.db.execute("DELETE FROM engine_setting WHERE key='subtitle-policy'")

    def test_download_cannot_overwrite_a_new_sidecar_created_during_provider_wait(self):
        row=self.scan()
        def download(candidate):self.path.with_suffix('.en.srt').write_bytes(b'kept existing subtitle');return SRT
        self.run_job(row,download=download)
        self.assertEqual(self.path.with_suffix('.en.srt').read_bytes(),b'kept existing subtitle')

    def test_existing_subtitle_in_another_format_wins_during_provider_wait(self):
        row=self.scan()
        alternative=self.path.with_suffix('.en.vtt')
        def download(candidate):alternative.write_bytes(b'WEBVTT\n');return SRT
        self.run_job(row,download=download)
        self.assertFalse(self.path.with_suffix('.en.srt').exists())
        self.assertEqual(alternative.read_bytes(),b'WEBVTT\n')
        self.assertEqual(self.db.execute('SELECT state FROM subtitle_job').fetchone()[0],'available')

    def test_rescan_invalidates_inflight_result(self):
        row=self.scan()
        def download(candidate):self.work.scan(self.db,self.admin,self.identity);return SRT
        self.run_job(row,download=download)
        self.assertEqual(self.db.execute('SELECT state FROM subtitle_job').fetchone()[0],'queued')
        self.assertFalse(self.path.with_suffix('.en.srt').exists())

    @unittest.skipUnless(os.name=='posix','Linux no-follow directory semantics')
    def test_symlink_parent_or_media_is_not_writable(self):
        row=self.scan();destination=self.root/'outside';destination.mkdir();self.path.unlink();self.path.symlink_to(destination/'outside.mkv')
        search,fetch=self.run_job(row);search.assert_not_called();fetch.assert_not_called();self.assertFalse(list(destination.iterdir()))
