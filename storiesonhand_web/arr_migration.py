"""One-time read-only Arr comparison and transactional naming transfer."""
import json
import re
import secrets
import time

import requests

from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.naming import FORMATS, Naming, validate
from .addresses import valid_url
from .services import ServiceError
from . import arr_profiles

SOURCES = {'sonarr': 'Sonarr', 'radarr': 'Radarr'}
FIELDS = {
    'radarr': {'renameMovies': 'renameMovies', 'standardMovieFormat': 'movieFile', 'movieFolderFormat': 'movieFolder'},
    'sonarr': {'renameEpisodes': 'renameEpisodes', 'standardEpisodeFormat': 'episodeFile',
               'dailyEpisodeFormat': 'dailyFile', 'animeEpisodeFormat': 'animeFile',
               'seriesFolderFormat': 'seriesFolder', 'seasonFolderFormat': 'seasonFolder',
               'specialsFolderFormat': 'specialsFolder'},
}
LABELS = dict(FORMATS, renameMovies='Rename movies', renameEpisodes='Rename episodes',
              multiEpisodeStyle='Multi-episode style')
RANGE_STYLES = {4: 'range', 5: 'prefixed-range', 'range': 'range', 'prefixedRange': 'prefixed-range'}
PREVIEW_TTL = 1800
EXCLUSION_LIMIT = 1000
EXCLUSION_TYPES = {'radarr': ('tmdb-movie', 'tmdbId'), 'sonarr': ('tvdb-series', 'tvdbId')}
EXCLUSIONS = '_listExclusions'
PROFILES = '_qualityProfiles'


class ArrSource:
    def __init__(self, url, key):
        self.url = valid_url(url)
        if not isinstance(key, str) or not re.fullmatch(r'[A-Za-z0-9]{16,128}', key):
            raise ValueError('Enter the API key from your old app’s Settings → General.')
        self.key = key
        self.deadline = time.monotonic() + 16

    def get(self, session, suffix):
        try:
            if time.monotonic() > self.deadline:
                raise ValueError()
            with session.get(self.url + '/api/v3/' + suffix, headers={'X-Api-Key': self.key, 'Accept': 'application/json'},
                             allow_redirects=False, stream=True, timeout=(2, 4)) as response:
                if response.status_code != 200:
                    raise ValueError()
                body = bytearray()
                for chunk in response.iter_content(16384):
                    body.extend(chunk)
                    if len(body) > 512_000 or time.monotonic() > self.deadline:
                        raise ValueError()
            return json.loads(body)
        except (requests.RequestException, ValueError, RecursionError):
            raise ServiceError('Could not read those settings from the old app. Check its address, key and network access.') from None

    def snapshot(self, kind):
        with requests.Session() as session:
            session.trust_env = False
            status = self.get(session, 'system/status')
            if not isinstance(status, dict) or str(status.get('appName', '')).lower() != kind:
                raise ValueError('The address did not identify itself as the selected app.')
            naming = self.get(session, 'config/naming')
            if not isinstance(naming, dict):
                raise ValueError('The old app did not return supported naming settings.')
            def optional(path):
                try:
                    rows = self.get(session, path)
                    return rows if isinstance(rows, list) else None
                except ServiceError:
                    return None
            profiles = optional('qualityprofile')
            formats = optional('customformat') if any(isinstance(p,dict) and p.get('formatItems') for p in profiles or []) else None
            exclusions = optional('exclusions' if kind == 'radarr' else 'importlistexclusion')
        return naming, profiles, exclusions, formats


def _naming_preview(kind, current, source):
    changes, skipped = {}, []
    for origin, dest in FIELDS[kind].items():
        if origin not in source:
            continue
        value = source[origin]
        if (dest=='dailyFile' and isinstance(value,str) and value.startswith('{Series TitleYear} - {Air-Date}')
                and '{episode' not in value.casefold() and '{season' not in value.casefold()):
            # Keep the date and include canonical episode numbers in the review.
            value=value.replace('{Air-Date}','{Air-Date} - S{season:00}E{episode:00}',1)
        try:
            # Variants such as {Series.Title} change token spacing in the source app.
            # Existing native validation alone treats them as aliases. Do not silently convert.
            if isinstance(value, str) and re.search(r'\{[^{}]*\w\.\w[^{}]*\}', value):
                raise ValueError()
            validate(dict(current, **{dest: value}))
        except ValueError:
            skipped.append(LABELS[dest] + ' uses a format Stories on Hand cannot carry over as written.')
            continue
        if value != current[dest]:
            changes[dest] = {'before': current[dest], 'after': value}
    raw_style = source.get('multiEpisodeStyle')
    style = RANGE_STYLES.get(raw_style) if type(raw_style) in (str, int) else None
    if kind == 'sonarr' and style:
        if style != current['multiEpisodeStyle']:
            changes['multiEpisodeStyle'] = {'before': current['multiEpisodeStyle'], 'after': style}
    elif kind == 'sonarr' and 'multiEpisodeStyle' in source:
        skipped.append('Multi-episode style was left unchanged because the old style could not be translated.')
    if {'replaceIllegalCharacters', 'colonReplacementFormat'} & source.keys():
        skipped.append('Shared punctuation settings stay unchanged so importing one app does not change other media types.')
    return changes, skipped


