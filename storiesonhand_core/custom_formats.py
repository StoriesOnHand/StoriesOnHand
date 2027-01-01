"""Bounded native guide-rule evaluation. No scripts or external managers execute.

Conditions are grouped by implementation: required conditions must match and at
least one condition in each group must match. Different groups are ANDed.
Unsupported fields or unverified required metadata never silently become scores.
"""
from collections import defaultdict
from functools import lru_cache
import math
import re
import time
import regex

from .languages import language, language_evidence
from .indexer_flags import SUPPORTED_FLAGS

SUPPORTED = frozenset(('ReleaseTitleSpecification', 'ReleaseGroupSpecification',
    'EditionSpecification', 'ResolutionSpecification', 'SourceSpecification',
    'QualityModifierSpecification', 'IndexerFlagSpecification',
    'LanguageSpecification', 'SizeSpecification', 'ReleaseTypeSpecification'))
REGEX_TYPES = frozenset(('ReleaseTitleSpecification', 'ReleaseGroupSpecification', 'EditionSpecification'))
LANGUAGE_IDS = {1:'en',2:'fr',3:'es',4:'de',5:'it',6:'da',7:'nl',8:'ja',9:'is',
    10:'zh',11:'ru',12:'pl',13:'vi',14:'sv',15:'no',16:'fi',17:'tr',18:'pt',
    19:'nl',20:'el',21:'ko',22:'hu',23:'he',24:'lt',25:'cs'}
LANGUAGE_TAILS = {
    'radarr': {26:'hi',27:'ro',28:'th',29:'bg',30:'pt',31:'ar',32:'uk',33:'fa',34:'bn',35:'sk',36:'lv',37:'es'},
    'sonarr': {26:'ar',27:'hi',28:'bg',29:'ml',30:'uk',31:'sk',32:'th',33:'pt',34:'es',35:'ro',36:'lv',37:'fa'}}


class EvaluationUnavailable(ValueError):
    pass


@lru_cache(maxsize=8192)
def pattern(value):
    if not isinstance(value,str) or not 1 <= len(value) <= 2048:
        raise ValueError('A custom format pattern must contain 1–2048 characters.')
    try:
        return regex.compile(value, regex.I | regex.VERSION0)
    except regex.error:
        raise ValueError('A custom format pattern is not supported by this evaluator.') from None


def validate_rule(rule, application):
    if not isinstance(rule,dict) or not isinstance(rule.get('implementation'),str) or rule['implementation'] not in SUPPORTED:
        raise ValueError('This custom format condition is not supported.')
    if type(rule.get('negate')) is not bool or type(rule.get('required')) is not bool:
        raise ValueError('Custom format conditions need explicit negate and required flags.')
    implementation=rule['implementation'];fields=rule.get('fields')
    allowed={'min','max'} if implementation=='SizeSpecification' else {'value','exceptLanguage'} if implementation=='LanguageSpecification' else {'value'}
    if not isinstance(fields,dict) or set(fields)-allowed:
        raise ValueError('This custom format condition has unsupported fields.')
    if implementation in REGEX_TYPES:
        pattern(fields.get('value'))
    elif implementation=='SizeSpecification':
        lo,hi=fields.get('min'),fields.get('max')
        if any(type(x) not in (int,float) or not math.isfinite(x) for x in (lo,hi)) or not 0<=lo<hi<=10000:
            raise ValueError('Custom format sizes need a finite minimum and maximum in GB.')
    else:
        value=fields.get('value')
        if type(value) is not int:
            raise ValueError('A custom format condition value must be an integer.')
        if implementation=='ResolutionSpecification' and value not in (0,480,576,720,1080,2160):
            raise ValueError('This resolution condition is not supported.')
        if implementation=='SourceSpecification' and value not in range(10 if application=='radarr' else 8):
            raise ValueError('This source condition is not supported.')
        if implementation=='QualityModifierSpecification' and (application!='radarr' or value not in range(6)):
            raise ValueError('This quality modifier is not supported for this application.')
        if implementation=='IndexerFlagSpecification' and value not in SUPPORTED_FLAGS[application]:
            raise ValueError('Choose a single supported indexer flag.')
        if implementation=='ReleaseTypeSpecification' and (application!='sonarr' or value not in range(5)):
            raise ValueError('This release type condition is not supported for this application.')
        if implementation=='LanguageSpecification':
            if value not in {-2,*LANGUAGE_IDS,*LANGUAGE_TAILS[application]}:
                raise ValueError('This language condition is not supported.')
            if 'exceptLanguage' in fields and type(fields['exceptLanguage']) is not bool:
                raise ValueError('The language exception must be a boolean.')


