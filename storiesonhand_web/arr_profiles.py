"""Translate verified Arr profiles into native evaluation or an honest review-only draft."""
import hashlib
import json
import re
from collections import Counter

from storiesonhand_core.custom_formats import validate_formats, validate_rule

MAX_PROFILES = 40


def _int(value):
    return type(value) is int and -(2**31) <= value < 2**31


def _name(value):
    if not isinstance(value,str) or not 1 <= len(value.strip()) <= 120 or any(ord(c)<32 or ord(c)==127 for c in value):
        raise ValueError('A source name could not be represented safely.')
    return value.strip()


def _id(value):
    if not _int(value) or value < 1:
        raise ValueError('A source identity is missing or invalid.')
    return value


def _quality(row):
    if not isinstance(row,dict) or not isinstance(row.get('quality'),dict):raise ValueError('A quality entry is incomplete.')
    return _name(row['quality'].get('name'))


def _recognizable(kind, name):
    if name in {'DVD','BR-DISK','Raw-HD','SDTV'}:return True
    base = r'(?:HDTV|WEBDL|WEBRip|Bluray)-(?:480|576|720|1080|2160)p'
    remux = r'Remux-(?:1080|2160)p' if kind=='radarr' else r'Bluray-(?:1080|2160)p Remux'
    return bool(re.fullmatch(base+'|'+remux,name))


def _rule(row):
    if not isinstance(row,dict):raise ValueError('Invalid condition.')
    pairs=row.get('fields')
    if not isinstance(pairs,list) or len(pairs)>4 or any(not isinstance(f,dict) or not isinstance(f.get('name'),str) for f in pairs):
        raise ValueError('Invalid condition fields.')
    fields={f['name']:f.get('value') for f in pairs}
    if len(fields)!=len(pairs):raise ValueError('Duplicate condition field.')
    return {'implementation':row.get('implementation'),'negate':row.get('negate'),
            'required':row.get('required'),'fields':fields}


def _profile(kind, row, formats_by_id):
    profile_id = _id(row.get('id'))
    name = _name(row.get('name'))
    raw_items, scores = row.get('items'), row.get('formatItems',[])
    if not isinstance(raw_items,list) or not 1<=len(raw_items)<=80 or not isinstance(scores,list) or len(scores)>256:
        raise ValueError('The quality or format list is missing or exceeds the import limit.')
    issues, items, cutoff, seen = [], [], None, set()
    tier_ids, quality_ids = set(), set()
    # API order is low to high. Native evaluation and the app's preview rank highest first.
    for entry in reversed(raw_items):
        if not isinstance(entry,dict) or type(entry.get('allowed')) is not bool:
            raise ValueError('A quality entry is missing its enabled state.')
        children=entry.get('items',[])
        if not isinstance(children,list) or len(children)>60:
            raise ValueError('A quality group could not be read.')
        if children:
            label=_name(entry.get('name'))
            leaves=[_quality(child) for child in reversed(children)]
            identity=entry.get('id')
            tier={'name':label,'allowed':entry['allowed'],'items':leaves}
        else:
            label=_quality(entry)
            leaves=[label]
            identity=entry['quality'].get('id')
            tier={'name':label,'allowed':entry['allowed']}
        if not _int(identity) or identity < 0 or seen.intersection(leaves) or len(leaves)!=len(set(leaves)):
            raise ValueError('Quality identifiers or group members are ambiguous.')
        if identity in tier_ids:
            issues.append('Multiple tiers share a source ID. Review the upgrade cutoff.')
        tier_ids.add(identity)
        for member in children or [entry]:
            quality_id=member['quality'].get('id')
            if not _int(quality_id) or quality_id < 0 or quality_id in quality_ids:
                issues.append(f'Unclear quality ID in {label}.')
            else:
                quality_ids.add(quality_id)
            if children and (member.get('items',[]) != [] or
                             (entry['allowed'] and member.get('allowed',True) is not True)):
                issues.append(f'Nested or disabled group member in {label} needs review.')
        seen.update(leaves)
        if _int(row.get('cutoff')) and identity==row['cutoff']:cutoff=label if entry['allowed'] else None
        if entry['allowed'] and any(not _recognizable(kind,q) for q in leaves):
            issues.append(f'Unsupported enabled quality in {label}.')
        items.append(tier)
    if not any(tier['allowed'] for tier in items):issues.append('The source does not allow any quality.')
    if len({tier['name'] for tier in items})!=len(items):issues.append('Multiple quality groups use the same name.')
    source_upgrade = row.get('upgradeAllowed',False)
    if type(source_upgrade) is not bool:raise ValueError('The source upgrade setting is invalid.')
    if source_upgrade and cutoff is None:issues.append('The upgrade cutoff does not identify an enabled tier.')
    thresholds={key:row.get(key,0) for key in ('minFormatScore','cutoffFormatScore','minUpgradeFormatScore')}
    if not all(_int(value) for value in thresholds.values()):raise ValueError('Invalid format score threshold.')
    language=row.get('language')
    if language is not None and (not isinstance(language,dict) or language.get('id') != -1):
        issues.append('Source language restriction needs separate review.')
    original_scores, evaluator, used = [], [], set()
    for score in scores:
        if not isinstance(score,dict) or not _int(score.get('score')):
            raise ValueError('A custom format score could not be read exactly.')
        format_id=_id(score.get('format'))
        if format_id in used:raise ValueError('A custom format has more than one source score.')
        used.add(format_id)
        fmt=formats_by_id.get(format_id,{})
        label=_name(score.get('name') or fmt.get('name') or f'Format #{format_id}')
        original_scores.append({'id':format_id,'name':label,'score':score['score']})
        if score['score']==0:continue
        specs=fmt.get('specifications')
        if not isinstance(specs,list) or not 1<=len(specs)<=256:
            issues.append(f'Unsupported or missing rules for {label}.')
            continue
        if not -1000000<=score['score']<=1000000:
            issues.append(f'{label} needs a score between -1000000 and 1000000.')
            continue
        rules=[]
        for index,spec in enumerate(specs,1):
            # Only surface fixed validator messages. Never include source expressions.
            try:
                rule=_rule(spec)
                validate_rule(rule,kind)
            except (ValueError,TypeError,OverflowError) as error:
                reason=str(error) if type(error) is ValueError else 'Invalid condition data.'
                issues.append(f'{label} · Condition {index} · {reason}')
                break
            rules.append(rule)
        else:
            evaluator.append({'id':str(format_id),'name':label,'score':score['score'],'specifications':rules})
    try:validate_formats(evaluator,kind)
    except ValueError:issues.append('The combined custom-format rules exceed native limits.')
    # Drafts keep the exact scored references and tiers but never evaluate partial rules.
    issues=list(dict.fromkeys(issues))
    ready = not issues
    definition={'source':('Sonarr' if kind=='sonarr' else 'Radarr'), 'arrMigration':True, 'application':kind,
                'acquisitionReady':ready, 'implementationStatus':'custom-formats-v1' if ready else 'arr-review',
                'maxSizeGB':500,'profile':{'name':name,'items':items,'cutoff':cutoff,'upgradeAllowed':source_upgrade,**thresholds},
                'arrFormatScores':original_scores,'formats':evaluator if ready else [],'arrIssues':issues}
    key='arr-profile:'+kind+':'+digest(definition)
    return {'sourceId':profile_id,'key':key,'name':name,'definition':definition}


