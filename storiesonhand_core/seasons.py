"""Durable, additive TV request scope. A member's choices never widen another's."""
import hashlib
import json

SCHEMA='''CREATE TABLE IF NOT EXISTS request_tv_scope(
 request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,
 policy TEXT NOT NULL);'''


def includes(policy, season):
    if not policy or policy.get('mode')=='all':
        return season>=1 or season==0 and bool((policy or {}).get('includeSpecials'))
    return season in policy['seasons'] or (season>policy['knownMax'] and policy['futureSeasons'])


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
    def validate(selection,item):
        if item.get('kind') not in ('tv','anime'):raise ValueError('Season choices are only available for shows.')
        if not isinstance(selection,dict) or set(selection)-{'seasons','futureSeasons'}:raise ValueError('Choose the seasons to request.')
        numbers=selection.get('seasons');future=selection.get('futureSeasons',False)
        if not isinstance(numbers,list) or not numbers or len(numbers)>1001 or any(type(n) is not int for n in numbers) or type(future) is not bool:
            raise ValueError('Choose at least one valid season.')
        known={r['number'] for r in item.get('seasonList',[]) if r.get('episodeCount',0)>0}
        if not known or set(numbers)-known:raise ValueError('The season list changed. Open this title again before requesting.')
        regular={n for n in known if n>0};selected=set(numbers)
        if future and regular.issubset(selected):return {'mode':'all','includeSpecials':0 in selected}
        return {'mode':'selected','seasons':sorted(selected),'futureSeasons':future,'knownMax':max(known)}

    def merge(self,request_id,policy,*,existing_whole=False):
        """Adding seasons preserves earlier choices, active downloads and followers."""
        previous=self.get(request_id)
        if existing_whole and previous is None:previous={'mode':'all','includeSpecials':False}
        if previous:
            if previous['mode']=='all' or policy['mode']=='all':
                policy={'mode':'all','includeSpecials':includes(previous,0) or includes(policy,0)}
            else:
                policy={'mode':'selected','seasons':sorted(set(previous['seasons'])|set(policy['seasons'])),
                        'futureSeasons':previous['futureSeasons'] or policy['futureSeasons'],
                        'knownMax':min(previous['knownMax'],policy['knownMax']) if previous['futureSeasons'] else policy['knownMax']}
        self.db.execute('INSERT INTO request_tv_scope VALUES(?,?) ON CONFLICT(request_id) DO UPDATE SET policy=excluded.policy',(request_id,json.dumps(policy,sort_keys=True)))
        return policy