def validate_formats(formats, application):
    if application not in ('radarr','sonarr') or not isinstance(formats,list) or len(formats)>128:
        raise ValueError('Choose a supported movie or television guide profile.')
    count=0
    for item in formats:
        rules=item.get('specifications') if isinstance(item,dict) else None
        if not isinstance(rules,list) or not 1<=len(rules)<=256:
            raise ValueError('A custom format needs 1–256 conditions.')
        if type(item.get('score')) is not int or not -1000000<=item['score']<=1000000:
            raise ValueError('A custom format needs a bounded explicit score.')
        count+=len(rules)
        if count>5000:raise ValueError('This profile contains too many conditions.')
        for rule in rules:validate_rule(rule,application)


_VIDEO_LABEL = re.compile(
    r'\b(?:(3840|1920|1280)\s*[x×]\s*(2160|1080|720)|'
    r'(2160|1080|720|576|480)[pi](?:24|25|30|50|60)?(?:fps)?|4k)\b'
)


def video_resolution(title):
    """Return zero for missing evidence and None for contradictory labels."""
    text=re.sub(r'[._]+',' ',title.casefold())
    heights=set()
    for match in _VIDEO_LABEL.finditer(text):
        width,height,scan=match.groups()
        if width and int(width)*9!=int(height)*16:return None
        heights.add(int(height or scan or 2160))
    if not heights:
        # Keep legacy bare heights, but avoid episode labels and size/bitrate tags.
        text=re.sub(r'\b(?:episode|ep|e|s\d{1,3} *e)[ -]*\d+\b',' ',text)
        heights={int(n) for n in re.findall(
            r'\b(2160|1080|720|576|480)\b(?! *(?:[kmg]i?b(?:ps)?|hz|fps|bit|x)\b)',text)}
    if len(heights)>1:return None
    return next(iter(heights),0)


def media_quality(title, application):
    """Conservative source parsing; unknown quality never satisfies an enabled tier."""
    text=re.sub(r'[._]+',' ',title.casefold())
    resolution=video_resolution(title)
    modifier=0;source='Unknown'
    if re.search(r'\b(?:bdmv|bd50|bd25|br disk|blu[ -]?ray disk)\b',text):source='BR-DISK';modifier=4
    elif re.search(r'\bremux\b',text):source='Remux';modifier=5
    elif re.search(r'\b(?:blu[ -]?ray|bdrip)\b',text):source='Bluray'
    elif re.search(r'\b(?:web[ -]?dl|webdl)\b',text):source='WEBDL'
    elif re.search(r'\bweb[ -]?rip\b',text):source='WEBRip'
    elif re.search(r'\bhdtv\b',text):source='HDTV'
    elif re.search(r'\bsdtv\b',text):source='SDTV'
    elif re.search(r'\b(?:dvd|dvdrip)\b',text):source='DVD'
    elif re.search(r'\braw[ -]?hd\b',text):source='Raw-HD';modifier=3
    if source in ('DVD','BR-DISK','Raw-HD','SDTV','Unknown'):name=source
    elif source=='Remux' and application=='sonarr':name='Bluray-'+str(resolution)+'p Remux' if resolution else 'Unknown'
    else:name=source+'-'+str(resolution)+'p' if resolution else 'Unknown'
    radarr={'Unknown':0,'DVD':5,'HDTV':6,'SDTV':6,'Raw-HD':6,'WEBDL':7,'WEBRip':8,'Bluray':9,'Remux':9,'BR-DISK':9}
    sonarr={'Unknown':0,'HDTV':1,'SDTV':1,'Raw-HD':2,'WEBDL':3,'WEBRip':4,'DVD':5,'Bluray':6,'Remux':7,'BR-DISK':7}
    return {'name':name,'resolution':resolution,'source':(radarr if application=='radarr' else sonarr)[source],'modifier':modifier}


def release_type(title):
    """Use the same episode evidence as import, including alternate scene ranges."""
    from .episode_identity import combined, evidence
    name=title.casefold().replace('–','-')
    from .season_packs import dual_scope, explicit_season_ranges
    dual=dual_scope(title)
    if dual:return 4 if len(dual[0])>1 else 2
    if explicit_season_ranges(title):return 4
    span=combined(name)
    if span:return 2
    info=evidence(name)
    if info['pairs']:
        seasons={season for season,_ in info['pairs']}
        if len(seasons)>1:return 0  # contradictory episode labels are not a season pack
        return 2 if info['multi'] or len(info['pairs'])>1 else 1
    from .season_packs import season_scope
    seasons,_=season_scope(name)
    if seasons is None:return 0
    if seasons:return 4 if len(seasons)>1 else 3
    if len(info['dates'])==1 or len(info['absolute'])==1:
        return 2 if info['multi'] else 1
    return 0


