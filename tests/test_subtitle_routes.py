"""Subtitle administration uses fictional accounts and a private temporary database."""
import json
import subprocess
import shutil
import time
import threading
import unittest
from unittest.mock import patch
import test_worker_concurrency as fixtures


class SubtitleRouteTests(unittest.TestCase):
    setUp=fixtures.WorkerConcurrencyTests.setUp
    finish=fixtures.WorkerConcurrencyTests.finish
    post=fixtures.WorkerConcurrencyTests.post

    def test_settings_require_admin_and_csrf_and_start_disabled(self):
        for route in ('/settings/subtitles','/settings/audiobooks'):
            response=self.client.get(route,base_url=self.url)
            self.assertEqual(response.status_code,200);response.close()
        response=self.client.get('/api/admin/subtitles/settings',base_url=self.url)
        self.assertEqual(response.status_code,200);self.assertFalse(response.json['enabled'])
        value={'enabled':True,'languages':['en','es'],'hearing':'exclude','forced':False}
        self.assertEqual(self.client.post('/api/admin/subtitles/settings',json=value,base_url=self.url).status_code,403)
        self.assertEqual(self.post('/api/admin/subtitles/settings',value).status_code,200)
        self.assertEqual(self.client.get('/api/admin/subtitles/settings',base_url=self.url).json['languages'],['en','es'])
        with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
        self.assertEqual(self.client.get('/api/admin/subtitles',base_url=self.url).status_code,403)

    def test_existing_subtitle_preview_and_download_preserve_original_and_detect_changes(self):
        root=self.root/'library'
        folder=root/'Movies'
        folder.mkdir(parents=True)
        video=folder/'Fictional [HD].mkv'
        video.write_bytes(b'fictional video')
        sidecar=video.with_suffix('.en.srt')
        original='1\n00:00:02,000 --> 00:00:03,000\nFictional caption\n'
        sidecar.write_bytes(original.encode())
        video.with_name('Fictional [HD] - Unrelated.en.srt').write_bytes(original.encode())
        self.config['engine'].update(library_root=str(root),library_write_roots=[str(root)],import_mode='shared-library')
        from storiesonhand_core.profiles import Profiles
        from storiesonhand_core.library import Principal
        profile=Profiles(self.db).save_folder(Principal(1,is_admin=True),name='Movies',path='/fixture',kind='movie')
        with self.db:
            self.db.execute('UPDATE library_folder SET path=? WHERE id=?',(str(folder),profile))
            self.db.execute("UPDATE acquisition_job SET imported=?,state='available' WHERE id=?",
                            (json.dumps({'root':'library','files':[str(video.relative_to(root))]}),self.identity))
        endpoint=f'/api/admin/catalog/{self.catalog}/subtitles/local'
        listing=self.client.get(endpoint,base_url=self.url)
        self.assertEqual([row['name'] for row in listing.json['items']],[sidecar.name])
        body={'id':listing.json['items'][0]['id'],'offset':0,
              'timing':{'offsetMs':1000,'fromFps':'same','toFps':'same'}}
        result=self.post(endpoint,body)
        self.assertEqual(result.status_code,200)
        self.assertIn('00:00:03,000',result.json['after'][0]['timing'])
        proof=result.json['previewId']
        download=self.post(endpoint,dict(body,previewId=proof))
        self.assertEqual(download.status_code,200)
        self.assertIn('00:00:03,000 --> 00:00:04,000',download.json['content'])
        self.assertEqual(sidecar.read_bytes(),original.encode())
        sidecar.write_bytes(original.replace('Fictional caption','Changed caption').encode())
        self.assertEqual(self.post(endpoint,dict(body,previewId=proof)).status_code,400)
        with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
        self.assertEqual(self.client.get(endpoint,base_url=self.url).status_code,403)

    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'),'FFmpeg required for fixture subtitles')
    def test_real_embedded_subtitle_exports_only_verified_text_tracks(self):
        root=self.root/'library';folder=root/'Movies';folder.mkdir(parents=True)
        subtitles=self.root/'fixture.srt';video=folder/'Fictional.mkv'
        forced=self.root/'forced.srt'
        commentary=self.root/'comment.srt'
        forced.write_bytes(b'1\n00:00:01,000 --> 00:00:02,000\nForced example\n')
        commentary.write_bytes(b'1\n00:00:01,000 --> 00:00:02,000\nCommentary example\n')
        subtitles.write_bytes(b'1\n00:00:01,000 --> 00:00:02,000\nFictional embedded caption\n')
        subprocess.run(['ffmpeg','-v','error','-f','lavfi','-i','color=black:s=160x90:r=1:d=3',
                        '-i',str(subtitles),'-i',str(forced),'-i',str(commentary),'-map','0:v','-map','1:s','-c:v','libx264','-c:s','srt',
                        '-map','2:s','-map','3:s','-metadata:s:s:0','language=eng',
                        '-metadata:s:s:1','language=eng','-metadata:s:s:2','language=fra',
                        '-disposition:s:0','hearing_impaired','-disposition:s:1','forced',
                        '-disposition:s:2','comment',str(video)],check=True,capture_output=True,timeout=20)
        before=video.read_bytes()
        self.config['engine'].update(library_root=str(root),library_write_roots=[str(root)],import_mode='shared-library')
        from storiesonhand_core.profiles import Profiles
        from storiesonhand_core.library import Principal
        profile=Profiles(self.db).save_folder(Principal(1,is_admin=True),name='Movies',path='/fixture',kind='movie')
        with self.db:
            self.db.execute('UPDATE library_folder SET path=? WHERE id=?',(str(folder),profile))
            self.db.execute("UPDATE acquisition_job SET imported=?,state='available' WHERE id=?",
                            (json.dumps({'root':'library','files':[str(video.relative_to(root))]}),self.identity))
        url=f'/api/admin/catalog/{self.catalog}/subtitles/embedded'
        listing=self.client.get(url,base_url=self.url).json
        self.assertEqual([row['name'] for row in listing['items']],[video.name])
        self.assertNotIn(str(root),json.dumps(listing))
        choice=dict(video=listing['items'][0]['id'],offset=0)
        result=self.post(url,choice)
        self.assertEqual(result.status_code,200,result.json)
        track=result.json['tracks'][0]
        tracks=result.json['tracks']
        ocr=dict(start=0,seconds=4,language='eng')
        self.assertEqual(self.post(url,dict(choice,track=track['index'],ocr=ocr)).status_code,400)
        from unittest.mock import patch
        with patch('storiesonhand_web.embedded_subtitles.track_choices',return_value=[dict(track,codec='hdmv_pgs_subtitle',exportable=False)]), \
             patch('storiesonhand_web.pgs_ocr.installed_languages',return_value=['eng']), \
             patch('storiesonhand_web.pgs_ocr.export',return_value=b'fixture') as convert:
            self.assertEqual(self.post(url,choice).json['tracks'][0]['ocrLanguages'],['eng'])
            for bad in (dict(seconds=301),dict(seconds=0),dict(start=-1),dict(start=43200),dict(language='fra')):
                self.assertEqual(self.post(url,dict(choice,track=track['index'],ocr=dict(ocr,**bad))).status_code,400)
            convert.assert_not_called()
            result=self.post(url,dict(choice,track=track['index'],ocr=ocr))
            self.assertEqual(result.status_code,200,result.json)
            self.assertEqual(result.json['content'],'fixture')
            self.assertEqual(convert.call_args.args[1:],(track['index'],0,4,'eng'))
        self.assertEqual([(t['language'],t['forced'],t['hearingImpaired'],t['commentary']) for t in tracks],
                         [('en',False,True,False),('en',True,False,False),('fr',False,False,True)])
        for selected,suffix,text in zip(tracks,('.en.sdh.srt','.en.forced.srt','.fr.commentary.srt'),
                                        ('Fictional embedded caption','Forced example','Commentary example')):
            body=dict(choice,track=selected['index'])
            response=self.post(url,dict(body,preview=True))
            self.assertEqual(set(response.json),{'sample'})
            self.assertIn(text,response.json['sample'])
            self.assertLessEqual(len(response.json['sample']),480)
            self.assertIn('no-store',response.headers['Cache-Control'])
            export=self.post(url,body).json
            self.assertIn(text,export['content'])
            self.assertTrue(export['filename'].endswith(suffix))
        self.assertEqual(self.post(url,dict(choice,track=track['index'],preview=1)).status_code,400)
        self.assertEqual((track['language'],track['codec'],track['exportable']),('en','subrip',True))
        self.assertEqual(self.post(url,dict(choice,track=0)).status_code,400)
        result=self.post(url,dict(choice,track=track['index']))
        self.assertEqual(result.status_code,200,result.json)
        self.assertIn('Fictional embedded caption',result.json['content'])
        self.assertIn('no-store',result.headers['Cache-Control'])
        self.assertEqual(video.read_bytes(),before)
        self.assertEqual(list(folder.iterdir()),[video])
        video.write_bytes(before+b' changed')
        self.assertEqual(self.post(url,dict(choice,track=track['index'])).status_code,400)
        self.assertEqual(self.post(url,dict(choice,track=track['index'],preview=True)).status_code,400)
        with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
        self.assertEqual(self.post(url,choice).status_code,403)

    def test_translation_accepts_only_admin_and_current_provider_and_preserves_batch_shape(self):
        route='/api/admin/subtitles/translation'
        self.config['services']={'libretranslate':{'url':'http://translator.test'}}
        langs=[{'code':'en','name':'English','targets':['es']},{'code':'es','name':'Spanish','targets':['en']}]
        with patch('storiesonhand_web.subtitle_translation.call',return_value=langs):
            response=self.client.get(route,base_url=self.url)
        self.assertEqual(response.status_code,200)
        self.assertEqual(response.json['languages'],langs)
        request={'connection':response.json['connection'],'source':'en','target':'es','cues':['Fixture one','Fixture two']}
        with patch('storiesonhand_web.subtitle_translation.call',return_value={'translatedText':['Ejemplo uno','Ejemplo dos']}) as provider:
            self.assertEqual(self.post(route,request).json['cues'],['Ejemplo uno','Ejemplo dos'])
            self.assertEqual(provider.call_args.kwargs['payload'],{'q':request['cues'],'source':'en','target':'es','format':'text'})
            self.config['services']['libretranslate']={'url':'http://different-translator.test'}
            self.assertEqual(self.post(route,request).status_code,400)
            self.assertEqual(provider.call_count,1)
        with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
        self.assertEqual(self.post(route,request).status_code,403)

    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'),'FFmpeg required for fixture audio')
    def test_verified_speech_clip_does_not_send_video_or_shift_cue_incorrectly(self):
        root=self.root/'library';folder=root/'Movies';folder.mkdir(parents=True)
        video=folder/'Fictional speech.mkv'
        subprocess.run(['ffmpeg','-v','error','-f','lavfi','-i','color=black:s=160x90:r=1:d=5',
                        '-f','lavfi','-i','sine=frequency=420:duration=5',
                        '-c:v','libx264','-c:a','aac','-metadata:s:a:0','language=eng',str(video)],
                       check=True,capture_output=True,timeout=20)
        original=video.read_bytes()
        self.config['engine'].update(library_root=str(root),library_write_roots=[str(root)],import_mode='shared-library')
        self.config['services']={'speech':{'url':'http://speech.test/v1','model':'fictional-whisper'}}
        from storiesonhand_core.profiles import Profiles
        from storiesonhand_core.library import Principal
        profile=Profiles(self.db).save_folder(Principal(1,is_admin=True),name='Movies',path='/fixture',kind='movie')
        with self.db:
            self.db.execute('UPDATE library_folder SET path=? WHERE id=?',(str(folder),profile))
            self.db.execute("UPDATE acquisition_job SET imported=?,state='available' WHERE id=?",
                            (json.dumps({'root':'library','files':[str(video.relative_to(root))]}),self.identity))
        base=f'/api/admin/catalog/{self.catalog}/subtitles'
        listing=self.client.get(base+'/embedded',base_url=self.url).json
        selection=dict(video=listing['items'][0]['id'],offset=0)
        reply=self.post(base+'/speech',selection)
        self.assertEqual(reply.status_code,200,reply.json)
        picked=reply.json['tracks'][0]
        self.assertEqual(picked['language'],'eng')
        action=dict(selection,track=picked['index'],start=2,seconds=2,language='en',connection=reply.json['connection'])
        raw=b'1\n00:00:00,200 --> 00:00:01,100\nFictional speech output\n'
        with patch('storiesonhand_web.speech_subtitles.request',return_value=raw) as provider:
            with patch('storiesonhand_web.speech_subtitles.audio_tracks') as probe:
                for changed in (dict(video='f'*64),dict(offset=1)):
                    self.assertEqual(self.post(base+'/speech',dict(action,**changed)).status_code,400)
                probe.assert_not_called()
                provider.assert_not_called()
            result=self.post(base+'/speech',action)
            self.assertEqual(result.status_code,200,result.json)
            self.assertIn('00:00:02,200 --> 00:00:03,100',result.json['content'])
            fields=provider.call_args.kwargs
            self.assertEqual(fields['data'],{'model':'fictional-whisper','response_format':'srt','language':'en'})
            self.assertEqual(fields['files']['file'][0],'speech-clip.wav')
            self.assertNotEqual(fields['files']['file'][1],original)
            self.assertEqual(fields['files']['file'][2],'audio/wav')
            self.config['services']['speech']['url']='http://other.test/v1'
            self.assertEqual(self.post(base+'/speech',action).status_code,400)
            self.assertEqual(provider.call_count,1)
        self.assertEqual(video.read_bytes(),original)
        self.assertEqual(list(folder.iterdir()),[video])

    @unittest.skipUnless(shutil.which('ffmpeg'),'FFmpeg needed for delayed audio fixture')
    def test_speech_clip_keeps_video_relative_timing_when_the_audio_starts_late(self):
        from io import BytesIO
        from array import array
        import wave
        from storiesonhand_web.speech_subtitles import audio_clip
        video=self.root/'fictional late audio.mkv'
        subprocess.run(['ffmpeg','-v','error','-f','lavfi','-i','color=black:s=160x90:r=1:d=8',
                        '-itsoffset','4','-f','lavfi','-i','sine=frequency=500:duration=3',
                        '-c:v','libx264','-c:a','pcm_s16le',str(video)],
                       check=True,capture_output=True,timeout=15)
        with video.open('rb') as stream:
            for start,expected in ((0,4),(1,3)):
                with wave.open(BytesIO(audio_clip(stream,1,start,6)),'rb') as pcm:
                    samples=array('h',pcm.readframes(pcm.getnframes()))
                    onset=next(i for i,value in enumerate(samples) if abs(value)>2)/pcm.getframerate()
                    self.assertAlmostEqual(onset,expected,places=2)

    def test_title_subtitle_profile_isolated_and_can_inherit_again(self):
        url = f'/api/admin/catalog/{self.catalog}/subtitles/preferences'
        other = f'/api/admin/catalog/{self.other}/subtitles/preferences'
        defaults = self.client.get(url,base_url=self.url).json
        self.assertFalse(defaults['overridden'])
        choice = {'languages':['es'], 'enabled':False, 'forced':True, 'hearing':'exclude'}
        self.assertEqual(self.client.post(url,json=choice,base_url=self.url).status_code,403)
        self.assertEqual(self.post(url,choice).status_code,200)
        self.assertEqual(self.client.get(url,base_url=self.url).json['languages'],['es'])
        self.assertEqual(self.client.get(other,base_url=self.url).json['languages'],defaults['languages'])
        self.assertEqual(self.post(url,{'inherit':True}).status_code,200)
        self.assertEqual(self.client.get(url,base_url=self.url).json,defaults)
        with self.db:
            self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
        self.assertEqual(self.post(url,choice).status_code,403)

    def test_verified_scores_are_limited_to_saved_upgrades(self):
        key='a'*32
        with self.db:
            self.insert(key,'available',time.time())
            self.db.execute("UPDATE subtitle_job SET identity=?,policy=? WHERE id=?",
                (json.dumps(dict(verifiedMatchScore=100,subtitleBaseline=dict(matchScore=80,sha256='private-fixture'))),
                 json.dumps(dict(language='en',forced=False,upgrade=True,automaticUpgrade=True)),key))
        def report():return self.client.get('/api/admin/subtitles',base_url=self.url).json['items'][0]
        row=report()
        self.assertEqual(row['upgradeScores'],dict(original=80,verified=100))
        self.assertNotIn('private-fixture',str(row))
        with self.db:self.db.execute("UPDATE subtitle_job SET state='skipped' WHERE id=?",(key,))
        self.assertIsNone(report()['upgradeScores'])

    def insert(self,identity,state,stamp):
        self.db.execute('''INSERT INTO subtitle_job(id,actor_id,catalog_id,media,identity,policy,signature,state,message,due,updated)
            VALUES(?,1,?,?,? ,?,'fictional',?,'Fictional status',0,?)''',
            (identity,self.catalog,'fictional-'+identity+'.mkv','{}',json.dumps({'language':'en','forced':False,'hearing':'any'}),state,stamp))

    def test_check_history_bounded_private_and_compatible_with_existing_jobs(self):
        identity='e'*32
        with self.db:
            self.insert(identity,'queued',time.time())
            self.db.execute('DELETE FROM subtitle_transition WHERE job_id=?',(identity,))
        def history():
            items=self.client.get('/api/admin/subtitles',base_url=self.url).json['items']
            return next(i['history'] for i in items if i['id']==identity)
        self.assertEqual([e['state'] for e in history()],['queued'])
        with self.db:
            self.db.execute("UPDATE subtitle_job SET state='searching' WHERE id=?",(identity,))
        self.assertEqual([e['state'] for e in history()],['searching','queued'])
        with self.db:
            for i in range(30):
                self.db.execute("UPDATE subtitle_job SET state=?,updated=?,message='private detail' WHERE id=?",
                                ('missing' if i%2 else 'queued',1000+i,identity))
            self.db.execute("UPDATE subtitle_job SET state=state WHERE id=?",(identity,))
        events=history()
        self.assertEqual(len(events),20)
        self.assertEqual(events[0],{'state':'missing','changed':1029})
        self.assertEqual(events[-1],{'state':'queued','changed':1010})
        self.assertNotIn('private detail',str(events))

    def test_skip_identity_is_stable_and_reversible_for_one_search(self):
        identity='d'*32
        route='/api/admin/subtitles/'+identity
        release={'id':'transient','fileId':42,'provider':'opensubtitles','release':'Fictional',
                 'language':'en','hearingImpaired':False,'forced':False,'exact':False,'hashMatch':False}
        with self.db:
            self.insert(identity,'review',time.time())
            self.db.execute("UPDATE subtitle_job SET candidates=? WHERE id=?",
                            (json.dumps([release,dict(release,id='another',provider='gestdown')]),identity))
        self.assertEqual(self.client.post(route+'/exclude',json={'candidateId':'transient'},base_url=self.url).status_code,403)
        self.assertEqual(self.post(route+'/exclude',{'candidateId':'unknown'}).status_code,400)
        self.assertEqual(self.post(route+'/exclude',{'candidateId':'transient'}).status_code,200)
        row=self.client.get('/api/admin/subtitles',base_url=self.url).json['items'][0]
        self.assertEqual(row['excludedCount'],1)
        self.assertEqual(row['history'][0]['state'],'release skipped')
        self.assertEqual([c['id'] for c in row['candidates']],['another'])
        self.assertIn('matchScore',row['candidates'][0])
        self.assertNotIn('uri',row['candidates'][0])
        self.assertEqual(self.post(route+'/choose',{'candidateId':'transient'}).status_code,400)
        self.assertEqual(self.post(route+'/exclude',{'candidateId':'another'}).status_code,200)
        row=self.client.get('/api/admin/subtitles',base_url=self.url).json['items'][0]
        self.assertEqual((row['excludedCount'],row['state']),(2,'missing'))
        groups={g['provider']:g for g in row['skippedProviders']}
        self.assertEqual(set(groups),{'opensubtitles','gestdown'})
        self.assertNotIn('fileId',str(groups))
        target=route+'/restore-provider'
        body={'token':groups['gestdown']['token']}
        self.assertEqual(self.client.post(target,json=body,base_url=self.url).status_code,403)
        self.assertEqual(self.post(target,{'token':'f'*64}).status_code,400)
        with self.db:
            self.db.execute("INSERT INTO subtitle_exclusion VALUES(?, 'gestdown','second')",(identity,))
        self.assertEqual(self.post(target,body).status_code,400)
        current=self.client.get('/api/admin/subtitles',base_url=self.url).json['items'][0]
        group=next(g for g in current['skippedProviders'] if g['provider']=='gestdown')
        self.assertEqual(group['count'],2)
        self.assertEqual(self.post(target,{'token':group['token']}).status_code,200)
        self.assertEqual([r[0] for r in self.db.execute('SELECT provider FROM subtitle_exclusion')],['opensubtitles'])
        self.assertEqual(self.db.execute('SELECT state FROM subtitle_job WHERE id=?',(identity,)).fetchone()[0],'queued')
        with self.db:
            self.db.execute("UPDATE subtitle_job SET state='missing' WHERE id=?",(identity,))
        self.assertEqual(self.post(route+'/restore-exclusions',{}).status_code,200)
        self.assertEqual(self.db.execute('SELECT count(*) FROM subtitle_exclusion').fetchone()[0],0)
        history=self.client.get('/api/admin/subtitles',base_url=self.url).json['items'][0]['history']
        states=[entry['state'] for entry in history]
        self.assertEqual(states.count('release skipped'),2)
        self.assertEqual(states.count('provider skips cleared'),1)
        self.assertEqual(states[:2],['queued','all skips cleared'])
        self.assertNotIn('transient',str(history))

    def test_blocked_title_hides_status_and_exclusions(self):
        identity='e'*32
        with self.db:
            self.insert(identity,'review',time.time())
            ref=json.loads(self.db.execute('SELECT metadata FROM catalog WHERE id=?',(self.catalog,)).fetchone()[0])['ref']
            self.db.execute("INSERT INTO blocked_title VALUES(?,?,?)",(ref,self.catalog,'today'))
        self.assertEqual(self.client.get('/api/admin/subtitles',base_url=self.url).json['total'],0)
        self.assertEqual(self.post('/api/admin/subtitles/'+identity+'/restore-exclusions',{}).status_code,403)

    def test_older_review_is_visible_after_two_thousand_newer_completed_jobs(self):
        with self.db:
            self.insert('0'*32,'review',1)
            for n in range(2001):self.insert(f'{n+1:032x}','available',n+2)
        result=self.client.get('/api/admin/subtitles?status=review',base_url=self.url)
        self.assertEqual(result.status_code,200);self.assertEqual(result.json['total'],1);self.assertEqual(result.json['items'][0]['id'],'0'*32)
        result=self.client.get('/api/admin/subtitles?status=available&page=101',base_url=self.url)
        self.assertEqual(result.json['totalPages'],101);self.assertEqual(len(result.json['items']),1)

    def test_cancel_invalidates_pending_work_without_exposing_private_paths(self):
        with self.db:self.insert('a'*32,'queued',time.time())
        before=self.db.execute('SELECT identity FROM subtitle_job').fetchone()[0]
        result=self.post('/api/admin/subtitles/'+'a'*32+'/cancel',{})
        self.assertEqual(result.status_code,200)
        row=self.db.execute('SELECT identity,state FROM subtitle_job').fetchone();self.assertEqual(row['state'],'cancelled');self.assertNotEqual(row['identity'],before)
        payload=self.client.get('/api/admin/subtitles',base_url=self.url).json
        self.assertNotIn(str(self.root),json.dumps(payload));self.assertNotIn('signature',json.dumps(payload))

    def test_manual_retry_and_choice_start_an_idle_worker_after_restart(self):
        work=self.app.extensions['subtitles'];self.engine.config['disable_background']=False
        for action in ('retry','choose'):
            with self.subTest(action=action):
                identity=('b' if action=='retry' else 'c')*32
                with self.db:
                    self.insert(identity,'review',time.time())
                    self.db.execute('UPDATE subtitle_job SET candidates=? WHERE id=?',(json.dumps([{'id':'fictional-candidate','provider':'gestdown','release':'Fictional release','language':'en','hearingImpaired':False,'forced':False,'exact':False,'hashMatch':False}]),identity))
                called=threading.Event()
                def tick():called.set();work.stop.set()
                work.stop.clear();work.thread=None
                with patch.object(work,'tick',side_effect=tick):
                    result=self.post('/api/admin/subtitles/'+identity+'/'+action,{'candidateId':'fictional-candidate'} if action=='choose' else {})
                    self.assertEqual(result.status_code,200);self.assertTrue(called.wait(2),'Accepted manual work never started its worker.')
                    work.wake.set();work.thread.join(2);self.assertFalse(work.thread.is_alive())
                self.assertEqual(self.db.execute('SELECT state FROM subtitle_job WHERE id=?',(identity,)).fetchone()[0],'queued')

    def test_timing_preview_requires_csrf_and_confirmation_is_owned_unexpired_and_single_use(self):
        identity='d'*32;route='/api/admin/subtitles/'+identity
        with self.db:
            self.insert(identity,'review',time.time())
            self.db.execute('UPDATE subtitle_job SET candidates=? WHERE id=?',(json.dumps([{'id':'fictional-candidate','provider':'gestdown','release':'Fictional release','language':'en','hearingImpaired':False,'forced':False,'exact':False,'hashMatch':False}]),identity))
        body={'candidateId':'fictional-candidate','timing':{'offsetMs':1500,'fromFps':'same','toFps':'same','captionLayout':'wrap42'}}
        self.assertEqual(self.client.post(route+'/preview',json=body,base_url=self.url).status_code,403)
        self.assertEqual(self.post(route+'/preview',dict(body,timing=dict(body['timing'],offsetMs=True))).status_code,400)
        self.assertEqual(self.post(route+'/preview',body).status_code,200)
        row=self.db.execute('SELECT * FROM subtitle_job WHERE id=?',(identity,)).fetchone()
        self.assertEqual(json.loads(row['identity'])['timing'],body['timing'])
        with self.db:
            self.db.execute("UPDATE subtitle_job SET state='preview' WHERE id=?",(identity,))
            self.db.execute('INSERT INTO subtitle_preview VALUES(?,?,?,?,?,?,?)',(identity,row['identity'],row['signature'],b'Fictional content','[]','[]',0))
        self.assertEqual(self.post(route+'/confirm',{}).status_code,400)
        with self.db:self.db.execute('UPDATE subtitle_preview SET expires=?',(time.time()+900,));self.db.execute('UPDATE subtitle_job SET actor_id=2')
        self.assertEqual(self.post(route+'/confirm',{}).status_code,400)
        self.assertIsNone(self.client.get('/api/admin/subtitles?status=preview',base_url=self.url).json['items'][0]['timingPreview'])
        with self.db:self.db.execute('UPDATE subtitle_job SET actor_id=1')
        self.assertEqual(self.post(route+'/confirm',{}).status_code,200)
        self.assertEqual(self.post(route+'/confirm',{}).status_code,400)
        self.assertEqual(self.post(route+'/cancel',{}).status_code,200)
        self.assertEqual(self.db.execute('SELECT count(*) FROM subtitle_preview').fetchone()[0],0)