def _preview_paths(naming, changes):
    paths = Naming.preview(dict(naming, **{k: item['after'] for k, item in changes.items()}))
    return {'before': Naming.preview(naming)['paths'], 'after': paths['paths'],
            'missingMetadata': paths['missingMetadata']}


def _assert_paused(db):
    running = db.execute("""
        SELECT 1 FROM engine_setting WHERE (key='enabled' AND value='true')
          OR (key='worker-lease' AND CAST(value AS REAL)>?) LIMIT 1""", (time.time(),)).fetchone()
    active = db.execute("""SELECT 1 FROM acquisition_job WHERE detached=0
        AND state IN ('submitting','uncertain','downloading','importing','searching','expanding') LIMIT 1""").fetchone()
    if running or active:
        raise ValueError('Pause new downloads and wait for active jobs to finish or resolve them before changing naming.')


def _write_naming(db, values):
    db.execute('INSERT INTO media_naming VALUES(1,?) ON CONFLICT(id) DO UPDATE SET settings=excluded.settings',
               (json.dumps(validate(values)),))


def _new_exclusions(db, kind, rows):
    identity_type, field = EXCLUSION_TYPES[kind]
    known = {row[0] for row in db.execute('SELECT external_id FROM import_list_exclusion WHERE identity_type=?', (identity_type,))}
    incoming = [row.get(field) for row in rows if isinstance(row, dict)]
    valid = {value for value in incoming if type(value) is int and 1 <= value <= 2147483647}
    if len(valid) > EXCLUSION_LIMIT:
        return [], ['The source has too many list exclusions for one import. No partial exclusion set was staged.']
    warnings = []
    if len(valid) < len(rows):
        warnings.append('Duplicate exclusions and rows without a valid catalog ID were skipped.')
    return sorted(valid-known), warnings


def preview(db, actor, body, *, source_factory=ArrSource):
    if not isinstance(body, dict) or set(body) != {'source', 'url', 'apiKey'} or body['source'] not in tuple(SOURCES):
        raise ValueError('Choose Sonarr or Radarr and enter its address and API key.')
    kind = body['source']
    source, profiles, exclusions, formats = source_factory(body['url'], body['apiKey']).snapshot(kind)
    naming = Naming(db).get()
    changes, skipped = _naming_preview(kind, naming, source)
    new_ids, exclusion_notes = _new_exclusions(db, kind, exclusions or [])
    skipped.extend(exclusion_notes)
    pending_profiles, quality_preview, profile_notes = arr_profiles.preview_rows(db,kind,profiles,formats)
    skipped.extend(profile_notes)
    plan = secrets.token_urlsafe(18)
    stamp = int(time.time())
    with db:
        db.execute("DELETE FROM arr_naming_migration WHERE status='preview' AND (created<? OR actor=?)",
                   (stamp-PREVIEW_TTL, actor))
        if changes or new_ids or pending_profiles:
            staged = dict(changes)
            if new_ids:staged[EXCLUSIONS] = new_ids
            if pending_profiles:staged[PROFILES] = pending_profiles
            db.execute("INSERT INTO arr_naming_migration VALUES(?,?,?,?,'preview',?)",
                       (plan, actor, kind, stamp, json.dumps(staged)))
    return {'planId': plan if changes or new_ids or pending_profiles else None, 'source': kind,
            'changes': [{'id': k, 'label': LABELS[k], **change} for k, change in changes.items()],
            'skipped': skipped, 'examples': _preview_paths(naming, changes),
            'profileCount': None if profiles is None else len(profiles),'qualityProfiles':quality_preview,
            'exclusionCount': None if exclusions is None else len(exclusions), 'newExclusions':len(new_ids)}


