"""Per-account categories and US video rating caps; unrated minors fail closed."""
import json
import hashlib

KINDS=('movie','tv','anime','book','audiobook','manga','manhwa','comic','webtoon')
MOVIE={'G':0,'PG':1,'PG-13':2,'R':3,'NC-17':4}
TV={'TV-Y':0,'TV-G':0,'TV-Y7':1,'TV-Y7-FV':1,'TV-PG':2,'TV-14':3,'TV-MA':4}
VIDEO=('movie','tv','anime')


def video_certification(item):
    scale=MOVIE if item['kind']=='movie' else TV
    values=item.get('usRatings')
    raw=values if isinstance(values,(list,tuple)) and values else [item.get('certification')]
    return max((value for value in raw if isinstance(value,str) and value in scale),key=scale.get,default=None)


class ContentPolicies:
    @staticmethod
    def fingerprint(policy):
        fields={k:policy.get(k) for k in ('age','allowedKinds','movieRating','tvRating','matureSources')}
        return hashlib.sha256(json.dumps(fields,sort_keys=True).encode()).hexdigest()

    def __init__(self,db):
        self.db=db
        db.execute('CREATE TABLE IF NOT EXISTS user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL)')
        db.execute('CREATE TABLE IF NOT EXISTS title_audience(ref TEXT PRIMARY KEY,min_age INTEGER NOT NULL)')

    def get(self,user_id):
        row=self.db.execute('SELECT settings FROM user_content_policy WHERE user_id=?',(user_id,)).fetchone()
        policy=json.loads(row[0]) if row else {'age':None,'allowedKinds':list(KINDS),'movieRating':None,'tvRating':None}
        # Older rows predate the per-user family-mode switch; default to family-safe.
        policy.setdefault('matureSources',False)
        if policy.get('movieRating') in ('G','PG','PG-13') or policy.get('tvRating') in ('TV-Y','TV-G','TV-Y7','TV-Y7-FV','TV-PG','TV-14'):
            policy['matureSources']=False
        policy['visibleKinds']=[kind for kind in policy['allowedKinds'] if kind!='manhwa' or self.manhwa_allowed(policy)]
        return policy

    @staticmethod
    def manhwa_allowed(policy):
        if policy.get('age') is not None and policy['age']<13:return False
        if policy.get('movieRating') and MOVIE[policy['movieRating']]<MOVIE['PG-13']:return False
        if policy.get('age') is None and not policy.get('movieRating') and policy.get('tvRating') and TV[policy['tvRating']]<TV['TV-14']:return False
        return True

    @staticmethod
    def normalize(body):
        if not isinstance(body,dict) or set(body)-{'age','allowedKinds','movieRating','tvRating','matureSources'}:raise ValueError('Check the content policy fields.')
        age=body.get('age')
        if age is not None and (type(age) is not int or not 0<=age<=100):raise ValueError('Choose an age from 0 to 100, or no age limit.')
        kinds=body.get('allowedKinds',list(KINDS))
        if not isinstance(kinds,list) or any(kind not in KINDS for kind in kinds):raise ValueError('Choose supported categories.')
        movie=body.get('movieRating');tv=body.get('tvRating')
        if movie is not None and movie not in MOVIE:raise ValueError('Choose a US movie rating.')
        if tv is not None and tv not in TV:raise ValueError('Choose a US television rating.')
        mature=body.get('matureSources',False)
        if type(mature) is not bool:raise ValueError('Choose whether to allow mature reading sources.')
        if age is not None:
            movie=movie or ('G' if age<7 else 'PG' if age<13 else 'PG-13' if age<17 else 'R' if age<18 else 'NC-17')
            tv=tv or ('TV-G' if age<7 else 'TV-PG' if age<14 else 'TV-14' if age<17 else 'TV-MA')
            mature=False
        return {'age':age,'allowedKinds':list(dict.fromkeys(kinds)),'movieRating':movie,'tvRating':tv,'matureSources':mature}

    def save(self,user_id,body):
        policy=self.normalize(body)
        with self.db:self.db.execute('INSERT INTO user_content_policy VALUES(?,?) ON CONFLICT(user_id) DO UPDATE SET settings=excluded.settings',(user_id,json.dumps(policy)))
        return policy

    def needs_rating(self,policy,item):
        return bool((policy['movieRating'] if item['kind']=='movie' else policy['tvRating']) and item['kind'] in ('movie','tv','anime'))

    def permits(self,policy,item):
        if not self.categories_allowed(policy,item):return False
        if item.get('kind') not in VIDEO and (item.get('requiresMature') or item.get('isAdult') or item.get('sourceMaturity')=='adult') and not policy.get('matureSources'):return False
        if item['kind'] in VIDEO:
            scale=MOVIE if item['kind']=='movie' else TV
            cap=policy['movieRating'] if item['kind']=='movie' else policy['tvRating']
            if policy['age'] is not None:
                review=self.reviewed_age(item,inherit=False)
                if review is not None and review>policy['age']:return False
            if not cap:return True
            rating=video_certification(item)
            return rating is not None and scale[rating]<=scale[cap]
        reading_age=policy['age']
        categories=set(item.get('categories',[]))|{item['kind']}
        if reading_age is None and 'manhwa' in categories and policy.get('movieRating'):
            reading_age={'G':0,'PG':10,'PG-13':13,'R':17,'NC-17':18}[policy['movieRating']]
        if reading_age is None:return True
        age=self.reviewed_age(item)
        return age is not None and age<=reading_age

    def reviewed_age(self,item,inherit=True):
        row=self.db.execute('SELECT min_age FROM title_audience WHERE ref=?',(item['ref'],)).fetchone()
        if row is not None or not inherit:return row[0] if row is not None else None
        series=item.get('seriesRef')
        if row is None and not series and self.db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='catalog'").fetchone():
            parts=item['ref'].split(':',2)
            if len(parts)==3:
                stored=self.db.execute('SELECT metadata FROM catalog WHERE provider=? AND kind=? AND provider_id=?',parts).fetchone()
                if stored:series=json.loads(stored[0]).get('seriesRef')
        if row is None and series:
            row=self.db.execute('SELECT min_age FROM title_audience WHERE ref=?',(series,)).fetchone()
        return row[0] if row is not None else None

    def rating_details(self,item):
        video=item['kind'] in VIDEO
        rating=video_certification(item) if video else None
        return {'certification':rating,'ratingSource':'TMDB' if rating and item.get('provider')=='tmdb' else None,
                'ratingRegion':'US' if rating else None,
                'minimumAge':self.reviewed_age(item,inherit=not video),
                'sourceMaturity':item.get('sourceMaturity') if not video else None,
                'sourceMaturityProvider':item.get('sourceMaturityProvider') if not video else None}

    def categories_allowed(self,policy,item):
        # A hidden category also applies when an overlapping title appears elsewhere.
        categories={kind for kind in item.get('categories',[]) if kind in KINDS} or {item['kind']}
        if 'manhwa' in categories and not self.manhwa_allowed(policy):return False
        return categories.issubset(policy['allowedKinds'])

    def audience(self,ref,min_age):
        if min_age is not None and (type(min_age) is not int or not 0<=min_age<=21):raise ValueError('Choose a minimum age from 0 to 21, or clear the review.')
        with self.db:
            if min_age is None:self.db.execute('DELETE FROM title_audience WHERE ref=?',(ref,))
            else:self.db.execute('INSERT INTO title_audience VALUES(?,?) ON CONFLICT(ref) DO UPDATE SET min_age=excluded.min_age',(ref,min_age))

    def merge(self,target,sources):
        policies=[self.get(identity) for identity in [target,*sources]]
        if not any(p['age'] is not None or p['movieRating'] or p['tvRating'] or not p['matureSources'] or set(p['allowedKinds'])!=set(KINDS) for p in policies):return
        ages=[p['age'] for p in policies if p['age'] is not None]
        movies=[p['movieRating'] for p in policies if p['movieRating']]
        televisions=[p['tvRating'] for p in policies if p['tvRating']]
        policy={'age':min(ages) if ages else None,
                         'allowedKinds':[kind for kind in KINDS if all(kind in p['allowedKinds'] for p in policies)],
                         'movieRating':min(movies,key=MOVIE.get) if movies else None,
                         'tvRating':min(televisions,key=TV.get) if televisions else None,
                         'matureSources':all(p['matureSources'] for p in policies)}
        self.db.execute('INSERT INTO user_content_policy VALUES(?,?) ON CONFLICT(user_id) DO UPDATE SET settings=excluded.settings',(target,json.dumps(policy)))
