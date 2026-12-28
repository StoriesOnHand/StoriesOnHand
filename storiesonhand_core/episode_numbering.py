"""Reviewed alternate release numbers, always attached to canonical episode IDs."""
import json,secrets
from datetime import date

SCHEMA=("CREATE TABLE IF NOT EXISTS episode_numbering(catalog_id INTEGER NOT NULL,season INTEGER NOT NULL,episode INTEGER NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(catalog_id,season,episode))",
        "CREATE TABLE IF NOT EXISTS episode_numbering_revision(catalog_id INTEGER PRIMARY KEY,revision TEXT NOT NULL,scheme TEXT NOT NULL DEFAULT 'canonical')")


def initialize(db):
    for statement in SCHEMA:db.execute(statement)
    if 'scheme' not in {row[1] for row in db.execute('PRAGMA table_info(episode_numbering_revision)')}:
        db.execute("ALTER TABLE episode_numbering_revision ADD COLUMN scheme TEXT NOT NULL DEFAULT 'canonical'")


def revision(db,catalog_id):
    row=db.execute('SELECT revision FROM episode_numbering_revision WHERE catalog_id=?',(catalog_id,)).fetchone()
    return row[0] if row else 'default'


def apply(db,catalog_id,unit):
    value=dict(unit);value['_numberingSignature']=revision(db,catalog_id)
    mode=db.execute('SELECT scheme FROM episode_numbering_revision WHERE catalog_id=?',(catalog_id,)).fetchone()
    value['_numberingScheme']=mode[0] if mode else 'canonical'
    value.pop('scene',None);value.pop('absolute',None);value.pop('absoluteVerified',None)
    value['dateUnique']=False
    if type(value.get('season')) is int and type(value.get('episode')) is int:
        row=db.execute('SELECT payload FROM episode_numbering WHERE catalog_id=? AND season=? AND episode=?',(catalog_id,value['season'],value['episode'])).fetchone()
        if row:
            mapping=json.loads(row[0]);canonical=value.get('episodeId')
            if canonical is None or canonical==mapping['canonicalId']:
                value['episodeId']=mapping['canonicalId']
                if mapping.get('scene'):value['scene']=mapping['scene']
                if mapping.get('absolute') is not None:value.update(absolute=mapping['absolute'],absoluteVerified=True)
                if mapping.get('airDate') and value.get('airDate',mapping['airDate'])==mapping['airDate']:value.update(airDate=mapping['airDate'],dateUnique=True)
    if isinstance(value.get('_pack'),list):value['_pack']=[apply(db,catalog_id,row) for row in value['_pack']]
    if isinstance(value.get('packSeasons'),dict):value['packSeasons']={key:[apply(db,catalog_id,row) for row in rows] for key,rows in value['packSeasons'].items()}
    value.pop('seasonOffsets',None)
    return value


def validate(rows,canonical,dates=None):
    if not isinstance(rows,list) or len(rows)>50:raise ValueError('Save at most one episode page at a time.')
    result={}
    for row in rows:
        if not isinstance(row,dict) or set(row)-{'episode','sceneSeason','sceneEpisode','absolute','date'} or not {'episode','sceneSeason','sceneEpisode','absolute'}.issubset(row):raise ValueError('Check the episode mapping fields.')
        number=row['episode']
        if type(number) is not int or number not in canonical or number in result:raise ValueError('Choose distinct listed canonical episodes.')
        scene_season,scene_episode,absolute=(row[key] for key in ('sceneSeason','sceneEpisode','absolute'))
        if (scene_season is None)!=(scene_episode is None):raise ValueError('Enter both alternate season and episode numbers.')
        if scene_season is not None and (type(scene_season) is not int or not 0<=scene_season<=1000 or type(scene_episode) is not int or not 1<=scene_episode<=10000):raise ValueError('Check alternate episode numbers.')
        if absolute is not None and (type(absolute) is not int or not 1<=absolute<=10000):raise ValueError('Check the absolute episode number.')
        if type(row.get('date',False)) is not bool:raise ValueError('Confirm the daily air-date mapping.')
        air_date=(dates or {}).get(number) if row.get('date') else None
        if row.get('date'):
            try:
                if not isinstance(air_date,str) or date.fromisoformat(air_date).isoformat()!=air_date:raise ValueError()
            except (ValueError,TypeError):raise ValueError('A verified catalog air date is required for daily matching.') from None
        result[number]={'canonicalId':canonical[number],'scene':{'season':scene_season,'episode':scene_episode} if scene_season is not None else None,'absolute':absolute,'airDate':air_date}
    return result


def save(db,catalog_id,season,rows,canonical,expected,*,dates=None):
    changes=validate(rows,canonical,dates)
    if revision(db,catalog_id)!=expected:raise ValueError('Episode numbering changed. Reload before saving.')
    if not changes:return expected
    all_rows={(s,e):json.loads(payload) for s,e,payload in db.execute('SELECT season,episode,payload FROM episode_numbering WHERE catalog_id=?',(catalog_id,))}
    for episode,mapping in changes.items():
        if mapping['scene'] is None and mapping['absolute'] is None and mapping.get('airDate') is None:all_rows.pop((season,episode),None)
        else:all_rows[(season,episode)]=mapping
    if len(all_rows)>5000:raise ValueError('This title exceeds the reviewed mapping limit.')
    scenes=set();absolute=set();air_dates=set()
    for mapping in all_rows.values():
        if mapping['scene']:
            pair=(mapping['scene']['season'],mapping['scene']['episode'])
            if pair in scenes:raise ValueError('Two canonical episodes cannot share an alternate episode number.')
            scenes.add(pair)
        if mapping['absolute'] is not None:
            if mapping['absolute'] in absolute:raise ValueError('Two canonical episodes cannot share an absolute number.')
            absolute.add(mapping['absolute'])
        if mapping.get('airDate'):
            if mapping['airDate'] in air_dates:raise ValueError('Two canonical episodes cannot share a daily release date.')
            air_dates.add(mapping['airDate'])
    db.execute('DELETE FROM episode_numbering WHERE catalog_id=?',(catalog_id,))
    db.executemany('INSERT INTO episode_numbering VALUES(?,?,?,?)',[(catalog_id,s,e,json.dumps(value)) for (s,e),value in all_rows.items()])
    scheme='alternate' if scenes else 'canonical'
    stamp=secrets.token_hex(16);db.execute('INSERT INTO episode_numbering_revision(catalog_id,revision,scheme) VALUES(?,?,?) ON CONFLICT(catalog_id) DO UPDATE SET revision=excluded.revision,scheme=excluded.scheme',(catalog_id,stamp,scheme))
    for job in db.execute('SELECT id,unit,state FROM acquisition_job WHERE catalog_id=? AND detached=0',(catalog_id,)).fetchall():
        db.execute('UPDATE acquisition_job SET unit=? WHERE id=?',(json.dumps(apply(db,catalog_id,json.loads(job['unit']))),job['id']))
        if job['state'] not in ('available','expanded','monitoring'):
            db.execute("UPDATE acquisition_release SET payload=json_set(payload,'$.assessment.eligible',json('false'),'$.assessment.selectable',json('false'),'$.assessment.reasons',json('[\"Episode numbering changed; refresh versions\"]')) WHERE job_id=?",(job['id'],))
    return stamp