def digest(value):
    return hashlib.sha256(json.dumps(value,sort_keys=True,separators=(',',':')).encode()).hexdigest()


def preview_rows(db, kind, profiles, formats):
    if not profiles:return [], [], []
    if len(profiles)>MAX_PROFILES:return [], [], ['Too many quality profiles were returned. None were staged.']
    by_id, ambiguous = {}, set()
    for fmt in formats or []:
        if isinstance(fmt,dict) and _int(fmt.get('id')) and fmt['id']>0:
            if fmt['id'] in by_id:ambiguous.add(fmt['id'])
            by_id[fmt['id']]=fmt
    for identity in ambiguous:by_id.pop(identity)
    known={row[0] for row in db.execute("SELECT source_key FROM quality_profile WHERE source_key LIKE 'arr-profile:%'")}
    ids=Counter(row['id'] for row in profiles if isinstance(row,dict) and _int(row.get('id')))
    incoming, view, warnings = [], [], []
    for index,row in enumerate(profiles,1):
        try:
            if not isinstance(row,dict):raise ValueError('Not a profile record.')
            item=_profile(kind,row,by_id)
            if ids[item['sourceId']]>1:raise ValueError('Duplicate profile ID.')
        except ValueError as error:
            warnings.append(f'Quality profile #{index} was skipped. {error}')
            continue
        configured=item['definition']
        already=item['key'] in known
        view.append({'id':item['sourceId'],'name':item['name'],'duplicate':already,
                     'ready':configured['acquisitionReady'],'issues':configured['arrIssues'],
                     'tiers':configured['profile']['items'],'scores':configured['arrFormatScores'],
                     'cutoff':configured['profile']['cutoff'],'minimumScore':configured['profile']['minFormatScore']})
        if not already:
            incoming.append(item)
            known.add(item['key'])
    return incoming, view, warnings


def save(db, kind, selected):
    applied=[]
    description=f"Imported from {'Sonarr' if kind=='sonarr' else 'Radarr'}. Not assigned automatically."
    media=json.dumps(['movie'] if kind=='radarr' else ['tv','anime'])
    for item in selected:
        serialized=json.dumps(item['definition'])
        row=db.execute("""INSERT INTO quality_profile(source_key,name,description,media_types,definition)
            VALUES(?,?,?,?,?) ON CONFLICT(source_key) DO NOTHING RETURNING id""",
            (item['key'],item['name'],description,media,serialized)).fetchone()
        if row:
            applied.append({'id':row[0],'key':item['key'],'name':item['name'],
                            'snapshot':digest([item['name'],description,media,serialized])})
    return applied


def undo(db, imported):
    removed, kept = 0, []
    has_options=db.execute("SELECT 1 FROM sqlite_master WHERE name='request_options'").fetchone()
    for item in imported:
        identity=item['id']
        current=db.execute('SELECT name,description,media_types,definition FROM quality_profile WHERE id=? AND source_key=?',
                           (identity,item['key'])).fetchone()
        if not current:continue
        referenced=db.execute("""SELECT 1 FROM profile_default WHERE profile_id=?
            UNION ALL SELECT 1 FROM library_folder WHERE profile_id=? LIMIT 1""",(identity,identity)).fetchone()
        used=(has_options and db.execute("""SELECT 1 FROM request_options WHERE
            json_extract(CASE WHEN json_valid(settings) THEN settings ELSE '{}' END,'$.profileId')=? LIMIT 1""",(identity,)).fetchone())
        if not referenced and not used:
            used=db.execute("""SELECT 1 FROM acquisition_job WHERE detached=0 AND
                json_extract(CASE WHEN json_valid(unit) THEN unit ELSE '{}' END,'$._requestOptions.profileId')=? LIMIT 1""",(identity,)).fetchone()
        if referenced or used or digest(list(current))!=item['snapshot']:
            kept.append(item);continue
        removed+=db.execute('DELETE FROM quality_profile WHERE id=? AND source_key=?',(identity,item['key'])).rowcount
    return removed, kept
