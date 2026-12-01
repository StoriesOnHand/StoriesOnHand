import json,time,unittest
from unittest.mock import patch
import test_subtitles as fixtures
from storiesonhand_web.subtitle_timing import adjust,validate,review_samples

OPTIONS={'offsetMs':1500,'fromFps':'same','toFps':'same'}


class TimingTransformTests(unittest.TestCase):
    def test_offset_and_fps_conversion_preserve_text_and_cue_order(self):
        content=fixtures.SRT.replace(b'A fictional caption.',b'A fictional 00:01:00,000 caption.')
        output=adjust(content,OPTIONS)
        self.assertIn(b'00:00:02,500 --> 00:00:04,500',output)
        self.assertIn(b'A fictional 00:01:00,000 caption.',output)
        output=adjust(fixtures.SRT,{'offsetMs':0,'fromFps':'25','toFps':'24'})
        self.assertIn(b'00:00:01,042 --> 00:00:03,125',output)
        self.assertEqual(len(review_samples(output,output)[0]),1)
        literal=fixtures.SRT.replace(b'A fictional caption.',b'00:01:00,000 --> 00:01:01,000')
        self.assertIn(b'\n00:01:00,000 --> 00:01:01,000\n',adjust(literal,OPTIONS))

    def test_markup_only_caption_line_cannot_split_a_cue(self):
        source=fixtures.SRT.replace(b'A fictional caption.',b'First speaker\n<i></i>\nSecond speaker')
        out=adjust(source,dict(OPTIONS,captionLayout='spacing'))
        before,after=review_samples(source,out)
        self.assertEqual(before[0]['text'],'First speaker\nSecond speaker')
        self.assertEqual(after[0]['text'],before[0]['text'])

    def test_layout_preserves_speakers_cues_and_nonbreaking_spaces(self):
        original = fixtures.SRT.replace(b'A fictional caption.', (
            '- First  speaker discusses a mysterious arrival before sunrise.\n'
            '- Second speaker\tanswers with a nonbreaking\u00a0pair.').encode())
        options={'anchors':[[1000,1000],[3000,3000]],'captionLayout':'wrap32'}
        out=adjust(original,options)
        old,new=review_samples(original,out)
        self.assertEqual(old[0]['timing'],new[0]['timing'])
        self.assertIn('nonbreaking\u00a0pair.',new[0]['text'])
        self.assertIn('\n- Second',new[0]['text'])
        self.assertEqual(old[0]['text'].split(),new[0]['text'].split())
        self.assertTrue(all(len(line)<=32 for line in new[0]['text'].splitlines()))
        with self.assertRaises(ValueError):
            validate(dict(OPTIONS,captionLayout='unknown'))

    def test_preview_finds_cleanup_after_unchanged_opening_cues(self):
        parts = [f'{i+1}\n00:00:0{i},000 --> 00:00:0{i+1},000\n'+('Clean' if i<4 else 'Two  words') for i in range(5)]
        original='\n\n'.join(parts).encode()
        out=adjust(original,dict(OPTIONS,captionLayout='spacing'))
        old,new=review_samples(original,out)
        self.assertEqual(len(old),1)
        self.assertEqual((old[0]['number'],old[0]['text'],new[0]['text']),(5,'Two  words','Two words'))

    def test_two_spoken_lines_fix_offset_and_drift(self):
        options={'anchors':[[1000,2000],[11000,14000]]}
        output=adjust(fixtures.SRT,options)
        self.assertIn(b'00:00:02,000 --> 00:00:04,400',output)
        for anchors in ([[1000,2000],[0,4000]], [[0,0],[2000,10000]], [[False,0],[2000,4000]]):
            with self.assertRaises(ValueError):
                adjust(fixtures.SRT,{'anchors':anchors})

    def test_invalid_offsets_rates_and_out_of_range_cues_are_rejected(self):
        for options in [dict(OPTIONS,offsetMs=True),dict(OPTIONS,offsetMs=600001),dict(OPTIONS,offsetMs=-2000),dict(OPTIONS,fromFps='24'),dict(OPTIONS,toFps='nan'),dict(OPTIONS,fromFps=24,toFps=25)]:
            with self.subTest(options=options),self.assertRaises(ValueError):adjust(fixtures.SRT,options)


