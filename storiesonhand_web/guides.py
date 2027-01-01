"""Fast, offline guide browsing from a licensed and immutable official snapshot."""
from dataclasses import replace
from functools import lru_cache
from pathlib import Path
import json
import re

from storiesonhand_core.custom_formats import SUPPORTED,validate_formats,validate_rule
from storiesonhand_core.trash_import import preview,reviewed_payload

DATA=Path(__file__).parent/'data'/'trash-guides.json'
PROFILE_PATH=re.compile(r'docs/json/(radarr|sonarr)/quality-profiles/[a-z0-9_-]+\.json')


@lru_cache(maxsize=1)
def snapshot():
    data=json.loads(DATA.read_text(encoding='utf-8'))
    if data.get('license')!='MIT' or not re.fullmatch('[a-f0-9]{40}',data.get('revision','')):
        raise ValueError('The installed guide snapshot is invalid.')
    return data


def profiles(data=None):
    data=data or snapshot()
    # Return independent objects: request handlers must not mutate the cached source.
    return data['revision'],[(path,json.loads(json.dumps(value))) for path,value in data['files'].items()
                             if PROFILE_PATH.fullmatch(path) and value.get('visible',True)]


def plan(actor,path,revision,max_size_gb=None,scores=None,*,data=None):
    data=data or snapshot();match=PROFILE_PATH.fullmatch(path) if isinstance(path,str) else None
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
    resolved=json.loads(result.payload_json)['formats']
    try:validate_formats(resolved,application)
    except ValueError as error:
        # Keep structural limits even when collecting more than the first error.
        if len(resolved)>128 or sum(len(f['specifications']) for f in resolved)>5000:
            blockers.append(str(error))
        else:
            for entry in resolved:
                name=entry['name']
                rules=entry['specifications']
                if len(rules)>256:
                    blockers.append(f'{name} · Too many conditions (maximum 256).')
                    continue
                if type(entry['score']) is int and abs(entry['score'])>1000000:
                    blockers.append(f'{name} · Score must be between -1000000 and 1000000.')
                for index,rule in enumerate(rules,1):
                    if not isinstance(rule.get('implementation'),str) or rule['implementation'] not in SUPPORTED:
                        # preview already reports this format by name.
                        continue
                    try:validate_rule(rule,application)
                    except ValueError as reason:
                        blockers.append(f'{name} · Condition {index} · {reason}')
                        break
            if not blockers:blockers.append(str(error))
    return replace(result,blockers=tuple(dict.fromkeys(blockers)))


def definition(actor,review,approved_digest):
    result=reviewed_payload(actor,review,approved_digest)
    validate_formats(result['formats'],result['application'])
    return dict(result,acquisitionReady=True,implementationStatus='custom-formats-v1')

def synchronize(db, actor, body, *, data=None):
    """Resolve one installed preset and bind the review to its local baseline."""
    import hashlib
    path = body.get('path')
    if not isinstance(path, str) or not PROFILE_PATH.fullmatch(path):
        raise ValueError('Choose an installed quality profile.')
    prefix = 'trash:' + path + '@'
    rows = db.execute('SELECT id,definition FROM quality_profile WHERE substr(source_key,1,?)=?',
                      (len(prefix), prefix)).fetchall() if db.execute("SELECT 1 FROM sqlite_master WHERE name='quality_profile'").fetchone() else []
    if len(rows)>1:
        raise ValueError('Multiple versions are linked to this preset. Review their folder assignments before syncing.')
    old = json.loads(rows[0][1]) if rows else {}
    identity = rows[0][0] if rows else None
    scores = body.get('scores',old.get('scoreOverrides'))
    maximum = body.get('maxSizeGB',old.get('maxSizeGB'))
    review = plan(actor,path,body.get('revision'),maximum,scores,data=data)
    new = json.loads(review.payload_json)
    before = {f['id']:f for f in old.get('formats',[])}
    after = {f['id']:f for f in new['formats']}
    changes = []
    for key in sorted(set(before)|set(after)):
        a,b = before.get(key),after.get(key)
        if a == b:
            continue
        label = 'Added' if not a else 'Removed' if not b else 'Updated'
        changes.append(dict(name=(b or a)['name'],action=label,previous=a and a['score'],
                            current=b and b['score'],rulesChanged=bool(a and b and a.get('specifications')!=b.get('specifications'))))
    previous = old.get('profile',{})
    fields = [k for k in ('cutoff','items','upgradeAllowed','minFormatScore','cutoffFormatScore','name')
              if previous.get(k)!=new['profile'].get(k)]
    if old.get('maxSizeGB')!=maximum or old.get('maxSizeGB')!=new['maxSizeGB']:
        fields.append('maxSizeGB')
    if old.get('videoPolicy',{}).get('upgrades') and not new['profile'].get('upgradeAllowed'):
        review=replace(review,blockers=review.blockers+('Turn off local upgrade monitoring before applying this preset.',))
    baseline = json.dumps([identity,old,review.digest],sort_keys=True,separators=(',',':'))
    digest = hashlib.sha256(baseline.encode()).hexdigest() if rows else review.digest
    return review,dict(profileId=identity,previousRevision=old.get('revision'),previousSize=old.get('maxSizeGB'),
                       previousCutoff=previous.get('cutoff'),fields=fields,changes=changes,
                       keepsPolicy='videoPolicy' in old,digest=digest)
