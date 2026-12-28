"""Fast, offline guide browsing from a licensed and immutable official snapshot."""
from dataclasses import replace
from functools import lru_cache
from pathlib import Path
import json
import re

from storiesonhand_core.custom_formats import SUPPORTED,validate_formats
from storiesonhand_core.trash_import import preview,reviewed_payload

DATA=Path(__file__).parent/'data'/'trash-guides.json'
PROFILE_PATH=re.compile(r'docs/json/(radarr|sonarr)/quality-profiles/[a-z0-9_-]+\.json')


@lru_cache(maxsize=1)
def snapshot():
    data=json.loads(DATA.read_text(encoding='utf-8'))
    if data.get('license')!='MIT' or not re.fullmatch('[a-f0-9]{40}',data.get('revision','')):
        raise ValueError('The installed guide snapshot is invalid.')
    return data


def profiles():
    data=snapshot()
    # Return independent objects: request handlers must not mutate the cached source.
    return data['revision'],[(path,json.loads(json.dumps(value))) for path,value in data['files'].items()
                             if PROFILE_PATH.fullmatch(path) and value.get('visible',True)]


def plan(actor,path,revision,max_size_gb=None,scores=None):
    data=snapshot();match=PROFILE_PATH.fullmatch(path) if isinstance(path,str) else None
    if not match or revision!=data['revision'] or path not in data['files']:
        raise ValueError('Choose a profile from the installed official guide snapshot and review it again.')
    application=match[1];profile=json.loads(json.dumps(data['files'][path]))
    applied=[]
    for key,group in data['files'].items():
        if not key.startswith('docs/json/'+application+'/cf-groups/') or group.get('default') not in (True,'true'):
            continue
        if profile['trash_id'] not in group.get('quality_profiles',{}).get('include',{}).values():continue
        applied.append(group['name'])
        for member in group.get('custom_formats',[]):
            if member.get('required') is True or member.get('default') is True:
                profile.setdefault('formatItems',{})[member['name']]=member['trash_id']
    profile['storiesAppliedGroups']=applied
    required=set(profile.get('formatItems',{}).values())
    formats=[item for key,item in data['files'].items() if key.startswith('docs/json/'+application+'/cf/') and item.get('trash_id') in required]
    result=preview(actor,application=application,revision=revision,profile=profile,formats=formats,
                   supported_implementations=SUPPORTED,score_set=profile.get('trash_score_set','default'),max_size_gb=max_size_gb,allow_default_scores=True,score_overrides=scores)
    blockers=list(result.blockers)
    try:validate_formats(json.loads(result.payload_json)['formats'],application)
    except ValueError as error:blockers.append(str(error))
    return replace(result,blockers=tuple(dict.fromkeys(blockers)))


def definition(actor,review,approved_digest):
    result=reviewed_payload(actor,review,approved_digest)
    validate_formats(result['formats'],result['application'])
    return dict(result,acquisitionReady=True,implementationStatus='custom-formats-v1')