class TimingPreviewWorkTests(unittest.TestCase):
    setUp=fixtures.SubtitleWorkTests.setUp
    scan=fixtures.SubtitleWorkTests.scan
    run_job=fixtures.SubtitleWorkTests.run_job

    def prepare(self):
        row=self.scan();media=json.loads(row['identity']);media['timing']=OPTIONS
        with self.db:self.db.execute('UPDATE subtitle_job SET identity=?,selected=?,candidates=? WHERE id=?',(json.dumps(media),self.candidate['id'],json.dumps([self.candidate]),row['id']))
        return self.db.execute('SELECT * FROM subtitle_job WHERE id=?',(row['id'],)).fetchone()

    def confirm(self):
        row=self.db.execute('SELECT * FROM subtitle_job').fetchone();media=json.loads(row['identity']);media['timingConfirmed']=True
        encoded=json.dumps(media)
        with self.db:
            self.db.execute("UPDATE subtitle_job SET state='queued',identity=? WHERE id=?",(encoded,row['id']))
            self.db.execute('UPDATE subtitle_preview SET identity=? WHERE job_id=?',(encoded,row['id']))

    def test_new_subtitle_waits_for_review_then_uses_cached_preview_without_second_download(self):
        row=self.prepare();source=self.path.read_bytes();self.run_job(row)
        live=self.db.execute('SELECT * FROM subtitle_job').fetchone();self.assertEqual(live['state'],'preview')
        self.assertFalse(self.path.with_suffix('.en.srt').exists())
        preview=self.db.execute('SELECT * FROM subtitle_preview').fetchone();self.assertIn(b'00:00:02,500',preview['content'])
        self.confirm()
        row=self.db.execute('SELECT * FROM subtitle_job').fetchone();search,download=self.run_job(row)
        download.assert_not_called();self.assertEqual(self.path.with_suffix('.en.srt').read_bytes(),preview['content'])
        self.assertEqual(self.path.read_bytes(),source);self.assertEqual(self.db.execute('SELECT count(*) FROM subtitle_preview').fetchone()[0],0)

    def test_expiry_permission_changes_and_new_sidecars_prevent_preview_publication(self):
        for change in ('expired','revoked','existing'):
            with self.subTest(change=change):
                row=self.prepare();self.run_job(row)
                self.confirm()
                with self.db:
                    if change=='expired':self.db.execute('UPDATE subtitle_preview SET expires=0')
                    elif change=='revoked':self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
                    else:self.path.with_suffix('.en.srt').write_bytes(b'An existing subtitle.')
                row=self.db.execute('SELECT * FROM subtitle_job').fetchone();search,download=self.run_job(row)
                download.assert_not_called()
                if change=='existing':self.assertEqual(self.path.with_suffix('.en.srt').read_bytes(),b'An existing subtitle.');self.path.with_suffix('.en.srt').unlink()
                else:self.assertFalse(self.path.with_suffix('.en.srt').exists())
                with self.db:self.db.execute('UPDATE gather_user SET is_admin=1 WHERE id=1')

    def test_stale_cancelled_download_cannot_store_a_preview(self):
        row=self.prepare()
        def download(candidate):
            with self.db:self.db.execute("UPDATE subtitle_job SET state='cancelled',identity='{}' WHERE id=?",(row['id'],))
            return fixtures.SRT
        self.run_job(row,download=download)
        self.assertEqual(self.db.execute('SELECT count(*) FROM subtitle_preview').fetchone()[0],0)
        self.assertFalse(self.path.with_suffix('.en.srt').exists())

    def test_missing_confirmed_cache_never_downloads_again(self):
        row=self.prepare();self.run_job(row);self.confirm()
        with self.db:self.db.execute('DELETE FROM subtitle_preview')
        row=self.db.execute('SELECT * FROM subtitle_job').fetchone();search,download=self.run_job(row)
        download.assert_not_called();self.assertEqual(self.db.execute('SELECT state FROM subtitle_job').fetchone()[0],'failed')
        self.assertFalse(self.path.with_suffix('.en.srt').exists())

    def test_final_preview_authorization_keeps_writer_lock(self):
        row=self.prepare();authorize=self.work.authorize;observed=[]
        def check(*args,**kwargs):
            result=authorize(*args,**kwargs)
            if kwargs.get('actions'):
                observed.append(self.db.in_transaction);self.assertTrue(self.db.in_transaction)
            return result
        with patch.object(self.work,'authorize',side_effect=check):self.run_job(row)
        self.assertEqual(observed,[True]);self.assertEqual(self.db.execute('SELECT state FROM subtitle_job').fetchone()[0],'preview')