def transition(db, actor, plan, body, action):
    if not isinstance(body, dict) or (('fields' not in body or set(body)-{'fields','exclusions','profiles'}) if action == 'apply' else set(body) != {'confirmed'}):
        raise ValueError('Confirm the changes before continuing.')
    naming = Naming(db)
    Jobs(db)
    with db:
        db.execute('BEGIN IMMEDIATE')
        row = db.execute('SELECT status,created,changes,source FROM arr_naming_migration WHERE id=? AND actor=?', (plan, actor)).fetchone()
        expected = 'preview' if action == 'apply' else 'applied'
        if not row or row['status'] != expected or action == 'apply' and row['created']+PREVIEW_TTL < time.time():
            raise ValueError('That import is no longer available. Refresh the migration history or create a fresh preview.')
        current, changes = naming.get(), json.loads(row['changes'])
        exclusions = changes.pop(EXCLUSIONS, [])
        profile_rows = changes.pop(PROFILES, [])
        if action == 'apply':
            fields = body['fields']
            include = body.get('exclusions', False)
            profile_ids = body.get('profiles', [])
            available = {item['sourceId']:item for item in profile_rows}
            if (type(include) is not bool or include and not exclusions or not (include or fields or profile_ids)
                    or not isinstance(fields, list) or len(fields) > len(changes)
                    or any(not isinstance(k, str) or k not in changes for k in fields) or len(set(fields)) != len(fields)
                    or not isinstance(profile_ids,list) or len(profile_ids)>len(available)
                    or any(type(k) is not int or k not in available for k in profile_ids) or len(set(profile_ids))!=len(profile_ids)):
                raise ValueError('Choose the changes to apply from the preview.')
            selected = {k: changes[k] for k in fields}
            if selected:
                _assert_paused(db)
                if any(current[k] != change['before'] for k, change in selected.items()):
                    raise ValueError('Naming changed since the preview. Preview again to see the current values.')
                _write_naming(db, dict(current, **{k: change['after'] for k, change in selected.items()}))
            applied_count = 0
            if include:
                identity_type = EXCLUSION_TYPES[row['source']][0]
                for external_id in exclusions:
                    applied_count += db.execute('INSERT OR IGNORE INTO import_list_exclusion VALUES(?,?,?)',
                                                (identity_type,external_id,plan)).rowcount
                if db.execute('SELECT count(*) FROM import_list_exclusion').fetchone()[0] > 5000:
                    raise ValueError('The import-list exclusion limit was reached. Undo an older exclusion import first.')
                selected[EXCLUSIONS] = applied_count
            imported_profiles=arr_profiles.save(db,row['source'],[available[k] for k in profile_ids])
            if imported_profiles:selected[PROFILES]=imported_profiles
            db.execute("UPDATE arr_naming_migration SET status='applied',changes=? WHERE id=?", (json.dumps(selected), plan))
            return {'message':f'Applied {len(fields)} naming settings, added {applied_count} list exclusions and imported {len(imported_profiles)} quality profiles. Defaults and files were not changed.'}
        if body['confirmed'] is not True:
            raise ValueError('Confirm that you want to restore the old naming settings.')
        if changes:_assert_paused(db)
        restorable = {k: change['before'] for k, change in changes.items() if current[k] == change['after']}
        if restorable:
            _write_naming(db, dict(current, **restorable))
        removed = db.execute('DELETE FROM import_list_exclusion WHERE plan=?', (plan,)).rowcount
        removed_profiles, kept = arr_profiles.undo(db,profile_rows)
        if kept:
            db.execute("UPDATE arr_naming_migration SET changes=? WHERE id=?", (json.dumps({PROFILES:kept}),plan))
        else:
            db.execute("UPDATE arr_naming_migration SET status='undone' WHERE id=?", (plan,))
        message=f'Restored {len(restorable)} naming settings. Kept {len(changes)-len(restorable)} later edits and removed {removed} list exclusions.'
        if profile_rows:
            message+=f' Removed {removed_profiles} quality profiles. Kept {len(kept)} profiles that are assigned or were edited.'
        return {'message':message+' Defaults and files were not changed.'}


def history(db, actor):
    return [{'id': row['id'], 'source': row['source'], 'created': row['created'], 'status': row['status'],
             'fields': [f'{len(count)} quality profiles' if k==PROFILES else f'{count} list exclusions' if k==EXCLUSIONS else LABELS[k]
                        for k,count in json.loads(row['changes']).items()]}
            for row in db.execute("""SELECT * FROM arr_naming_migration WHERE actor=? AND status<>'preview'
                                  ORDER BY created DESC,rowid DESC LIMIT 25""", (actor,))]
