import copy,json,sqlite3,unittest
from unittest.mock import patch
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.request_policy import DEFAULT
import test_request_visibility as fixtures


class RequestPolicyAPITests(unittest.TestCase):
    setUp=fixtures.VisibilityTests.setUp
    tearDown=fixtures.VisibilityTests.tearDown
    get=fixtures.VisibilityTests.get
    def post(self,path,body,admin=False):return (self.admin if admin else self.member).post(path,json=body,base_url='https://gather.test',headers={'X-CSRF-Token':'fixture'})
    def test_admin_policy_and_member_usage_have_separate_boundaries(self):
        self.assertEqual(self.get('/api/admin/request-policy').status_code,403)
        self.assertEqual(self.post('/api/admin/request-policy',{'settings':DEFAULT}).status_code,403)
        self.assertEqual(self.get('/api/request-policy').json['windowDays'],7)
        value=copy.deepcopy(DEFAULT);value['approvalRequired']=True;value['weeklyLimits']['book']=2
        self.assertEqual(self.post('/api/admin/request-policy',{'settings':value},True).status_code,200)
        identity=Library(self.db).catalog(kind='book',provider='fixture',provider_id='2',title='Another',metadata={'kind':'book','provider':'fixture','providerId':'2','title':'Another','ref':'fixture:book:2','destination':'Books'})
        saved=self.post('/api/requests',{'catalogId':identity});self.assertEqual(saved.status_code,201);self.assertEqual(saved.json['status'],'pending');request=saved.json['id']
        self.assertEqual(self.post(f'/api/requests/{request}/start',{}).status_code,400)
        self.assertEqual(self.post(f'/api/admin/requests/{request}/decision',{'decision':'approved'}).status_code,403)
        self.assertEqual(self.post(f'/api/admin/requests/{request}/decision',{'decision':'approved'},True).status_code,200)
        self.assertEqual(self.db.execute('SELECT state FROM request_approval WHERE request_id=?',(request,)).fetchone()[0],'approved')
    def test_pending_cannot_enqueue_through_explicit_retry_even_when_engine_enabled(self):
        value=copy.deepcopy(DEFAULT);value['approvalRequired']=True
        self.post('/api/admin/request-policy',{'settings':value},True)
        identity=Library(self.db).catalog(kind='book',provider='fixture',provider_id='2',title='Another',metadata={'kind':'book','provider':'fixture','providerId':'2','title':'Another','ref':'fixture:book:2','destination':'Books'})
        request=self.post('/api/requests',{'catalogId':identity}).json['id']
        self.config['engine']={'configured':True};Jobs(self.db).set_enabled(True)
        result=self.post(f'/api/requests/{request}/start',{});self.assertEqual(result.status_code,403)
        self.assertEqual(self.db.execute('SELECT count(*) FROM job_subscription WHERE request_id=?',(request,)).fetchone()[0],0)
    def test_scope_validation_does_not_change_default_policy(self):
        route='/api/admin/request-policy'
        before=self.get(route,True).json['settings']
        for payload in (True,['invalid'],{'userId':2**70,'settings':DEFAULT},
                        {'userId':2**70,'useDefault':True},{'userId':999999,'useDefault':True},
                        {'userId':0,'useDefault':True},{'userId':True,'settings':DEFAULT}):
            with self.subTest(payload=type(payload).__name__):
                self.assertEqual(self.post(route,payload,True).status_code,400)
        self.assertEqual(self.get(route+'?userId='+str(2**70),True).status_code,400)
        self.assertEqual(self.get(route,True).json['settings'],before)
    def test_category_windows_legacy_save_and_reset_to_default(self):
        target='/api/admin/request-policy'
        value=copy.deepcopy(DEFAULT)
        value['periodDays']['book']=30
        value['weeklyLimits']['book']=1
        self.assertEqual(self.post(target,{'settings':value},True).status_code,200)
        baseline=self.get('/api/request-policy').json['used']['book']
        with self.db:
            self.db.execute("INSERT INTO request_budget(owner_id,kind,catalog_id,created) VALUES(?,?,?,strftime('%s','now')-10*86400)",(self.member_id,'book',99))
        self.assertEqual(self.get('/api/request-policy').json['used']['book'],baseline+1)
        override=copy.deepcopy(value)
        override['periodDays']['book']=1
        self.assertEqual(self.post(target,{'userId':self.member_id,'settings':override},True).status_code,200)
        legacy={k:v for k,v in override.items() if k!='periodDays'}
        self.assertEqual(self.post(target,{'userId':self.member_id,'settings':legacy},True).json['settings']['periodDays']['book'],1)
        self.assertEqual(self.get('/api/request-policy').json['used']['book'],baseline)
        reset={'userId':self.member_id,'useDefault':True}
        self.assertEqual(self.post(target,reset).status_code,403)
        self.assertEqual(self.post(target,reset,True).status_code,200)
        self.assertEqual(self.get('/api/request-policy').json['windowDaysByKind']['book'],30)
        self.assertEqual(self.get('/api/request-policy').json['used']['book'],baseline+1)
        for invalid in (0,366,True,1.5):
            value['periodDays']['tv']=invalid
            self.assertEqual(self.post(target,{'settings':value},True).status_code,400)
    def test_video_policy_is_admin_only_and_validated(self):
        profile=self.get('/api/admin/profiles',True).json['profiles'][0]['id']
        self.assertEqual(self.post(f'/api/admin/profiles/{profile}/video-policy',{'sizes':[]}).status_code,403)
        self.assertEqual(self.post(f'/api/admin/profiles/{profile}/video-policy',{'sizes':[],'upgrades':True},True).status_code,400)
        self.assertEqual(self.post(f'/api/admin/profiles/{profile}/video-policy',{'sizes':[],'upgrades':False},True).status_code,200)
    def test_free_request_requires_rights_and_creates_only_owned_durable_request(self):
        item={'id':'standard:example/fictional','providerId':'standard:example/fictional','provider':'free-source','ref':'free-source:book:standard:example/fictional',
              'kind':'book','title':'Fictional Free Book','authors':['Example Writer'],'language':'en','sourceUrl':'https://standardebooks.org/ebooks/example/fictional','rightsUrl':'https://standardebooks.org/uncopyright'}
        with patch('storiesonhand_web.free_catalog.FreeCatalog.resolve',return_value=(item,{})) as resolve:
            self.assertEqual(self.post('/api/free-catalog/request',{'id':item['id']}).status_code,400)
            resolve.assert_not_called()
            result=self.post('/api/free-catalog/request',{'id':item['id'],'rightsConfirmed':True})
            self.assertEqual(result.status_code,201);self.assertEqual(result.json['status'],'saved')
            request=result.json['id'];self.assertEqual(self.db.execute('SELECT owner_id FROM request WHERE id=?',(request,)).fetchone()[0],self.member_id)
            self.assertEqual(self.db.execute('SELECT source_id FROM free_request_rights WHERE request_id=?',(request,)).fetchone()[0],item['id'])
            self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)
    def test_free_search_does_not_bypass_reviewed_audience(self):
        from storiesonhand_core.content_policy import ContentPolicies
        ContentPolicies(self.db).save(self.member_id,{'age':12})
        item={'id':'standard:example/fictional','providerId':'standard:example/fictional','provider':'free-source','ref':'free-source:book:standard:example/fictional','kind':'book','title':'Fictional Free Book','authors':['Example Writer'],'language':'en','rightsUrl':'https://standardebooks.org/uncopyright'}
        with patch('storiesonhand_web.free_catalog.FreeCatalog.resolve',return_value=(item,{})):
            self.assertEqual(self.post('/api/free-catalog/request',{'id':item['id'],'rightsConfirmed':True}).status_code,403)
        with patch('storiesonhand_web.free_catalog.FreeCatalog.browse',return_value={'items':[item]}):
            self.assertEqual(self.get('/api/free-catalog?source=standard').json['items'],[])
