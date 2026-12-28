"""Durable, additive TV request scope. A member's choices never widen another's."""
import hashlib
import json

SCHEMA='''CREATE TABLE IF NOT EXISTS request_tv_scope(
 request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,
 policy TEXT NOT NULL);'''


def whole_season(policy, season):
    if not policy or policy.get('mode')=='all':
        return season>=1 or season==0 and bool((policy or {}).get('includeSpecials'))
    return season in policy['seasons'] or (season>policy['knownMax'] and policy['futureSeasons'])


def includes(policy, season, episode=None):
    if episode is not None and episode in (policy or {}).get('excludedEpisodes',{}).get(str(season),[]):return False
    if whole_season(policy,season):return True
    numbers=(policy or {}).get('episodes',{}).get(str(season),[])
    return bool(numbers) if episode is None else episode in numbers


def includes_unit(policy, unit):
    if '_pack' in unit:
        return all(includes(policy,row.get('season',unit.get('season')),row['episode']) for row in unit['_pack'])
    return type(unit.get('season')) is not int or includes(policy,unit['season'],unit.get('episode'))


def fingerprint(policy):
    if not policy:return ''  # Preserve the identity of existing whole-series jobs.
    return hashlib.sha256(json.dumps(policy,sort_keys=True,separators=(',',':')).encode()).hexdigest()


