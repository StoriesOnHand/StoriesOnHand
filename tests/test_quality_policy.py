import copy,json,sqlite3,tempfile,time,unittest
from pathlib import Path
from unittest.mock import patch,MagicMock
from storiesonhand_core.acquisition import assess,Jobs
from storiesonhand_core.quality_policy import validate,better,limits,save
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.profiles import Profiles
from storiesonhand_web.upgrades import UpgradeMonitor
from storiesonhand_web.engine import Engine


class QualityPolicyTests(unittest.TestCase):
    def setUp(self):
        self.definition={'source':'TRaSH-Guides/Guides','application':'radarr','profile':{'items':[{'name':'Bluray-1080p','allowed':True},{'name':'WEBDL-1080p','allowed':True}],'cutoff':'Bluray-1080p','upgradeAllowed':True,'cutoffFormatScore':200,'minUpgradeFormatScore':50},'formats':[],'maxSizeGB':20,'acquisitionReady':True,'implementationStatus':'custom-formats-v1','videoPolicy':{'upgrades':True,'sizes':[]}}
        self.item={'kind':'movie','title':'Fictional Film','year':2024,'runtime':100,'_quality':self.definition}
        self.release={'title':'Fictional.Film.2024.1080p.WEB-DL','size':2*1024**3,'protocol':'usenet','provider':'Fixture','guid':'old','fetched':time.time()}
    def test_size_enforced_and_unknown_runtime_fails_closed(self):
        self.definition['videoPolicy']['sizes']=[{'quality':'WEBDL-1080p','minimum':10,'preferred':20,'maximum':30}]
        self.assertTrue(assess(self.release,self.item,{})['eligible'])
        for size in (1024,4*1024**3):self.assertFalse(assess(dict(self.release,size=size),self.item,{})['selectable'])
        self.assertFalse(assess(self.release,dict(self.item,runtime=None),{})['selectable'])
        self.assertEqual(limits(self.definition,'WEBDL-1080p',self.item,{})['minutes'],100)
    def test_episode_runtime_not_show_runtime(self):
        self.definition['videoPolicy']['sizes']=[{'quality':'WEBDL-1080p','minimum':0,'preferred':10,'maximum':20}]
        self.assertEqual(limits(self.definition,'WEBDL-1080p',self.item,{'episode':1,'runtime':24})['maximum'],480*1024**2)
        self.assertFalse(limits(self.definition,'WEBDL-1080p',self.item,{'episode':1})['verified'])
    def test_validation_rejects_nonfinite_booleans_duplicates_and_inverted(self):
        for v in (float('nan'),float('inf'),True,-1,5001):
            with self.assertRaises(ValueError):validate({'sizes':[{'quality':'HD','minimum':0,'preferred':1,'maximum':v}]})
        with self.assertRaises(ValueError):validate({'sizes':[{'quality':'HD','minimum':2,'preferred':1,'maximum':3}]})
    def test_upgrades_quality_first_cutoff_and_minimum_score(self):
        def result(rank,score=0):return {'eligible':True,'qualityRank':rank,'customFormatScore':score}
        self.assertTrue(better(self.definition,result(1),result(2)))
        self.assertFalse(better(self.definition,result(2,200),result(2,300)))
        self.assertFalse(better(self.definition,result(2),result(1,10000)))
        self.assertFalse(better(self.definition,result(1),result(1,49)))
        self.assertTrue(better(self.definition,result(1),result(1,50)))
        self.definition['videoPolicy']['upgrades']=False
        self.assertFalse(better(self.definition,result(1),result(2)))
    def test_failed_upgrade_restores_copy_uncertain_never_retries(self):
        with tempfile.TemporaryDirectory() as directory:
            db=sqlite3.connect(Path(directory)/'gather.sqlite3');library=Library(db);jobs=Jobs(db)
            identity=library.catalog(kind='movie',provider='tmdb',provider_id='1',title='Fictional',metadata=self.item)
            request=library.request(Principal(1,True,True),identity);job=jobs.enqueue(request,identity)
            imported=json.dumps({'files':['kept.mkv'],'root':'test','existing':False});Path(directory,'kept.mkv').write_bytes(b'fixture')
            with db:
                db.execute('INSERT INTO acquisition_upgrade(job_id,previous) VALUES(?,?)',(job,json.dumps({'imported':imported,'selected_release':1,'client_id':'fixture'})))
                db.execute("UPDATE acquisition_job SET state='uncertain',unit=? WHERE id=?",(json.dumps({'_upgrade':True}),job))
            monitor=UpgradeMonitor(Engine({'data_dir':directory},None));monitor.settle(db)
            self.assertEqual(db.execute('SELECT state FROM acquisition_job').fetchone()[0],'uncertain')
            jobs.update(job,state='waiting');monitor.settle(db)
            row=db.execute('SELECT * FROM acquisition_job').fetchone();self.assertEqual(row['state'],'available');self.assertEqual(row['imported'],imported)
            self.assertTrue(Path(directory,'kept.mkv').is_file());self.assertNotIn('_upgrade',json.loads(row['unit']));db.close()
