from contextlib import closing
from pathlib import Path
from unittest.mock import patch
import json,unittest
import test_video_workflows as fixtures
from storiesonhand_core.acquisition import assess
from storiesonhand_core.video_editions import info,matches
from storiesonhand_core.indexer_flags import value as flags
from storiesonhand_core.request_options import RequestOptions
from storiesonhand_web.services import InvalidDownload


class EditionEvidenceTests(unittest.TestCase):
    def test_titles_are_not_misread_as_edition_tags(self):
        for title in ('The Final Cut','Extended Life','Unrated','Special Edition'):
            self.assertEqual(info(title+'.2024.1080p',{'title':title})['cuts'],[])
        for title in ("Fictional.2024.Directors.Cut.1080p","Fictional.2024.Director.Cut.1080p","Fictional.2024.Director's.Cut.1080p"):
            self.assertEqual(info(title,{'title':'Fictional'})['cuts'],['directors'])

    def test_specific_intent_does_not_treat_unknown_as_theatrical(self):
        item={'kind':'movie','title':'Fictional','year':2024,'_requestOptions':{'edition':'extended'}}
        for title,wanted in [('Fictional.2024.Extended.1080p.WEB-DL',True),('Fictional.2024.Theatrical.1080p.WEB-DL',False),('Fictional.2024.1080p.WEB-DL',False)]:
            result=assess({'title':title,'protocol':'usenet','size':2*1024**3},item,{})
            self.assertEqual(result['identityMatches'],wanted)
        self.assertFalse(matches('Fictional.Extended.Theatrical',item))

    def test_native_flag_enums_are_application_specific_and_unknown_is_not_guessed(self):
        self.assertEqual(flags(['internal','scene'],'radarr'),160)
        self.assertEqual(flags(['internal','scene'],'sonarr'),24)
        self.assertEqual(flags([],'radarr'),0)
        self.assertIsNone(flags(['neutralleech'],'radarr'));self.assertIsNone(flags(['exclusive'],'sonarr'))
        self.assertIsNone(flags(['freeleech','unknown'],'radarr'))


class EditionWorkflowTests(unittest.TestCase):
    setUp=fixtures.VideoWorkflowTests.setUp
    request=fixtures.VideoWorkflowTests.request

    def test_default_fingerprints_stay_unchanged_and_cuts_lock_after_submission(self):
        request=self.request();options=RequestOptions(self.db)
        options.save(self.admin,request,{'variant':'standard','profileId':None,'folderId':None});old=options.fingerprint(request)
        options.save(self.admin,request,{'edition':'any'});self.assertEqual(options.fingerprint(request),old)
        options.save(self.admin,request,{'edition':'extended'});self.assertNotEqual(options.fingerprint(request),old)
        job=self.jobs.enqueue(request,self.identity);self.jobs.update(job,state='downloading',client_id='fixture')
        with self.assertRaises(ValueError):options.save(self.admin,request,{'edition':'directors'})

    def test_cut_delivery_uses_plex_edition_markers_and_wrong_filename_is_refused(self):
        request=self.request();RequestOptions(self.db).save(self.admin,request,{'edition':'extended'})
        identity=self.jobs.enqueue(request,self.identity);job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone()
        item=self.engine.item(self.db,job);source=self.downloads/'Fictional.Movie.2024.Theatrical.1080p.mkv';source.write_bytes(b'fixture'*100)
        with patch.object(self.engine,'validate_file',return_value=self.record),self.assertRaises(InvalidDownload):
            self.engine.import_files(job,None,item,local_source=source)
        source.rename(self.downloads/'Fictional.Movie.2024.Extended.1080p.mkv');source=self.downloads/'Fictional.Movie.2024.Extended.1080p.mkv'
        with patch.object(self.engine,'validate_file',return_value=self.record),patch('storiesonhand_web.storage.shutil.disk_usage') as space:
            space.return_value.free=1024**4;files=self.engine.import_files(job,None,item,local_source=source)
        self.assertIn('{edition-Extended Edition}',files[0]);self.assertTrue(source.exists())

    def test_wrong_and_multi_episode_source_names_never_publish(self):
        item=dict(self.item,kind='tv');unit={'season':1,'episode':1};job={'id':1,'catalog_id':1,'unit':json.dumps(unit),'selected_release':None}
        for name in ('Fictional.Show.S01E02.mkv','Fictional.Show.S01E01-2.mkv'):
            path=self.downloads/name;path.write_bytes(b'fixture'*100)
            with patch.object(self.engine,'validate_file',return_value=self.record),self.assertRaises(InvalidDownload):
                self.engine.import_files(job,None,item,local_source=path)
            self.assertTrue(path.exists())
