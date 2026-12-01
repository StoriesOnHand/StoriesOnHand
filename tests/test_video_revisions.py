import json
from unittest.mock import patch
import test_manual_upgrade_checks as workflows
import unittest
from storiesonhand_core.acquisition import assess
from storiesonhand_core.quality_policy import better, can_improve, validate
from storiesonhand_core.video_revisions import evidence


class CorrectedReleaseTests(unittest.TestCase):
    def setUp(self):
        self.definition={'source':'guide','application':'radarr','profile':{
            'items':[{'name':'WEBDL-1080p','allowed':True}], 'cutoff':'WEBDL-1080p',
            'upgradeAllowed':True,'cutoffFormatScore':0},
            'formats':[],'maxSizeGB':20,'acquisitionReady':True,'implementationStatus':'custom-formats-v1',
            'videoPolicy':{'upgrades':True,'corrections':'upgrade'}}
        self.release={'protocol':'usenet','size':2*1024**3}

    def evaluate(self, title, kind='movie'):
        item={'title':'Fictional Film','kind':kind,'year':2024,'_quality':self.definition}
        unit={} if kind=='movie' else {'season':1,'episode':3}
        return assess(dict(self.release,title=title),item,unit)

    def test_movie_and_episode_correction_at_cutoff_without_quality_downgrade(self):
        for kind,prefix in [('movie','Fictional.Film.2024'),('tv','Fictional.Film.S01E03')]:
            self.definition['application']='radarr' if kind=='movie' else 'sonarr'
            old=self.evaluate(prefix+'.1080p.WEB-DL-GroupA',kind)
            fixed=self.evaluate(prefix+'.REPACK.1080p.WEB-DL-GroupA',kind)
            other=self.evaluate(prefix+'.1080p.WEB-DL.PROPER2-GroupB',kind)
            self.assertTrue(old['eligible'])
            self.assertTrue(can_improve(self.definition,old))
            self.assertTrue(better(self.definition,old,fixed))
            self.assertTrue(better(self.definition,fixed,other))
            self.assertFalse(better(self.definition,other,fixed))
            self.assertFalse(better(self.definition,other,other))
            for bad in (fixed|{'eligible':False},fixed|{'customFormatScore':-1},fixed|{'quality':'Bluray-1080p'},
                        self.evaluate(prefix+'.1080p.WEB-DL.REPACK-GroupB',kind),
                        self.evaluate(prefix+'.1080p.WEB-DL.x265.REPACK-GroupA',kind)):
                self.assertFalse(better(self.definition,old,bad))

    def test_markers_are_release_metadata_and_not_title_words_or_group_names(self):
        for name in ('A.Proper.Film.2024.1080p.WEB-DL-Group',
                     'Fictional.2024.1080p.WEB-DL.Improper-Group',
                     'Fictional.S01E03.A.Proper.Name.1080p.WEB-DL-Group'):
            self.assertEqual(evidence({'title':name})['revision'],0)
        for release in ({'title':'Fictional.2024.1080p.WEB-DL-PROPER'},
                        {'title':'Fictional.2024.1080p.WEB-DL-PROPER2'},
                        {'title':'Fictional.2024.1080p.WEB-DL-REPACK9'},
                        {'title':'Fictional.2024.1080p.WEB-DL.REPACK'},
                        {'title':'Fictional.2024.1080p.WEB-DL.REPACK-X','releaseGroup':'Y'},
                        {'title':'Fictional.2024.1080p.WEB-DL-X','baselineOnly':True}):
            self.assertEqual(evidence(release),{})

    def test_default_and_preference_only_modes(self):
        self.assertEqual(validate({})['corrections'],'ignore')
        with self.assertRaises(ValueError):validate({'corrections':True})
        title='Fictional.Film.2024.1080p.WEB-DL'
        for mode in ('ignore','prefer'):
            self.definition['videoPolicy']['corrections']=mode
            old=self.evaluate(title+'-Group')
            fixed=self.evaluate(title+'.PROPER-Group')
            self.assertEqual('correction' in fixed,mode=='prefer')
            self.assertFalse(can_improve(self.definition,old))
            self.assertFalse(better(self.definition,old,fixed))


class CorrectedReleaseWorkflowTests(unittest.TestCase):
    post=workflows.ManualUpgradeCheckTests.post
    save=workflows.ManualUpgradeCheckTests.save
    catalog=workflows.ManualUpgradeCheckTests.catalog
    setUp=workflows.ManualUpgradeCheckTests.setUp

    def test_profile_roundtrip_feed_choice_and_rollback_before_submission(self):
        route='/api/admin/profiles/1/video-policy'
        saved=self.post(route,{'upgrades':True,'corrections':'upgrade','sizes':[]})
        self.assertEqual(saved.status_code,200)
        self.assertEqual(saved.json['policy']['corrections'],'upgrade')
        retained=self.post(route,{'upgrades':True,'sizes':[]}) # old settings client
        self.assertEqual(retained.json['policy']['corrections'],'upgrade')
        with self.db:
            definition=json.loads(self.db.execute('SELECT definition FROM quality_profile WHERE id=1').fetchone()[0])
            definition['profile']['cutoff']='WEBDL-1080p'
            self.db.execute('UPDATE quality_profile SET definition=? WHERE id=1',(json.dumps(definition),))
            self.release['title']+='-Group'
            self.db.execute('UPDATE acquisition_release SET payload=? WHERE job_id=?',(json.dumps(self.release),self.identity))
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()
        fixed=dict(self.release,title=self.release['title'].replace('-Group','.REPACK-Group'),guid='corrected')
        item=self.engine.with_profile(self.db,self.engine.item(self.db,job))
        original=dict(self.release,assessment=assess(self.release,item,{}))
        self.jobs.releases(self.identity,[original])
        with patch.object(self.engine,'validate_file',return_value={}):
            self.assertTrue(self.monitor.queue_feed(self.db,job,[fixed]))
        choice=self.jobs.choices(self.identity)[0]
        self.assertEqual(choice['title'],fixed['title'])
        checked=dict(fixed,assessment=assess(fixed,item,{}))
        self.assertTrue(self.monitor.eligible(self.db,job,checked,item))
        self.post(route,{'upgrades':True,'corrections':'ignore'})
        current=self.engine.with_profile(self.db,self.engine.item(self.db,job))
        self.assertFalse(self.monitor.eligible(self.db,job,checked,current))
        self.assertTrue((self.root/'testing'/'fictional.mkv').is_file())
