"""Reviewing opaque staging names never writes until a signed confirmation."""
from pathlib import Path
from unittest.mock import patch
import unittest

import test_bulk_library as fixtures


class ManualMatchTests(unittest.TestCase):
    setUp=fixtures.BulkImportTests.setUp

    def batch(self):
        opaque=self.staging/'file-314159.epub'
        self.files[0].rename(opaque)
        plan=self.post('/api/admin/library/bulk-import/preview',{'mount':'staging','path':''})
        self.assertEqual(plan.status_code,200)
        row=next(row for row in plan.json['items'] if row['path']==opaque.name)
        self.assertEqual(row['state'],'unmatched')
        return opaque,f"/api/admin/library/bulk-import/{plan.json['batchId']}/{row['ordinal']}"

    def post(self,path,body,*,csrf=True):
        return self.client.post(path,json=body,base_url='https://gather.test',
                                headers={'X-CSRF-Token':self.csrf} if csrf else {})

    def get(self,path):
        return self.client.get(path,base_url='https://gather.test')

    def test_review_and_confirm_copy_with_title_name_leaves_staged_bytes(self):
        opaque,endpoint=self.batch()
        original=opaque.read_bytes()
        self.assertEqual([r['jobId'] for r in self.get(endpoint+'/choices?q=fictional+lighthouse').json['items']],
                         [self.jobs[0]])
        plan=self.post(endpoint+'/match',{'jobId':self.jobs[0]})
        self.assertEqual(plan.status_code,200,plan.json)
        self.assertIs(plan.json['shared'],False)
        self.assertEqual(plan.json['files'][0]['source'],opaque.name)
        destination=Path(self.temp.name,'testing',plan.json['files'][0]['destination'])
        self.assertEqual(destination.name,'The Fictional Lighthouse - Ada Example.epub')
        self.assertEqual(list(Path(self.temp.name,'testing').iterdir()),[])
        self.assertEqual(self.post(endpoint+'/match',{'preview':plan.json['preview']},csrf=False).status_code,403)
        result=self.post(endpoint+'/match',{'preview':plan.json['preview']})
        self.assertEqual(result.status_code,200,result.json)
        self.assertEqual(destination.read_bytes(),original)
        self.assertEqual(opaque.read_bytes(),original)
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(self.jobs[0],)).fetchone()[0],'available')
        self.assertGreaterEqual(self.post(endpoint+'/match',{'preview':plan.json['preview']}).status_code,400)

    def test_changed_source_requires_new_review_and_job_is_restored(self):
        opaque,endpoint=self.batch()
        first=self.post(endpoint+'/match',{'jobId':self.jobs[0]}).json
        with opaque.open('ab') as stream:stream.write(b'additional fictional bytes')
        error=self.post(endpoint+'/match',{'preview':first['preview']})
        self.assertGreaterEqual(error.status_code,400)
        self.assertIn('changed',error.json['message'])
        self.assertEqual(list(Path(self.temp.name,'testing').iterdir()),[])
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(self.jobs[0],)).fetchone()[0],'waiting')

    def test_occupied_destination_and_active_target_are_never_overwritten(self):
        opaque,endpoint=self.batch()
        plan=self.post(endpoint+'/match',{'jobId':self.jobs[0]}).json
        target=Path(self.temp.name,'testing',plan['files'][0]['destination'])
        target.parent.mkdir(parents=True)
        target.write_bytes(b'unrelated existing copy')
        result=self.post(endpoint+'/match',{'preview':plan['preview']})
        self.assertGreaterEqual(result.status_code,400)
        self.assertEqual(target.read_bytes(),b'unrelated existing copy')
        with self.db:self.db.execute("UPDATE acquisition_job SET state='downloading',client_id='fixture:active' WHERE id=?",(self.jobs[0],))
        fresh=self.post('/api/admin/library/bulk-import/preview',{'mount':'staging','path':''}).json
        row=next(row for row in fresh['items'] if row['path']==opaque.name)
        endpoint=f"/api/admin/library/bulk-import/{fresh['batchId']}/{row['ordinal']}"
        self.assertEqual(self.get(endpoint+'/choices?q=lighthouse').json['items'],[])
        self.assertGreaterEqual(self.post(endpoint+'/match',{'jobId':self.jobs[0]}).status_code,400)
        self.assertTrue(opaque.exists())

    def test_conflicting_embedded_identity_cannot_be_overridden(self):
        _,endpoint=self.batch()
        result=self.post(endpoint+'/match',{'jobId':self.jobs[1]})
        self.assertGreaterEqual(result.status_code,400)
        self.assertEqual(list(Path(self.temp.name,'testing').iterdir()),[])
    def test_episode_preview_rejects_conflicting_numbers_and_accepts_an_opaque_name(self):
        from storiesonhand_core.acquisition import Jobs
        from storiesonhand_core.library import Library
        lib=Library(self.db)
        item={'kind':'tv','provider':'tmdb','providerId':'901','title':'Fictional Show',
              'ref':'tmdb:tv:901','destination':'TV Shows'}
        catalog=lib.catalog(kind='tv',provider='tmdb',provider_id='901',title=item['title'],metadata=item)
        request=lib.request(self.actor,catalog)
        job=Jobs(self.db).enqueue(request,catalog,{'key':'s01e02','season':1,'episode':2})
        with self.db:self.db.execute("UPDATE acquisition_job SET state='waiting' WHERE id=?",(job,))
        sources=[self.staging/'Mystery.S01E09.mkv',self.staging/'Mystery-video.mkv']
        for file in sources:file.write_bytes(b'fictional bytes'*25)
        plan=self.post('/api/admin/library/bulk-import/preview',{'mount':'staging','path':''}).json
        paths={r['path']:f"/api/admin/library/bulk-import/{plan['batchId']}/{r['ordinal']}/match" for r in plan['items']}
        engine=self.app.extensions['engine']
        with patch.object(engine,'validate_file',return_value={'streams':[{'codec_type':'video','height':1080}]}):
            wrong=self.post(paths[sources[0].name],{'jobId':job})
            self.assertEqual(wrong.status_code,422,wrong.json)
            self.assertIn('different or multiple episode',wrong.json['message'])
            opaque=self.post(paths[sources[1].name],{'jobId':job})
            self.assertEqual(opaque.status_code,200,opaque.json)
            self.assertIn('S01E02',opaque.json['files'][0]['destination'])
            self.assertGreaterEqual(self.post(paths[sources[0].name],{'preview':opaque.json['preview']}).status_code,400)
            self.assertEqual(list(Path(self.temp.name,'testing').iterdir()),[])
            path=paths[sources[1].name]
            for bad in ('../elsewhere',42,{},None):
                self.assertGreaterEqual(self.post(path,{'jobId':job,'filenamePreset':bad}).status_code,400)
            selected=self.post(path,{'jobId':job,'filenamePreset':'Plex'}).json
            target=Path(self.temp.name,'testing',selected['files'][0]['destination'])
            self.assertIn('1080p',target.name)
            self.assertIn('S01E02',target.name)
            self.assertEqual(target.parent,Path(self.temp.name,'testing',opaque.json['files'][0]['destination']).parent)
            self.assertFalse(target.exists())
            self.assertEqual(self.post(path,{'preview':selected['preview'],'filenamePreset':'Portable'}).status_code,400)
            result=self.post(path,{'preview':selected['preview']})
            self.assertEqual(result.status_code,200,result.json)
            self.assertEqual(target.read_bytes(),sources[1].read_bytes())

    def test_startup_recovers_only_abandoned_reviewed_reservation(self):
        from storiesonhand_web.manual_match import claim
        from storiesonhand_web.operations import REVIEWED_IMPORT_MESSAGE,MANUAL_IMPORT_MESSAGE
        opaque,endpoint=self.batch()
        batch,ordinal=endpoint.rsplit('/',2)[-2:]
        with self.db:
            claim(self.db,self.actor,{'batch':batch,'ordinal':int(ordinal)},self.jobs[0])
            self.db.execute("UPDATE acquisition_job SET state='manual',message=? WHERE id=?",
                            (REVIEWED_IMPORT_MESSAGE,self.jobs[0]))
            self.db.execute("UPDATE acquisition_job SET state='manual',message=? WHERE id=?",
                            (MANUAL_IMPORT_MESSAGE,self.jobs[1]))
        self.imports.recover(self.db)
        self.assertEqual(self.db.execute('SELECT state FROM bulk_import_batch WHERE id=?',(batch,)).fetchone()[0],'failed')
        messages=dict(self.db.execute('SELECT id,message FROM acquisition_job'))
        self.assertIn('interrupted',messages[self.jobs[0]])
        self.assertEqual(messages[self.jobs[1]],MANUAL_IMPORT_MESSAGE)
        self.assertTrue(opaque.is_file())
