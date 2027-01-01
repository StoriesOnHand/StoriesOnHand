import copy,json,sqlite3,time,unittest,tempfile
from pathlib import Path
from contextlib import closing

from storiesonhand_core.acquisition import assess,Jobs
from storiesonhand_core.custom_formats import evaluate,validate_formats,EvaluationUnavailable,media_quality
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.profiles import Profiles
from storiesonhand_core.trash_import import preview
from storiesonhand_web.guides import profiles,plan,definition


def rule(value,required=False,negate=False,implementation='ReleaseTitleSpecification'):
    return {'implementation':implementation,'negate':negate,'required':required,'fields':{'value':value}}


class CustomFormatTests(unittest.TestCase):
    def test_guide_preview_identifies_each_blocked_format_without_rule_payloads(self):
        from storiesonhand_web.guides import plan,definition
        path='docs/json/radarr/quality-profiles/example.json'
        actor=Principal(1,True,True)
        files={path:dict(trash_id='a'*32,name='Example',cutoff='HD',items=[dict(name='HD',allowed=True)],
                         formatItems={'Video size':'b'*32,'Edition':'c'*32})}
        for key,implementation,value in [('b','ResolutionSpecification',900),('c','ReleaseTitleSpecification','(?private-pattern)')]:
            files['docs/json/radarr/cf/'+key+'.json']=dict(trash_id=key*32,trash_scores={'default':10},
                specifications=[dict(implementation=implementation,fields=dict(value=value),required=True,negate=False)])
        data=dict(revision='d'*40,files=files)
        result=plan(actor,path,data['revision'],scores={'b'*32:0},data=data)
        self.assertFalse(result.ready)
        self.assertEqual(len(result.blockers),2)
        self.assertIn('Video size · Condition 1',result.blockers[0])
        self.assertIn('Edition · Condition 1',result.blockers[1])
        self.assertNotIn('private-pattern',str(result.blockers))
        with self.assertRaises(ValueError):definition(actor,result,result.digest)
        files['docs/json/radarr/cf/b.json']['specifications'][0]['implementation']=[]
        self.assertIn('Unsupported rule in Video size',plan(actor,path,data['revision'],data=data).blockers)

    def test_release_type_uses_import_numbering(self):
        from storiesonhand_core.custom_formats import release_type
        examples = {
            0: ['1080p.WEB-DL','S03-S01','S01E02-S02E03'],
            1: ['S01E01','S101E1001','2x03','2025.03.04','S01E03-x264'],
            2: ['S01E01-E03','S01E01-S01E02','2x03-2x05','S01E02E03'],
            3: ['S01','Season.10','S02_COMPLETE'],
            4: ['Seasons.1-2','S01-S02','S01.S02','S01-03','Season 1 - Season 3'],
        }
        for value, labels in examples.items():
            for label in labels:
                with self.subTest(label=label):
                    self.assertEqual(release_type('Example.'+label+'.1080p'),value)

    def setUp(self):
        self.item={'title':'Fictional Harbor','kind':'movie','year':2024,'language':'en'}
        self.release={'title':'Fictional.Harbor.2024.1080p.WEB-DL.x264-EXAMPLE','protocol':'usenet','size':2*1024**3}
        self.profile={'trash_id':'a'*32,'name':'Fictional HD','items':[{'name':'Bluray-1080p','allowed':True},{'name':'WEB 1080p','allowed':True,'items':['WEBDL-1080p','WEBRip-1080p']}],
                      'cutoff':'Bluray-1080p','minFormatScore':0}
        self.data={'source':'TRaSH-Guides/Guides','application':'radarr','profile':self.profile,'formats':[],
                   'maxSizeGB':20,'acquisitionReady':True,'implementationStatus':'custom-formats-v1'}

    def custom(self,specs,score=100,name='Fictional format'):
        return {'id':'b'*32,'name':name,'score':score,'specifications':specs}

    def test_sample_explains_unmet_rules_without_changing_scoring(self):
        for app,bit in [('radarr',32),('sonarr',8)]:
            flag=dict(rule(bit,required=True,implementation='IndexerFlagSpecification'),name='Internal release')
            data=dict(self.data,application=app,formats=[self.custom([flag,rule('Harbor')])])
            release=dict(self.release,indexerFlags=[])
            result=evaluate(data,release,self.item,explain=True)
            self.assertEqual(result.pop('formatReview')[0]['failures'],[dict(condition='IndexerFlag',required=['Internal release'])])
            self.assertEqual(result,evaluate(data,release,self.item))
            self.assertEqual(result['customFormatScore'],0)
            release['indexerFlags']=['internal']
            self.assertEqual(evaluate(data,release,self.item,explain=True)['customFormatScore'],100)
            release['title']='Different'
            self.assertEqual(evaluate(data,release,self.item,explain=True)['formatReview'][0]['failures'],[dict(condition='ReleaseTitle',required=[])])

    def test_negated_indexer_flags_require_explicit_evidence(self):
        for app,bit in [('radarr',32),('sonarr',8)]:
            spec=rule(bit,negate=True,implementation='IndexerFlagSpecification')
            data=dict(self.data,application=app,formats=[self.custom([spec])])
            validate_formats(data['formats'],app)
            for missing in ({},{'indexerFlags':None},{'indexerFlags':True},
                            {'indexerFlags':['unknown']},{'indexerFlags':2**32}):
                with self.assertRaises(EvaluationUnavailable):
                    evaluate(data,dict(self.release,**missing),self.item)
            for flags,points in (([],100),(0,100),(['Internal'],0),(['internal','FreeLeech'],0),(bit,0)):
                result=evaluate(data,dict(self.release,indexerFlags=flags),self.item)
                self.assertEqual(result['customFormatScore'],points)
            spec['fields']['value']=1<<30
            with self.assertRaises(EvaluationUnavailable):
                evaluate(data,dict(self.release,indexerFlags=[]),self.item)

    def test_unknown_size_never_earns_a_negated_format_bonus(self):
        spec=dict(rule(0,negate=True,implementation='SizeSpecification'),fields={'min':1,'max':3})
        self.data['formats']=[self.custom([spec])]
        for size in (None,0,-1,True,1.5,'invalid'):
            with self.subTest(size=size), self.assertRaises(EvaluationUnavailable):
                evaluate(self.data,dict(self.release,size=size),self.item)
        for size,score in [(1,100),(2,0),(3,0),(4,100)]:
            release=dict(self.release,size=size*1024**3)
            self.assertEqual(evaluate(self.data,release,self.item)['customFormatScore'],score)

    def test_release_type_parsed_once_per_candidate(self):
        from unittest.mock import patch
        from storiesonhand_core.custom_formats import release_type
        self.data['formats'] = [
            self.custom([rule(i, implementation='ReleaseTypeSpecification')], score=i)
            for i in (1, 2, 3)
        ]
        with patch('storiesonhand_core.custom_formats.release_type', wraps=release_type) as parse:
            for title, score in [('Example.S01E01', 1), ('Example.S01', 3)]:
                result = evaluate(self.data, dict(self.release, title=title), self.item)
                self.assertEqual(result['customFormatScore'], score)
            self.assertEqual(parse.call_count, 2)

    def test_required_condition_can_satisfy_its_own_group(self):
        self.data['formats']=[self.custom([rule('WEB-DL',True),rule('does-not-match')])]
        self.assertEqual(evaluate(self.data,self.release,self.item)['customFormatScore'],100)

    def test_failed_required_condition_cannot_be_rescued_by_optional_match(self):
        self.data['formats']=[self.custom([rule('absent',True),rule('WEB-DL')])]
        self.assertEqual(evaluate(self.data,self.release,self.item)['customFormatScore'],0)

    def test_types_are_anded_and_optional_conditions_within_type_are_ored(self):
        self.data['formats']=[self.custom([rule('absent'),rule('WEB-DL'),rule(1080,implementation='ResolutionSpecification')])]
        self.assertEqual(evaluate(self.data,self.release,self.item)['customFormatScore'],100)
        self.data['formats'][0]['specifications'][-1]['fields']['value']=2160
        self.assertEqual(evaluate(self.data,self.release,self.item)['customFormatScore'],0)

    def test_negative_scores_are_enforced_before_automatic_selection(self):
        self.data['formats']=[self.custom([rule('x264')],-10000)]
        result=assess(self.release,dict(self.item,_quality=self.data),{})
        self.assertFalse(result['eligible']);self.assertEqual(result['customFormatScore'],-10000)
        self.assertEqual(result['minFormatScore'],self.data['profile'].get('minFormatScore',0))
        self.assertEqual(sum(f['score'] for f in result['customFormats']),-10000)

    def test_positive_score_does_not_bypass_title_year_or_file_limit(self):
        self.data['formats']=[self.custom([rule('WEB')],10000)]
        for release in (dict(self.release,title=self.release['title'].replace('2024','2023')),
                        dict(self.release,title=self.release['title'].replace('Fictional.Harbor','Different.Story')),
                        dict(self.release,size=21*1024**3)):
            self.assertFalse(assess(release,dict(self.item,_quality=self.data),{})['eligible'])

    def test_profile_preview_and_selection_agree_on_resolution(self):
        for app,source in [('radarr',9),('sonarr',6)]:
            active=dict(self.data,application=app,formats=[self.custom([
                rule(1080,True,False,'ResolutionSpecification'),
                rule(source,True,False,'SourceSpecification')])])
            for label in ('1080p','1920x1080','1920×1080','1920 x 1080','1920x1080.1080p'):
                title=f'Fictional.Harbor.2024.{label}.Blu-ray.x264-EXAMPLE'
                release=dict(self.release,title=title)
                preview=evaluate(active,release,self.item,explain=True)
                selected=assess(release,dict(self.item,_quality=active),{'_requestOptions':{'variant':'standard'}})
                self.assertEqual(preview['quality'],'Bluray-1080p',title)
                self.assertTrue(selected['eligible'],selected)
                self.assertEqual(selected['resolution'],1080)
                self.assertEqual(preview['customFormatScore'],100)
                self.assertEqual(selected['customFormatScore'],100)

    def test_uhd_variants_and_conflicting_labels(self):
        for label in ('4K','3840x2160','4K.2160p','3840x2160.4K'):
            release=dict(self.release,title=self.release['title'].replace('1080p',label))
            self.assertEqual(media_quality(release['title'],'radarr')['name'],'WEBDL-2160p')
            self.assertTrue(assess(release,self.item,{'_requestOptions':{'variant':'4k'}})['eligible'])
            self.assertFalse(assess(release,self.item,{'_requestOptions':{'variant':'standard'}})['selectable'])
        for label in ('4K.1080p','1920x1080.720p','1080p.2160p'):
            release=dict(self.release,title=self.release['title'].replace('1080p',label))
            result=assess(release,dict(self.item,_quality=self.data),{})
            self.assertFalse(result['selectable'])
            self.assertFalse(result['eligible'])
            self.assertIn('Conflicting resolution labels',result['reasons'])
            with self.assertRaises(EvaluationUnavailable):evaluate(self.data,release,self.item)

    def test_episode_numbers_and_bitrates_do_not_set_quality(self):
        for label in ('S02E2160','Episode 1080','EP.720','2160kbps','1080 MB','480 Hz','2160p60fpsx'):
            self.assertEqual(media_quality('Story.'+label+'.WEB-DL','sonarr')['resolution'],0,label)
        self.assertEqual(media_quality('Story.S02E2160.720p.WEB-DL','sonarr')['resolution'],720)

    def test_application_source_enums_are_distinct(self):
        self.assertEqual(media_quality(self.release['title'],'radarr')['source'],7)
        self.assertEqual(media_quality(self.release['title'],'sonarr')['source'],3)
        self.assertEqual(media_quality('Fictional 1080p Remux','radarr')['modifier'],5)
        self.assertEqual(media_quality('Fictional 1080p Remux','sonarr')['name'],'Bluray-1080p Remux')

    def test_anime_group_and_video_extension_are_parsed_without_confusing_the_title(self):
        self.data['formats']=[self.custom([rule('EXAMPLE',True,False,'ReleaseGroupSpecification')])]
        for title in ('[EXAMPLE] Fictional Harbor 1080p','Fictional.Harbor.2024.1080p.WEB-DL-EXAMPLE.mkv'):
            self.assertEqual(evaluate(self.data,dict(self.release,title=title),self.item)['customFormatScore'],100)

    def test_downloaded_bytes_cannot_exceed_reviewed_limit(self):
        from storiesonhand_web.engine import Engine
        from storiesonhand_web.services import InvalidDownload
        with tempfile.TemporaryDirectory() as directory:
            file=Path(directory)/'fictional.mkv';file.write_bytes(b'x'*201)
            with self.assertRaises(InvalidDownload):Engine.validate_file(file,'movie',{'_maximumSizeGB':.0000001})

    def test_negation_and_original_language_use_verified_tags(self):
        self.data['formats']=[self.custom([rule(-2,True,False,'LanguageSpecification')])]
        self.assertEqual(evaluate(self.data,dict(self.release,languages=['en']),self.item)['customFormatScore'],100)
        self.assertEqual(evaluate(self.data,dict(self.release,languages=['ja']),self.item)['customFormatScore'],0)
        self.data['formats'][0]['specifications'][0]['negate']=True
        with self.assertRaises(EvaluationUnavailable):evaluate(self.data,self.release,self.item)

    def test_language_exception_does_not_confuse_subtitles_with_audio(self):
        spec=rule(1,True,False,'LanguageSpecification');spec['fields']['exceptLanguage']=True
        self.data['formats']=[self.custom([spec])]
        self.assertEqual(evaluate(self.data,dict(self.release,languages=['en'],subtitleLanguages=['ja']),self.item)['customFormatScore'],0)
        self.assertEqual(evaluate(self.data,dict(self.release,languages=['en','ja']),self.item)['customFormatScore'],100)

    def test_partial_audio_never_proves_absence_or_adds_a_title_language(self):
        from unittest.mock import patch
        from storiesonhand_core.languages import language_evidence
        spec=rule(1,True,True,'LanguageSpecification')
        self.data['formats']=[self.custom([spec])]
        for tags in (['und'],['ja','und'],[{'name':'Japanese'},None]):
            with self.assertRaises(EvaluationUnavailable):
                evaluate(self.data,dict(self.release,languages=tags),self.item)
        release=dict(self.release,languages=['ja'],title='Example.English.1080p')
        self.assertEqual(evaluate(self.data,release,self.item)['customFormatScore'],100)
        self.data['formats']=[self.custom([rule(v,False,False,'LanguageSpecification')]) for v in (1,8)]
        with patch('storiesonhand_core.custom_formats.language_evidence',wraps=language_evidence) as parse:
            result=evaluate(self.data,dict(release,languages=['ja','eng','und']),self.item)
            self.assertEqual(result['customFormatScore'],200)
            self.assertEqual(parse.call_count,1)
        with self.assertRaises(ValueError):
            validate_formats([self.custom([rule(0,True,True,'LanguageSpecification')])],'radarr')

    def test_hostile_pattern_is_stopped_without_partial_scores(self):
        self.data['formats']=[self.custom([rule(r'(a|aa)+$')],-10000)]
        start=time.monotonic()
        with self.assertRaises(EvaluationUnavailable):evaluate(self.data,dict(self.release,title='a'*490+'!'),self.item,seconds=.005)
        self.assertLess(time.monotonic()-start,.25)

    def test_unknown_implementation_fields_and_invalid_pattern_cannot_activate(self):
        for bad in ({**rule('test'),'implementation':'ExternalScript'},
                    {**rule('test'),'fields':{'value':'test','shell':'anything'}},rule('(?unsupported)')):
            with self.assertRaises(ValueError):validate_formats([self.custom([bad])],'radarr')

    def test_quality_group_precedes_positive_custom_score_in_choices(self):
        with closing(sqlite3.connect(':memory:')) as db:
            Library(db);jobs=Jobs(db)
            low=self.custom([rule('WEB')],500)
            self.data['formats']=[low]
            rows=[dict(self.release,provider='Fixture',guid='web'),dict(self.release,title=self.release['title'].replace('WEB-DL','Bluray'),provider='Fixture',guid='bluray')]
            for row in rows:row['assessment']=assess(row,dict(self.item,_quality=self.data),{})
            jobs.releases(1,rows)
            self.assertIn('Bluray',jobs.choices(1)[0]['title'])

    def test_installed_hd_profile_includes_default_unwanted_formats(self):
        revision,_=profiles();review=plan(Principal(1,True,True),'docs/json/radarr/quality-profiles/hd-bluray-web.json',revision)
        missing={row['id']:0 for row in json.loads(review.payload_json)['formats'] if row['score'] is None}
        review=plan(Principal(1,True,True),'docs/json/radarr/quality-profiles/hd-bluray-web.json',revision,scores=missing)
        self.assertTrue(review.ready,review.blockers)
        active=definition(Principal(1,True,True),review,review.digest)
        self.assertIn('x265 (HD)',{row['name'] for row in active['formats']})
        self.assertTrue(assess(self.release,dict(self.item,_quality=active),{})['eligible'])
        self.assertFalse(assess(dict(self.release,title=self.release['title'].replace('x264','x265')),dict(self.item,_quality=active),{})['eligible'])

    def test_missing_published_scores_require_explicit_reviewed_override(self):
        revision,entries=profiles();actor=Principal(1,True,True)
        path=next(path for path,p in entries if path.endswith('/anime-remux-1080p.json'))
        review=plan(actor,path,revision);data=json.loads(review.payload_json)
        missing={row['id']:0 for row in data['formats'] if row['score'] is None}
        self.assertTrue(missing);self.assertFalse(review.ready)
        approved=plan(actor,path,revision,scores=missing)
        self.assertTrue(approved.ready,approved.blockers)
        with self.assertRaises(ValueError):definition(actor,approved,review.digest)
        self.assertEqual(definition(actor,approved,approved.digest)['scoreOverrides'],missing)

    def test_all_installed_profiles_have_supported_rules_after_explicit_missing_scores(self):
        revision,entries=profiles();actor=Principal(1,True,True)
        for path,_ in entries:
            with self.subTest(path=path):
                review=plan(actor,path,revision);rows=json.loads(review.payload_json)['formats']
                scores={row['id']:0 for row in rows if row['score'] is None}
                review=plan(actor,path,revision,scores=scores)
                self.assertTrue(review.ready,review.blockers)

    def test_activation_is_idempotent_and_keeps_folder_assignment(self):
        revision,_=profiles();actor=Principal(1,True,True);path='docs/json/radarr/quality-profiles/hd-bluray-web.json'
        review=plan(actor,path,revision);scores={row['id']:0 for row in json.loads(review.payload_json)['formats'] if row['score'] is None}
        review=plan(actor,path,revision,scores=scores);active=definition(actor,review,review.digest)
        with closing(sqlite3.connect(':memory:')) as db:
            Library(db);settings=Profiles(db);identity=settings.save_reviewed_guide(actor,path=path,definition=active)
            settings.save_folder(actor,name='Fictional movies',path='/library/movies',kind='movie',profile_id=identity)
            self.assertEqual(settings.save_reviewed_guide(actor,path=path,definition=active),identity)
            self.assertEqual(settings.folders()[0]['effectiveProfileId'],identity)
            self.assertFalse(Jobs(db).enabled())

    def test_stale_snapshot_or_invalid_size_is_rejected(self):
        revision,_=profiles();actor=Principal(1,True,True);path='docs/json/radarr/quality-profiles/hd-bluray-web.json'
        with self.assertRaises(ValueError):plan(actor,path,'a'*40)
        for size in (0,True,float('nan'),float('inf'),501):
            with self.assertRaises(ValueError):plan(actor,path,revision,size)