def condition(rule, release, item, quality, application, deadline, facts=None):
    if time.monotonic()>=deadline:raise EvaluationUnavailable('Custom format evaluation exceeded its time limit.')
    implementation=rule['implementation'];fields=rule['fields'];value=fields.get('value')
    title=str(release.get('title',''))
    if implementation in REGEX_TYPES:
        if implementation=='ReleaseTitleSpecification':text=title
        elif implementation=='EditionSpecification':
            from .video_editions import info
            text=info(title,item,release.get('edition'))['text']
        else:
            text=release.get('releaseGroup')
            if not isinstance(text,str):
                stripped=re.sub(r'\.(?:mkv|mp4|avi|m4v)$','',title,flags=re.I)
                found=re.search(r'^\[([^\]\r\n]{1,80})\]',stripped) or re.search(r'-([A-Za-z0-9][A-Za-z0-9_]{0,79})$',stripped)
                text=found[1] if found else ''
        try:matched=bool(pattern(value).search(text,timeout=min(.01,max(.0001,deadline-time.monotonic()))))
        except TimeoutError:raise EvaluationUnavailable('Custom format evaluation exceeded its time limit.') from None
    elif implementation=='ResolutionSpecification':matched=quality['resolution']==value
    elif implementation=='SourceSpecification':matched=quality['source']==value
    elif implementation=='QualityModifierSpecification':matched=quality['modifier']==value
    elif implementation=='ReleaseTypeSpecification':
        if facts is None:
            facts = {}
        if 'release_type' not in facts:
            facts['release_type'] = release_type(title)
        matched = facts['release_type'] == value
    elif implementation=='SizeSpecification':
        size=release.get('size')
        if type(size) is not int or size<=0:
            raise EvaluationUnavailable('A positive byte count is required for size rules.')
        matched=fields['min']*1024**3<size<=fields['max']*1024**3
    elif implementation=='IndexerFlagSpecification':
        from .indexer_flags import value as flag_value
        # Missing evidence must never earn a bonus from a negated condition.
        if value not in SUPPORTED_FLAGS[application]:
            raise EvaluationUnavailable('The profile requires an unsupported indexer flag.')
        flags=flag_value(release.get('indexerFlags'),application)
        if flags is None:raise EvaluationUnavailable('Indexer flags could not be verified.')
        matched=flags&value==value
    elif implementation=='LanguageSpecification':
        if facts is None:facts={}
        if 'languages' not in facts:
            facts['languages']=language_evidence(release,[item.get('title',''),*item.get('aliases',[])])
        audio,_,unknown=facts['languages']
        if not audio:raise EvaluationUnavailable('Language tags required by this guide profile are not confirmed.')
        expected=language(item.get('language')) if value==-2 else {**LANGUAGE_IDS,**LANGUAGE_TAILS[application]}.get(value)
        if not expected:raise EvaluationUnavailable('The language required by this profile is not confirmed.')
        matched=any(code!=expected for code in audio) if fields.get('exceptLanguage') else expected in audio
        if unknown and not matched:
            raise EvaluationUnavailable('Incomplete audio tags cannot prove a language is absent.')
    else:raise EvaluationUnavailable('This custom format condition is not supported.')
    return not matched if rule['negate'] else matched


def evaluate(definition, release, item, *, seconds=.08, explain=False):
    application=definition['application'];profile=definition['profile'];formats=definition['formats']
    quality=media_quality(str(release.get('title','')),application)
    if quality['resolution'] is None:
        raise EvaluationUnavailable('Conflicting resolution labels')
    rank=0;group=None
    for index,tier in enumerate(profile['items']):
        if quality['name'] in tier.get('items',[tier['name']]) and tier['allowed']:
            rank=len(profile['items'])-index;group=tier['name'];break
    facts = {}  # Shared only by rules evaluating this release.
    deadline=time.monotonic()+seconds;matched=[];score=0
    explanations=[]
    for item_format in formats:
        groups=defaultdict(list)
        for rule in item_format['specifications']:
            groups[rule['implementation']].append((rule,condition(rule,release,item,quality,application,deadline,facts)))
        if explain:
            failures=[]
            for implementation,checks in groups.items():
                missing=[str(rule.get('name') or 'Unnamed rule')[:100] for rule,value in checks if rule['required'] and not value]
                if missing or not any(value for _,value in checks):
                    failures.append(dict(condition=implementation.removesuffix('Specification'),required=missing))
            explanations.append(dict(name=item_format['name'],points=item_format['score'],failures=failures))
        if all(any(value for _,value in matches) and all(value for rule,value in matches if rule['required']) for matches in groups.values()):
            score+=item_format['score'];matched.append({'name':item_format['name'],'score':item_format['score']})
    return {**({'formatReview':explanations} if explain else {}),'quality':quality['name'],'qualityRank':rank,'qualityGroup':group,'customFormatScore':score,
            'customFormats':matched,'minFormatScore':profile.get('minFormatScore',0),
            'meetsMinimum':score>=profile.get('minFormatScore',0),
            'maximumSizeGB':definition['maxSizeGB']}
