"""Revision-pinned guide review with explicit native compatibility gates."""
from __future__ import annotations

import hashlib
import json
import re
import math
from dataclasses import dataclass

from .library import Principal


@dataclass(frozen=True)
class ImportPreview:
    digest: str
    payload_json: str
    blockers: tuple[str, ...]

    @property
    def ready(self):
        return not self.blockers


def _id(value):
    return isinstance(value, str) and re.fullmatch(r'[0-9a-f]{32}', value) is not None


def preview(principal: Principal, *, application: str, revision: str, profile: dict,
            formats: list[dict], supported_implementations: set[str],
            score_set: str = 'default', max_size_gb=None, allow_default_scores=False,
            score_overrides=None) -> ImportPreview:
    if not principal.is_admin:
        raise PermissionError('Only administrators can import quality settings')
    if application not in ('radarr', 'sonarr'):
        raise ValueError('Choose movie or television profile data')
    maximum=max_size_gb if max_size_gb is not None else (20 if application=='radarr' else 3)
    if type(maximum) not in (int,float) or not math.isfinite(maximum) or not .1<=maximum<=500:
        raise ValueError('Choose a maximum file size between 0.1 and 500 GB.')
    if not isinstance(revision, str) or not re.fullmatch(r'[0-9a-f]{40}', revision):
        raise ValueError('Pin the official guide data to a source revision')
    if not isinstance(profile, dict) or not _id(profile.get('trash_id')):
        raise ValueError('A valid TRaSH quality profile is required')
    if not isinstance(profile.get('name'), str) or not profile['name'].strip():
        raise ValueError('A profile name is required')
    for field in ('minFormatScore','cutoffFormatScore','minUpgradeFormatScore'):
        if field in profile and (type(profile[field]) is not int or not -1000000<=profile[field]<=1000000):
            raise ValueError('Guide score limits must be bounded integers.')
    if 'upgradeAllowed' in profile and type(profile['upgradeAllowed']) is not bool:
        raise ValueError('The guide upgrade setting must be a boolean.')
    items = profile.get('items')
    if not isinstance(items, list) or not items:
        raise ValueError('A quality profile must define its quality ordering')
    for item in items:
        if (not isinstance(item, dict) or not isinstance(item.get('name'), str)
                or type(item.get('allowed')) is not bool):
            raise ValueError('Invalid quality entry')
        if 'items' in item and (not isinstance(item['items'], list)
                                 or any(not isinstance(name, str) for name in item['items'])):
            raise ValueError('Invalid quality group')
    if not any(item['allowed'] for item in items):
        raise ValueError('A profile must allow at least one quality')
    if not isinstance(profile.get('cutoff'), str) or profile['cutoff'] not in {item['name'] for item in items if item['allowed']}:
        raise ValueError('The upgrade cutoff must be an enabled quality or group')
    references = profile.get('formatItems', {})
    if not isinstance(references, dict) or any(not isinstance(name, str) or not _id(value) for name, value in references.items()):
        raise ValueError('Invalid custom format references')
    if len(references.values())!=len(set(references.values())):
        raise ValueError('Each custom format identity may appear only once in a profile.')
    overrides=score_overrides if score_overrides is not None else {}
    if (not isinstance(overrides,dict) or set(overrides)-set(references.values())
            or any(type(value) is not int or not -1000000<=value<=1000000 for value in overrides.values())):
        raise ValueError('Choose bounded scores only for formats in the reviewed profile.')
    by_id = {}
    if not isinstance(formats,list) or len(formats)>1000:
        raise ValueError('Too many custom formats.')
    for item in formats:
        if not isinstance(item, dict) or not _id(item.get('trash_id')):
            raise ValueError('Invalid custom format identity')
        if item['trash_id'] in by_id:
            raise ValueError('Duplicate custom format identity')
        by_id[item['trash_id']] = item
    normalized = []
    blockers = []
    for name, identity in references.items():
        item = by_id.get(identity)
        if item is None:
            blockers.append(f'Missing custom format: {name}')
            continue
        specifications = item.get('specifications')
        if not isinstance(specifications, list) or not specifications:
            blockers.append(f'Custom format has no supported rules: {name}')
            continue
        for specification in specifications:
            if not isinstance(specification, dict):
                raise ValueError('Invalid custom format rule')
            implementation = specification.get('implementation')
            if not isinstance(implementation, str) or implementation not in supported_implementations:
                blockers.append(f'Unsupported rule in {name}')
            if (type(specification.get('negate')) is not bool
                    or type(specification.get('required')) is not bool
                    or not isinstance(specification.get('fields'), dict)):
                raise ValueError('Invalid custom format rule fields')
        scores = item.get('trash_scores', {})
        score = scores.get(score_set) if isinstance(scores, dict) else None
        used_set=score_set
        if score is None and allow_default_scores is True and isinstance(scores,dict):
            score=scores.get('default');used_set='default'
        guide_score=score
        if identity in overrides:score=overrides[identity];used_set='operator'
        if type(score) is not int:
            blockers.append(f'No explicit {score_set} score for {name}')
        normalized.append({'id': identity, 'name': name, 'score': score,
                           'scoreSet':used_set,'guideScore':guide_score,'specifications': specifications})
    payload = {'source': 'TRaSH-Guides/Guides', 'revision': revision, 'application': application,
               'scoreSet': score_set, 'allowDefaultScores':allow_default_scores is True,
               'scoreOverrides':overrides,'maxSizeGB':maximum, 'profile': profile, 'formats': normalized}
    serialized = json.dumps(payload, sort_keys=True, separators=(',', ':'), ensure_ascii=True)
    return ImportPreview(hashlib.sha256(serialized.encode()).hexdigest(), serialized, tuple(blockers))


def reviewed_payload(principal: Principal, plan: ImportPreview, approved_digest: str) -> dict:
    """Return reviewed data to a future transactional writer; does not apply it."""
    if not principal.is_admin:
        raise PermissionError('Only administrators can accept an import')
    if not plan.ready:
        raise ValueError('Resolve unsupported or missing formats before importing')
    if (approved_digest != plan.digest
            or hashlib.sha256(plan.payload_json.encode()).hexdigest() != approved_digest):
        raise ValueError('The import changed; review a fresh preview')
    return json.loads(plan.payload_json)