class SeasonRequests:
    def __init__(self,db):
        self.db=db

    def get(self,request_id):
        row=self.db.execute('SELECT policy FROM request_tv_scope WHERE request_id=?',(request_id,)).fetchone()
        if row:return json.loads(row[0])
        if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='history_import'").fetchone():
            numbers=set()
            for encoded, in self.db.execute('SELECT seasons FROM history_import WHERE request_id=?',(request_id,)):
                numbers.update(n for n in json.loads(encoded) if type(n) is int and 0<=n<=1000)
            if numbers:return {'mode':'selected','seasons':sorted(numbers),'futureSeasons':False,'knownMax':max(numbers)}
        return None

    @staticmethod
    def validate(selection,item,*,episode_page=None):
        if item.get('kind') not in ('tv','anime'):raise ValueError('Season choices are only available for shows.')
        if not isinstance(selection,dict) or set(selection)-{'seasons','futureSeasons','episodeSelection'}:raise ValueError('Choose the seasons to request.')
        numbers=selection.get('seasons');future=selection.get('futureSeasons',False)
        if not isinstance(numbers,list) or (not numbers and 'episodeSelection' not in selection) or len(numbers)>1001 or any(type(n) is not int for n in numbers) or type(future) is not bool:
            raise ValueError('Choose at least one valid season.')
        known={r['number'] for r in item.get('seasonList',[]) if r.get('episodeCount',0)>0}
        if not known or set(numbers)-known:raise ValueError('The season list changed. Open this title again before requesting.')
        regular={n for n in known if n>0};selected=set(numbers)
        policy={'mode':'selected','seasons':sorted(selected),'futureSeasons':future,'knownMax':max(known)}
        if future and regular.issubset(selected):policy={'mode':'all','includeSpecials':0 in selected}
        if 'episodeSelection' in selection:
            choice=selection['episodeSelection']
            if not isinstance(choice,dict) or set(choice)!={'season','page','numbers'}:
                raise ValueError('Choose episodes from a listed season.')
            season,page,episodes=choice['season'],choice['page'],choice['numbers']
            if type(season) is not int or season not in known or type(page) is not int or not 1<=page<=200:
                raise ValueError('Choose a listed episode page.')
            if not isinstance(episodes,list) or not 1<=len(episodes)<=50 or any(type(n) is not int or not 1<=n<=10000 for n in episodes):
                raise ValueError('Choose up to 50 listed episodes per page.')
            if episode_page is None:raise ValueError('Episode information is unavailable.')
            verified=episode_page(season,page)
            if verified.get('season')!=season or verified.get('page')!=page or set(episodes)-{row['number'] for row in verified['items']}:
                raise ValueError('The episode list changed. Open the season and choose again.')
            if not whole_season(policy,season):policy['episodes']={str(season):sorted(set(episodes))}
        return policy

    def merge(self,request_id,policy,*,existing_whole=False):
        """Adding seasons preserves earlier choices, active downloads and followers."""
        previous=self.get(request_id)
        if existing_whole and previous is None:previous={'mode':'all','includeSpecials':False}
        if previous:
            addition=policy
            choices={}
            for source in (previous,policy):
                for season,numbers in source.get('episodes',{}).items():
                    choices.setdefault(season,set()).update(numbers)
            if previous['mode']=='all' or policy['mode']=='all':
                policy={'mode':'all','includeSpecials':whole_season(previous,0) or whole_season(policy,0)}
            else:
                policy={'mode':'selected','seasons':sorted(set(previous['seasons'])|set(policy['seasons'])),
                        'futureSeasons':previous['futureSeasons'] or policy['futureSeasons'],
                        'knownMax':min(previous['knownMax'],policy['knownMax']) if previous['futureSeasons'] else policy['knownMax']}
            partial={season:sorted(numbers) for season,numbers in choices.items() if not whole_season(policy,int(season))}
            if partial:policy['episodes']=partial
            exclusions={}
            for source in (previous,addition):
                for season,numbers in source.get('excludedEpisodes',{}).items():
                    for number in numbers:
                        if not includes(previous,int(season),number) and not includes(addition,int(season),number):
                            exclusions.setdefault(season,set()).add(number)
            if exclusions:policy['excludedEpisodes']={key:sorted(values) for key,values in exclusions.items()}
        if sum(map(len,policy.get('episodes',{}).values()))>10000:raise ValueError('Choose whole seasons for selections over 10,000 individual episodes.')
        if policy!=previous:self.store(request_id,policy)
        return policy

    def store(self,request_id,policy):
        self.db.execute('INSERT INTO request_tv_scope VALUES(?,?) ON CONFLICT(request_id) DO UPDATE SET policy=excluded.policy',(request_id,json.dumps(policy,sort_keys=True)))
        if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='request_tv_refresh'").fetchone():
            self.db.execute("""INSERT INTO request_tv_refresh(request_id,revision) SELECT ?,?
                WHERE EXISTS(SELECT 1 FROM job_subscription WHERE request_id=?)
                ON CONFLICT(request_id) DO UPDATE SET revision=excluded.revision""",
                (request_id,fingerprint(policy),request_id))

    def selected_jobs(self,request_id,rows):
        # Retained files stay subscribed for history, not for personal retries.
        if not rows or all(row['unit_key']=='title' for row in rows):
            return rows
        scope=self.get(request_id)
        if not scope:return rows
        return [row for row in rows if row['unit_key']=='title' or includes_unit(scope,json.loads(row['unit']))]

    def unmonitor(self,request_id,season,number):
        policy=self.get(request_id)
        if not includes(policy,season,number):return
        policy=policy or {'mode':'all','includeSpecials':False}
        key=str(season)
        if whole_season(policy,season):
            excluded=policy.setdefault('excludedEpisodes',{})
            excluded[key]=sorted({*excluded.get(key,[]),number})
            if sum(map(len,excluded.values()))>10000:raise ValueError('Use smaller season selections before excluding more episodes.')
        else:
            policy['episodes'][key].remove(number)
            if not policy['episodes'][key]:del policy['episodes'][key]
            if not policy['episodes']:del policy['episodes']
        affected=[]
        for row in self.db.execute("""SELECT j.id,j.state,j.unit FROM acquisition_job j
                JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.detached=0
                AND (j.unit_key=? OR j.unit_key LIKE 'season-pack:%')""",(request_id,f's{season:02}e{number:02}')):
            unit=json.loads(row['unit'])
            if '_pack' in unit and not any((entry.get('season',unit.get('season')),entry['episode'])==(season,number) for entry in unit['_pack']):continue
            if includes_unit(policy,unit):continue
            if row['state'] in ('submitting','downloading','importing','uncertain'):
                raise ValueError('This episode has an active download or import. Wait for it to finish before changing monitoring.')
            if row['state'] not in ('available','removed'):
                affected.append((request_id,row['id']))
        self.store(request_id,policy)
        self.db.executemany('DELETE FROM job_subscription WHERE request_id=? AND job_id=?',affected)
        self.db.executemany("""UPDATE acquisition_job SET detached=1 WHERE id=?
            AND NOT EXISTS(SELECT 1 FROM job_subscription WHERE job_id=?)""",[(job,job) for _,job in affected])
