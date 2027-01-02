"""Standalone, read-only demonstration. No production app, database or clients."""
from copy import deepcopy
from html import escape
from pathlib import Path
from datetime import date,timedelta
import json,os,re,time
from .static_cache import cache_bundle

from flask import Flask, Response, jsonify, request, send_file

ROOT=Path(__file__).parent
KINDS={'movie':'Movies','tv':'TV Shows','anime':'Anime'}
TITLES=['The Last Lighthouse','The Quiet Atlas','Orbit Nine','Paper Constellations',
        'Midnight Harbor','Beyond the Pines','The Silver Orchard','A Window to Winter',
        'The Glass River','Sunday in June','Letters from Tomorrow','The Lantern Keeper']
ITEMS=[]
for k,(kind,label) in enumerate(KINDS.items()):
    offset=(k*3)%len(TITLES)
    for n,title in enumerate(TITLES[offset:]+TITLES[:offset]):
        identity=k*100+n+1
        ITEMS.append({'catalogId':identity,'kind':kind,'provider':'demo','providerId':str(identity),
          'ref':f'demo:{kind}:{identity}','title':title,
          'year':2020+n%6,'rating':round(7.1+n%8*.2,1),'destination':label,
          'cover':f'/api/catalog/{identity}/cover','genres':['Adventure','Mystery'],
          'description':'A fictional story created for this demonstration. An unexpected discovery draws a small community into a journey across unfamiliar places, old friendships and new possibilities.',
          'inLibrary':n==2,'availability':'available' if n==2 else 'missing','requestedGlobally':n in (2,4),
          'language':'en','certification':'PG' if kind in ('movie','tv','anime') else None})


VIDEO=('movie','tv','anime')
FOLDERS=[dict(id=n,name=KINDS[k],kind=k,path='/demo/'+k,profileId=n) for n,k in enumerate(VIDEO,1)]
for record in ITEMS:
    if record['kind'] not in VIDEO:continue
    cid=record['catalogId']
    if cid==101:record.update(inLibrary=True,availability='partial',ready=3,total=30)
    if record['kind']!='movie':
        record.update(seasonCount=3,seasonList=[dict(number=i,episodeCount=10) for i in (1,2,3)])
    record.update(requestedByYou=cid in (1,3,101,212),requestedGlobally=cid in (1,3,101,212),
                  runtime=110 if record['kind']=='movie' else 42,quality='1080p',watchlisted=cid in (6,107,208))
    if cid==1:record['description']='A lighthouse keeper hears a distress call from a ship that disappeared thirty years ago. This time, she recognizes the voice.'


# Fictional, addressable records for the design gallery and all demo routes.
for record in ITEMS:
    cid=record['catalogId']
    if cid==8:
        record.update(title='The Lantern Coast',year=2026,rating=8.2,runtime=112,genres=['Mystery','Drama'],
                      description='A retired mapmaker returns to the island where her sister vanished, and finds the lighthouse lit for the first time in thirty years.')
    gallery={2:('The Quiet Atlas',7.9),102:('Glass Harbor',8.4),7:('The Silver Orchard',7.4),
             4:('Midnight Maps',8.0),104:('Signal from Alder',7.6),9:('Velvet Comet',7.1),
             106:('Northwind Letters',8.1),202:('Moonlit Courier',8.3),204:('Starfall Academy',7.8),
             205:('Paper Crane Club',8.0),206:('Tidal Spirits',7.5),207:('Lantern Fox',8.7),209:('Cloud Garden',7.2)}
    if cid in gallery:
        record.update(title=gallery[cid][0],rating=gallery[cid][1])


def create_demo():
    app=Flask(__name__,static_folder=str(ROOT/'static'),static_url_path='/assets')
    app.config['MAX_CONTENT_LENGTH']=16384

    @app.before_request
    def read_only():
        if request.method not in ('GET','HEAD','OPTIONS'):
            return jsonify(message='This is a read-only demo. Requests, downloads and account changes are disabled.'),403

    @app.after_request
    def headers(response):
        response.headers.update({'X-Content-Type-Options':'nosniff','X-Frame-Options':'DENY',
          'Referrer-Policy':'no-referrer','Permissions-Policy':'camera=(), microphone=(), geolocation=()',
          'Content-Security-Policy':"default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
          'Cache-Control':'no-store' if request.path.startswith('/api/') else 'no-cache' if response.mimetype=='text/html' else 'public, max-age=300'})
        return cache_bundle(response)

    @app.get('/health')
    def health():return jsonify(ok=True,mode='fictional-read-only-demo')

    @app.get('/api/plex-watchlist')
    def plex_watchlist():return jsonify(mode='off',checked=None,message='No real account connected in the demo.',canConnect=False)

    @app.get('/api/notifications')
    def notifications():
        import time
        return jsonify(items=[dict(id=1,title=ITEMS[2]['title'],catalogId=3,category='ready',isRead=False,
                                   created=int(time.time())-600,message='This fictional movie is ready in My Library.')],
                       unread=1,page=1,hasMore=False)

    @app.get('/api/notification-settings')
    @app.get('/api/admin/notification-settings')
    def notification_settings():
        from .notification_settings import FIELDS,LABELS
        return jsonify(readOnly=True,channels=[],eventDrafts={'email':['ready','approval']},servers=[{'id':'ntfy-public','kind':'ntfy','name':'ntfy.sh'}],
            categories=['request','approval','ready','problem','issue'],emailAvailable=False,smtp={},
            kinds={k:{'name':LABELS[k],'fields':[{'key':a,'label':b,'secret':c,'optional':d} for a,b,c,d in v]} for k,v in FIELDS.items()})

    @app.get('/api/session')
    def session():
        return jsonify(user={'id':1,'name':'Demo Visitor','username':'demo','admin':True,'canRequest':True},visibleMediaKinds=list(VIDEO),
          demo=True,preferences=preferences().get_json(),csrf='demo-no-mutations',providers=[],downloadsEnabled=False,sharedLibrary=False,
          contentPolicy={'visibleKinds':list(KINDS),'allowedKinds':list(KINDS),'matureSources':False})

    @app.get('/api/media-types')
    def media_types():return jsonify(visibleKinds=list(KINDS),readOnly=True)

    def item(identity):return next((deepcopy(i) for i in ITEMS if i['catalogId']==identity),None)

    def listing(items):
        try:page=max(1,min(100,int(request.args.get('page',1))))
        except ValueError:page=1
        size=24;pages=max(1,(len(items)+size-1)//size);page=min(page,pages)
        return {'items':items[(page-1)*size:page*size],'page':page,'pages':pages,'totalPages':pages,'perPage':size,'total':len(items),
                'hasNext':page<pages,'hasMore':page<pages,'pending':False,'personalized':True,'providers':[]}

    @app.get('/api/explore/options')
    def explore_options():return jsonify(genres=[{'id':12,'name':'Adventure'},{'id':9648,'name':'Mystery'}],providers=[{'id':1,'name':'Fictional demo service'}],sorts=['popular','rating','newest','oldest'],region='US')

    @app.get('/api/explore')
    def explore():
        kind=request.args.get('kind','movie')
        if kind not in ('movie','tv','anime'):return jsonify(message='Choose a video category.'),400
        try:
            start=int(request.args['yearFrom']) if request.args.get('yearFrom') else 1870
            end=int(request.args['yearTo']) if request.args.get('yearTo') else 2100
        except ValueError:return jsonify(message='Choose a year range.'),400
        rows=[deepcopy(i) for i in ITEMS if i['kind']==kind and start<=i['year']<=end and request.args.get('language','en') in ('','en')]
        if request.args.get('genre') not in (None,'','12','9648') or request.args.get('provider') not in (None,'','1') or request.args.get('company') or request.args.get('network'):rows=[]
        sort=request.args.get('sort','popular')
        if sort in ('newest','oldest'):rows.sort(key=lambda i:i['year'],reverse=sort=='newest')
        if sort=='rating':rows.sort(key=lambda i:i['rating'],reverse=True)
        return jsonify(**listing(rows),source='Fictional demonstration catalog',region=request.args.get('region','US'))

    @app.get('/api/people/<int:identity>')
    def person(identity):
        if identity!=1:return jsonify(message='Fictional performer not found.'),404
        return jsonify(**listing([deepcopy(i) for i in ITEMS if i['kind'] in ('movie','tv','anime')]),name='Avery Stone',biography='A fictional performer for this demonstration.')

    @app.get('/api/admin/request-policy')
    def request_policy():
        from storiesonhand_core.request_policy import DEFAULT
        return jsonify(settings=deepcopy(DEFAULT),users=[{'id':1,'name':'Demo Visitor'}])

    @app.get('/api/discover')
    @app.get('/api/search')
    @app.get('/api/discover/spotlight')
    @app.get('/api/charts')
    def discover():
        kind=request.args.get('kind','all');query=request.args.get('q','').strip().casefold()[:150]
        rows=[deepcopy(i) for i in ITEMS if (i['kind'] in VIDEO if kind=='all' else i['kind']==kind) and (not query or query in i['title'].casefold())]
        shelf=request.args.get('shelf')
        if shelf:
            from .keyless import DRAMAS,GENRES
            if shelf in DRAMAS:
                slot=list(DRAMAS).index(shelf)
                rows=[dict(i,genres=['Drama'],country=DRAMAS[shelf][0]) for i in rows
                      if i['kind']=='tv' and (i['catalogId']-101)%6==slot]
            elif shelf in GENRES:
                slot=list(GENRES).index(shelf)
                rows=[dict(i,genres=[GENRES[shelf][0]]) for i in rows if (i['catalogId']+slot)%3==0]
            elif shelf.startswith('asian-'):
                rows=[i for i in rows if i['catalogId']%2==0]
        if request.args.get('quick')=='1' and len(rows)>1 and rows[0].get('requestedByYou'):
            rows.append(rows.pop(0))
        if request.path == '/api/discover/spotlight':
            start = {'trending':0, 'recent':5, 'top':10}.get(request.args.get('chart'), 0)
            if kind=='all' and not query and not shelf:
                order=[8,2,102,7,4,104,9,106,212,202,204,205,206,207,209]
                by_id={i['catalogId']:i for i in rows}
                rows=[by_id[n] for n in order[start:start+5] if n in by_id]
            else:
                rows = (rows[start:]+rows[:start])[:5]
        result=listing(rows)
        result.update(title='Demo selections',source='Fictional demonstration catalog',period='week',
                      region='world',note='Illustrative rankings, not real viewing or sales statistics.',regions=[{'code':'world','name':'Worldwide'}])
        return jsonify(result)

    @app.get('/api/catalog/<int:identity>')
    def details(identity):
        found=item(identity)
        if not found:return jsonify(message='Demo title not found.'),404
        if found['kind'] in ('movie','tv','anime'):found['cast']=[{'id':1,'name':'Avery Stone','character':'Morgan','image':None}]
        return jsonify(item=found,requested=found.get('requestedByYou',False),requestId={1:1,3:3,101:13,212:36}.get(identity),watchlisted=found.get('watchlisted',False),
          collectionAvailable=found['kind'] =='movie',
          requestLanguage={'language':'en','foreignAudio':'dual'},languageNames={'en':'English'})

    @app.get('/api/catalog/<int:identity>/cover')
    def cover(identity):
        found=item(identity)
        if not found:return '',404
        colors=['#325b7a','#956947','#675c86','#47776d','#885666','#676d42']
        n=next(i for i,r in enumerate(ITEMS) if r['catalogId']==identity)%len(TITLES)
        color=colors[n%len(colors)];words=found['title'].split(' — ')[0].split();lines=[' '.join(words[:2]),' '.join(words[2:])]
        artwork=[
          '<path d="M177 119L195 119 218 349H153Z" fill="#efe3bb"/><path d="M166 115H207V139H166Z" fill="#e3b45c"/><path d="M187 124L25 65V182Z" fill="#f3d28b" opacity=".3"/><path d="M0 310Q90 270 180 315T360 310V370H0Z" fill="#193e52"/><path d="M0 335Q90 295 180 340T360 335V375H0Z" fill="#467e8c"/>',
          '<path d="M35 88L125 60 235 90 325 65V330L235 350 125 320 35 345Z" fill="#d4d4bc"/><path d="M125 60V320M235 90V350" stroke="#424c47" stroke-width="2"/><path d="M60 230Q90 100 160 160T285 130" fill="none" stroke="#45655d" stroke-width="5" stroke-dasharray="8 7"/><circle cx="65" cy="230" r="7" fill="#a54c36"/><circle cx="285" cy="130" r="7" fill="#a54c36"/>',
          '<circle cx="180" cy="213" r="76" fill="#c58364"/><ellipse cx="180" cy="213" rx="156" ry="47" transform="rotate(-28 180 213)" fill="none" stroke="#d9c9a6" stroke-width="3"/><ellipse cx="180" cy="213" rx="130" ry="119" fill="none" stroke="#d9c9a6" stroke-width="1" opacity=".45"/><circle cx="66" cy="268" r="12" fill="#eedcb8"/><circle cx="280" cy="75" r="4" fill="#fff"/>',
          '<path d="M45 155L304 90 219 300 162 228 109 272Z" fill="#e8d5bd"/><path d="M304 90L162 228 219 300M162 228L109 272" fill="none" stroke="#a88e80" stroke-width="2"/><path d="M46 82L66 125 104 130M255 324L272 350 311 342" fill="none" stroke="#d9cbb6" stroke-width="2"/><g fill="#f4e4ca"><circle cx="46" cy="82" r="4"/><circle cx="66" cy="125" r="4"/><circle cx="104" cy="130" r="4"/><circle cx="255" cy="324" r="4"/><circle cx="272" cy="350" r="4"/><circle cx="311" cy="342" r="4"/></g>',
          '<circle cx="280" cy="105" r="31" fill="#d4c4a1"/><path d="M35 265H325L275 312H85Z" fill="#142b3c"/><path d="M180 105V267M180 125L280 245H180" fill="#cb9c75" stroke="#152d3e" stroke-width="4"/><path d="M20 335H340M45 350H310" stroke="#b8d2d0" opacity=".5"/>',
          '<path d="M35 350L95 160 145 350ZM115 350L185 65 260 350ZM220 350L280 140 340 350Z" fill="#182f2b"/><path d="M60 350L120 220 180 350ZM190 350L235 225 300 350Z" fill="#6e9380"/><circle cx="75" cy="100" r="26" fill="#d6c596"/>',
          '<path d="M175 352V150M175 250L90 180M175 215L252 125M175 290L275 225" fill="none" stroke="#d8cfc0" stroke-width="9"/><g fill="#a6b5aa"><circle cx="90" cy="160" r="49"/><circle cx="160" cy="115" r="56"/><circle cx="247" cy="112" r="46"/><circle cx="277" cy="208" r="51"/></g><g fill="#e2bc7a"><circle cx="115" cy="150" r="8"/><circle cx="166" cy="98" r="8"/><circle cx="259" cy="195" r="8"/></g>',
          '<rect x="58" y="82" width="244" height="253" rx="120" fill="#b5d4da"/><path d="M60 335L180 145 300 335Z" fill="#e9ebe2"/><path d="M76 335L132 242 188 335ZM191 335L242 220 298 335Z" fill="#58818b"/><path d="M180 85V335M60 200H300" stroke="#2c414f" stroke-width="11"/>',
          '<path d="M155 65Q305 126 180 205T175 350" fill="none" stroke="#96c8d2" stroke-width="70"/><path d="M155 65Q305 126 180 205T175 350" fill="none" stroke="#d2e1dc" stroke-width="3"/><path d="M111 65Q260 126 137 205T132 350" fill="none" stroke="#b9d6cb" stroke-width="3"/>',
          '<circle cx="180" cy="205" r="91" fill="#d7ae65"/><path d="M70 350Q180 235 290 350Z" fill="#325e52"/><path d="M132 350V260M220 350V243M165 350V285" stroke="#cbd0a3" stroke-width="4"/><g fill="#e0d5c0"><circle cx="132" cy="250" r="20"/><circle cx="220" cy="233" r="22"/><circle cx="165" cy="278" r="17"/></g>',
          '<rect x="65" y="112" width="230" height="168" rx="4" fill="#dfceb2" transform="rotate(-12 180 200)"/><path d="M62 137L186 209 288 91" fill="none" stroke="#9c7c66" stroke-width="3"/><path d="M105 315L274 290" stroke="#dfceb2" stroke-width="3"/><circle cx="282" cy="110" r="17" fill="#a2493b"/>',
          '<path d="M105 335L123 135H237L255 335Z" fill="#132c3c"/><rect x="135" y="154" width="90" height="135" fill="#e1b463"/><path d="M180 72V136M123 135L180 93 237 135" fill="none" stroke="#d2bc92" stroke-width="6"/><path d="M150 187H210M150 216H210M150 246H210" stroke="#f4db9f" stroke-width="2"/>'
        ][n%12]
        title=''.join(f'<tspan x="32" dy="{0 if n==0 else 36}">{escape(line)}</tspan>' for n,line in enumerate(lines))
        svg=f'''<svg xmlns="http://www.w3.org/2000/svg" width="360" height="540" viewBox="0 0 360 540"><rect width="360" height="540" fill="{color}"/><rect x="15" y="15" width="330" height="510" rx="1" fill="none" stroke="#fff" opacity=".18"/>{artwork}<text x="32" y="48" fill="#fff" opacity=".7" font-size="11" font-family="sans-serif" letter-spacing="3">FICTIONAL DEMO</text><text x="32" y="410" fill="#fff" font-size="29" font-family="Georgia,serif">{title}</text><text x="32" y="496" fill="#fff" opacity=".7" font-size="11" font-family="sans-serif" letter-spacing="2">STORIES ON HAND</text></svg>'''
        return Response(svg,mimetype='image/svg+xml')

    @app.get('/api/catalog/<int:identity>/seasons')
    def seasons(identity):
        found=item(identity)
        if not found or found['kind'] not in ('tv','anime'):return '',404
        def available(n):
            if identity==101:return [1,2,3] if n==1 else []
            return list(range(1,11)) if found['inLibrary'] else []
        return jsonify(canAddMissing=True,items=[{'number':n,'available':available(n),'name':f'Season {n}','episodeCount':10,'availableEpisodes':len(available(n)),'airDate':f'202{n}-01-01','requested':False} for n in (1,2,3)],ongoing=True,requestId=None,selection=None)

    @app.get('/api/catalog/<int:identity>/episodes')
    def episodes(identity):
        found=item(identity)
        try:season=int(request.args.get('season',1))
        except ValueError:return jsonify(message='Choose a season.'),400
        if not found or found['kind'] not in ('tv','anime') or season not in (1,2,3):return jsonify(message='Choose a fictional show season.'),404
        return jsonify(items=[{'number':n,'season':season,'name':'A new beginning' if n==1 else f'Example episode {n}','airDate':f'202{season}-01-{n:02}','aired':True,'runtime':24,'inLibrary':(season==1 and n<=3 if identity==101 else found['inLibrary']),'requested':False,'requestedByYou':False,'description':'A fictional episode overview. No downloadable episode is supplied.'} for n in range(1,11)],page=1,hasMore=False,season=season,total=10)

    @app.get('/api/admin/subtitles/translation')
    def demo_translation():
        return jsonify(configured=True,demo=True,connection='fictional',languages=[
            dict(code='en',name='English',targets=['es']),dict(code='es',name='Spanish',targets=[])])

    @app.get('/api/admin/catalog/<int:identity>/subtitles/local')
    def demo_local_subtitles(identity):
        return jsonify(items=[],hasMore=False)

    @app.get('/api/admin/catalog/<int:identity>/subtitles/embedded')
    def demo_embedded_subtitles(identity):
        return jsonify(items=[dict(id='demo-video',name='Sample clip.mkv')],hasMore=False)

    @app.get('/api/admin/catalog/<int:identity>/numbering')
    def numbering_preview(identity):
        response=episodes(identity)
        if not isinstance(response,Response):return response
        data=response.get_json()
        data.update(readOnly=True,totalPages=1,revision='demo',
                    seasons=[dict(number=n,name=f'Season {n}') for n in (1,2,3)])
        return jsonify(data)

    @app.get('/api/catalog/<int:identity>/providers')
    def providers(identity):
        found=item(identity)
        if not found or found['kind'] not in ('movie','tv','anime'):return jsonify(message='Choose a fictional video title.'),404
        return jsonify(groups=[{'type':'free','label':'Fictional example','names':['Demo screening room']}],region=request.args.get('region','US'),link=None,attribution='Illustrative demo offers only. No real provider availability is asserted.')

    @app.get('/api/catalog/<int:identity>/collections')
    def collections(identity):
        return jsonify(items=[{'ref':f'demo:collection:{identity}','title':'The Lighthouse Collection','type':'movie_collection','expectedCount':3}])

    @app.get('/api/catalog/<int:identity>/collections/preview')
    def collection_preview(identity):
        found=item(identity) or ITEMS[0];rows=[deepcopy(i) for i in ITEMS if i['kind']==found['kind']][:3]
        return jsonify(ref=f'demo:collection:{identity}',title='The Lighthouse Collection',type='movie_collection',knownCount=3,expectedCount=3,complete=True,items=rows)

    @app.get('/api/requests/transfers')
    @app.get('/api/requests')
    @app.get('/api/requests/shared')
    def requests_list():
        rows=[dict(deepcopy(ITEMS[n]),id=n+1,state='available' if n==2 else 'waiting',message='Ready in the fictional library' if n==2 else 'Illustrative pending request',created_at='2026-01-15T16:00:00Z',canManage=True) for n in (0,2,12,35)]
        rows[0].update(message='Search interrupted during shutdown. Stories on Hand will retry automatically.')
        rows[2].update(state='partial',message='3 of 30 episodes in your library.',
                       retryDetails=[dict(unit='S01E04',reason='Full subtitles missing or unverified',retryAt=int(time.time())+1200)])
        for row in rows:row.update(owner='Demo Visitor',variant='standard',mine=True)
        rows[-1].update(state='downloading', message='Simulated episode downloads', total=5, queuedCount=3,
                        transfers=[{'jobId':901,'client':'qBittorrent','label':'S01E01','percent':64,'secondsLeft':480},
                                   {'jobId':902,'client':'SABnzbd','label':'S01E02','percent':27,'secondsLeft':1140}])
        if request.path.endswith('/transfers'):
            return jsonify(items=[rows[-1]])
        kind=request.args.get('kind');rows=[r for r in rows if not kind or kind=='all' or r['kind']==kind]
        status=request.args.get('status','all')
        q=request.args.get('q','').strip().casefold()
        rows=[r for r in rows if q in r['title'].casefold() and (status=='all' or r['state']=={'ready':'available'}.get(status,status))]
        return jsonify(**listing(rows),collections=[],downloadsEnabled=False,requesters=[{'id':1,'name':'Demo Visitor'}])

    @app.get('/api/requests/<int:identity>/releases')
    def demo_releases(identity):
        if identity not in (1,3,13,36):return jsonify(message='Fictional request not found.'),404
        jobs=[{'id':11,'unit_key':'title','label':'Full title','state':'waiting'}]
        if identity==13:
            jobs=[dict(id=11,unit_key='s01e04',label='S01E04',state='waiting'),
                  dict(id=12,unit_key='s01e05',label='S01E05',state='blocked',message='Check the indexer connection before searching again.')]
        if identity==36:
            jobs=[{'id':11,'unit_key':'s01e01','label':'S01E01','state':'waiting'},
                  {'id':12,'unit_key':'s01e02','label':'S01E02','state':'waiting'}]
        job=request.args.get('jobId',type=int) or jobs[0]['id']
        if job not in {row['id'] for row in jobs}:return jsonify(message='Fictional job not found.'),404
        title=ITEMS[identity-1]['title']+' '+next(x['label'] for x in jobs if x['id']==job)
        def sample(number,label,protocol,resolution,decision,why=(),basis=None):
            return {'id':number,'title':title+' · '+label,'protocol':protocol,'provider':'Demo source',
                    'size':2_800_000_000,'seeders':8,'decision':{'status':decision,'basis':basis},
                    'assessment':{'eligible':not why,'identityMatches':True,'selectable':decision!='unavailable',
                                  'resolution':resolution,'reasons':list(why),'minFormatScore':0,
                                  'customFormatScore':75 if number==1 else 0,
                                  'customFormats':[dict(name='Preferred source',score=100),
                                                   dict(name='Large file',score=-25)] if number==1 else []}}
        items=[sample(1,'1080p Blu-ray','usenet',1080,'first'),
               sample(2,'1080p WEB','torrent',1080,'alternative',basis='protocol'),
               sample(3,'2160p WEB','usenet',2160,'manual',('Outside this HD profile',)),
               sample(4,'1080p alternate','usenet',1080,'unavailable',('This copy previously failed','Skipped during automatic search'))]
        return jsonify(jobs=jobs,items=items,selectedJob=job,downloadPreference='usenet-first',readOnly=True)

    @app.get('/api/library')
    @app.get('/api/watchlist')
    def library():
        if request.path.endswith('watchlist'):
            from .watchlist_search import matches
            return jsonify(**listing([i for i in ITEMS if i.get('watchlisted') and matches(
                i,request.args.get('q','').strip(),request.args.get('kind',''))]),collections=[])
        flag='inLibrary'
        q=request.args.get('q','').strip().casefold()
        return jsonify(**listing([i for i in ITEMS if i['kind'] in VIDEO and i.get(flag) and q in i['title'].casefold()]),collections=[])

    @app.get('/api/admin/video-system')
    def system():
        return jsonify(version=os.getenv('STORIESONHAND_VERSION','Demo'),requests=4,members=1,direct=1,worker=False,downloads=False,readOnly=True,minutes=42,dbMB=18,freeGB=240,journal="WAL",jobs=9,queueCounts=dict(detached=2,queued=3,searching=0,waiting=1),seedMinutes=43200,retryMinutes=360,managedSeeds=True)

    @app.get('/api/admin/flaresolverr')
    def demo_service_health():return jsonify(address='',readOnly=True)

    @app.get('/api/admin/video-indexers')
    def indexers():
        return jsonify(items=[dict(id=1,name='Beacon Index',url='https://beacon.example.invalid/api',type='newznab',enabled=True)],presets=[],readOnly=True)

    @app.get('/api/admin/provider-catalog')
    def providers_list():
        return jsonify(providers=[dict(key='alpine',name='Alpine Archive',protocol='usenet',language='en',privacy='Private')],configured=[],loading=False,readOnly=True)

    @app.get('/api/admin/provider-catalog/alpine')
    def example_provider():
        return jsonify(name='Alpine Archive',enabled=False,priority=25,fields=[],readOnly=True)

    @app.get('/api/admin/library/recycle-bin')
    def recycle():
        return jsonify(items=[],total=0,retentionDays=14,readOnly=True)

    @app.get('/api/admin/removal-default')
    def removal_defaults():
        return jsonify(removeRequests=False,readOnly=True)

    def operation_page(rows):
        try:page=int(request.args.get('page',1));size=int(request.args.get('per_page',50))
        except ValueError:raise ValueError('Choose a valid demonstration page.') from None
        if not 1<=page<=10000 or not 1<=size<=100:raise ValueError('Choose a valid demonstration page.')
        kind=request.args.get('kind')
        if kind and kind not in KINDS:raise ValueError('Choose a demonstration category.')
        rows=[row for row in rows if not kind or row['kind']==kind];offset=(page-1)*size
        return {'items':rows[offset:offset+size],'total':len(rows),'page':page,'perPage':size,'hasMore':offset+size<len(rows),'readOnly':True}

    @app.get('/api/admin/manual-import')
    def sample_import():
        path=request.args.get('path','')
        if path=='':
            return jsonify(readOnly=True,path='',parent=None,items=[dict(name='Samples',type='folder',path='Samples')])
        if path=='Samples':
            page=2 if request.args.get('page')=='2' else 1
            name='Fictional Harbor.mkv' if page==1 else 'Fictional Valley.mkv'
            return jsonify(readOnly=True,path='Samples',parent='.',page=page,total=2,totalPages=2,items=[dict(name=name,type='file',path='Samples/'+name)])
        return jsonify(message='Unknown sample folder.'),404

    @app.get('/api/wanted/missing')
    @app.get('/api/wanted/cutoff')
    def wanted():
        if request.args.get('removed')=='1':return jsonify(items=[],total=0,page=1,hasMore=False)
        cutoff=request.path.endswith('/cutoff');rows=[]
        for index,kind in enumerate(VIDEO):
            if cutoff and kind=='anime':continue
            title=next(i for i in ITEMS if i['kind']==kind)
            row={'jobId':900+index,'catalogId':title['catalogId'],'title':title['title'],'kind':kind,'cover':title['cover'],'year':title['year'],
                'unit':'S01E01' if kind=='tv' else None,'state':'available' if cutoff else 'waiting',
                'message':'Fictional example only; the demo never starts downloads.','updated':'2026-01-15T16:00:00Z'}
            if cutoff and 'catalog_id' in request.args and str(row['catalogId'])!=request.args['catalog_id']:continue
            if cutoff:row.update(currentQuality='WEBDL-1080p',customFormatScore=0,cutoff='Bluray-1080p',cutoffFormatScore=100)
            rows.append(row)
        try:return jsonify(**operation_page(rows))
        except ValueError as error:return jsonify(message=str(error)),400

    @app.get('/api/calendar')
    def calendar():
        try:
            start=date.fromisoformat(request.args.get('start') or date.today().isoformat());days=int(request.args.get('days',14))
            if not 1<=days<=62:raise ValueError()
            start+timedelta(days=days)
        except (ValueError,OverflowError):return jsonify(message='Choose a valid date and between 1 and 62 days.'),400
        rows=[]
        for offset,(kind,status) in enumerate((('movie','released'),('tv','missing'),('anime','upcoming'))):
            if offset>=days:break
            title=next(i for i in ITEMS if i['kind']==kind)
            rows.append({'catalogId':title['catalogId'],'title':title['title'],'kind':kind,'cover':title['cover'],
                'date':(start+timedelta(days=offset)).isoformat(),'label':'Release' if kind=='movie' else 'S01E01',
                'episodeTitle':'Fictional calendar example' if kind!='movie' else None,'status':status})
        return jsonify(start=start.isoformat(),days=days,items=rows,readOnly=True,message='Fictional dates and statuses only; no real viewing or request history.')

    @app.get('/api/admin/lists')
    def import_lists():
        return jsonify(items=[{'id':1,'source':'tmdb','identifier':'123456','name':'Fictional film list','kind':'movie','enabled':False,
            'last_sync':None,'last_result':None}],traktConfigured=False,readOnly=True,message='Fictional list example; syncing and changes are disabled.')

    @app.get('/api/admin/backups')
    def backups():
        return jsonify(items=[],settings={'enabled':False,'intervalHours':24,'keep':7},folder='Not used in the read-only demo',readOnly=True,
            message='No real backups are created or offered in this demonstration.')

    @app.get('/api/preferences')
    def preferences():return jsonify(recommendationsEnabled=True,hideRequested=False,preferredLanguage='auto',foreignAudio='dual',languages={'en':'English','es':'Spanish','fr':'French'},requestLanguage={'language':'en','foreignAudio':'dual'})

    @app.get('/api/account/sign-ins')
    def signins():return jsonify(items=[],message='No real account is connected in this demo.')

    @app.get('/api/account/readers')
    @app.get('/api/admin/readers')
    @app.get('/api/admin/users/<int:identity>/readers')
    def reader_accounts(identity=None):return jsonify(items=[])

    @app.get('/api/admin/settings')
    def settings():return jsonify(fictional=True,movieWindow={'country':'US','window':'home'},releaseDelays={'usenet':0,'torrent':0},searchConnector={'feedSupported':True,'direct':True},
        releaseFeedEnabled=True,releaseFeedStatus=dict(checkedAt='2026-01-15T16:00:00Z',respondingSources=0,sources=1,
            failedSources=1,checks=[dict(label='Beacon Index',state='failed',checked=1768492800)],affectedIndexers=['Beacon Index'],message='Example feed access denied.'),downloadPreference='usenet-first',engineConfigured=False,downloadsEnabled=False,serviceLinks=[])

    @app.get('/api/admin/subtitles')
    def demo_queue():
        items=[]
        if request.args.get('status','all') in ('all','missing'):
            items.append(dict(id='example',title='The Last Lighthouse',file='Lighthouse.S01E01.mkv',
                language='en',state='missing',message='Example only. No files will change.',candidates=[],
                excludedCount=3,skippedProviders=[dict(provider='Beacon',count=2,token='demo-a'),
                                                  dict(provider='Harbor',count=1,token='demo-b')]))
        if request.args.get('status','all') in ('all','review'):
            from .subtitle_providers import match_evidence
            video={'release':'Paper.Constellations.S01E01.WEB-DL.1080p'}
            choices=[]
            for key,edition in [('a','WEB-DL.720p'),('b','BluRay.1080p')]:
                choice=dict(id=key,release='Paper.Constellations.S01E01.'+edition,provider='Beacon',
                            language='en',exact=False,hashMatch=False,hearingImpaired=False,forced=False)
                choices.append(choice | match_evidence(choice,video))
            items.append(dict(id='example-review',title='Paper Constellations',file=video['release']+'.mkv',
                language='en',state='review',message='Example only. Compare timing before choosing.',candidates=choices,
                history=[dict(state='review',changed=1768492803),dict(state='searching',changed=1768492801),
                         dict(state='queued',changed=1768492800)],excludedCount=0,skippedProviders=[]))
        if request.args.get('status','all') in ('all','available'):
            items.append(dict(id='example-upgrade',title='The Silver Orchard',file='Orchard.S01E01.mkv',
                language='en',forced=False,state='available',upgrade=True,upgradeScores=dict(original=80,verified=100),
                message='Verified alternate saved. Original kept.',candidates=[]))
        return jsonify(items=items,page=1,totalPages=1,total=len(items))

    @app.get('/api/admin/subtitles/settings')
    def demo_subtitles():return jsonify(fictional=True,languages=['en'],languagesAvailable={'en':'English'},hearing='any',enabled=False,forced=False)

    @app.get('/api/admin/instance')
    def instance_settings():
        from .instance_settings import DEFAULTS
        value=deepcopy(DEFAULTS);value['outboundProxy']['passwordConfigured']=False
        return jsonify(settings=value,release={'version':'fictional-demo','revision':'unknown'},readOnly=True)

    @app.get('/api/version')
    def version():
        from .updates import release_stage
        value=os.environ.get('STORIESONHAND_VERSION','development')
        return jsonify(version=value if re.fullmatch(r'[A-Za-z0-9.+_-]{1,80}',value) else 'development',revision='unknown',stage=release_stage(value),license='/license')

    @app.get('/api/updates')
    def updates():
        from .updates import ReleaseUpdates
        manager=ReleaseUpdates({'disable_background':True});manager.manifest=manager.local
        return jsonify({**manager.snapshot(),'readOnly':True})

    @app.get('/api/admin/diagnostics')
    def diagnostics():return jsonify(redacted=True,fictional=True,counts={'requests':3,'jobs':0,'issues':0,'notices':0},jobStates={},packages={},release={'version':'fictional-demo'})

    @app.get('/api/admin/problems')
    def problems():
        from .diagnostics import PROBLEMS,COMPONENTS,CODES
        rows=[]
        for index,(code,component,action) in enumerate([('service.failed','sabnzbd','Test a connection'),('import.failed','engine','Import a completed download')]):
            level,area,title,impact,next_step=PROBLEMS[code]
            rows.append({'code':CODES[code],'reference':'SOH-'+str(index+1).zfill(16),'severity':level,'component':component,'area':COMPONENTS[component],'action':action,'title':title,'impact':impact,'nextStep':next_step,'firstAt':'2026-01-15T15:00:00Z','lastAt':'2026-01-15T16:00:00Z','occurrences':index+2,'reviewed':False,'details':{'errorType':'ServiceError','locations':[],'jobId':31 if index else None}})
        status=request.args.get('status','open');level=request.args.get('level','all');component=request.args.get('component','all');query=request.args.get('q','').casefold()
        rows=[row for row in rows if status!='reviewed' and (level=='all' or row['severity']==level) and (component=='all' or row['component']==component) and (not query or query in json.dumps(row).casefold())]
        return jsonify(appVersion="Fictional demo",items=rows,total=len(rows),page=1,totalPages=1,perPage=20,open=2,reviewed=0,components=COMPONENTS,retentionDays=30,limit=2000,redacted=True,fictional=True,readOnly=True)

    @app.get('/api/admin/privileges')
    def privileges():
        from storiesonhand_core.privileges import CAPABILITIES
        return jsonify(capabilities=CAPABILITIES,users=[{'id':2,'name':'Fictional queue helper','admin':False,
            'capabilities':{key:key in ('requests.view','requests.approve') for key in CAPABILITIES}}])

    @app.get('/api/request-options')
    @app.get('/api/requests/<int:identity>/options')
    def request_options(identity=None):
        found=item(request.args.get('catalogId',type=int) or 1) if identity is None else ITEMS[(identity-1)%len(ITEMS)]
        if not found or found['kind'] not in ('movie','tv','anime'):return jsonify(message='Choose a fictional video title.'),400
        folder=next((f for f in FOLDERS if f['kind']==found['kind']),{})
        return jsonify(automaticFolderId=folder.get('id'),defaultProfileId=1,kind=found['kind'],variants=[{'id':'standard','name':'HD'},{'id':'4k','name':'4K'}],profiles=[{'id':1,'name':'Fictional balanced profile','preferred':1080},{'id':2,'name':'Ultra HD','preferred':2160}],folders=[folder] if folder else [],
                       options={'variant':'standard','profileId':None,'folderId':None} if identity else None,canConfigure=True,readOnly=True)

    @app.get('/api/admin/activity/history/28/seed-status')
    def demo_seed_status():
        return jsonify(message="Demo. Stalled in qBittorrent. Its timer can lag. Cleanup waits for a stopped transfer.")

    @app.get('/api/admin/activity/history/29/seed-review')
    def demo_seed_review():
        return jsonify(status="present",readOnly=True)

    @app.get('/api/admin/activity/history')
    def video_job_history():
        import sqlite3
        from contextlib import closing
        from storiesonhand_core.job_history import history, install
        with closing(sqlite3.connect(':memory:')) as db:
            db.row_factory=sqlite3.Row
            db.executescript('''
                CREATE TABLE catalog(id INTEGER PRIMARY KEY,title TEXT,kind TEXT);
                INSERT INTO catalog VALUES(1,'The Last Lighthouse','tv');
                CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id,unit_key,
                    state,progress,updated,detached DEFAULT 0,selected_release,client_id,message,unit DEFAULT '{}');
            ''')
            install(db)
            for job, state, percent in [(28,'available',100),(29,'available',100),(30,'downloading',62),(31,'blocked',100),(32,'blocked',48)]:
                db.execute("INSERT INTO acquisition_job(id,catalog_id,unit_key,state,progress) VALUES(?,1,?,'queued',?)",
                           (job,'s01e0'+str(job-27),percent))
                steps=['searching','submitting','downloading']
                if job==32:
                    steps.append('blocked')
                elif state!='downloading':
                    steps.extend(['downloaded','importing',state])
                for step in steps:
                    db.execute('UPDATE acquisition_job SET state=?,selected_release=? WHERE id=?',
                               (step,None if step=='searching' else 1,job))
                db.execute("UPDATE video_job_event SET occurred=strftime('%Y-%m-%dT%H:%M:%SZ','2026-01-15 15:00:00',id||' minutes')")
                db.execute('UPDATE acquisition_job SET updated=(SELECT max(occurred) FROM video_job_event WHERE job_id=?) WHERE id=?',(job,job))
            db.execute("UPDATE acquisition_job SET unit=?,client_id='qbittorrent:gather-28-1' WHERE id=28",
                       ('{"_managedSeed":{"minutes":43200,"release":1,"hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}',))
            db.execute("UPDATE acquisition_job SET unit=?,client_id='qbittorrent:gather-29-1' WHERE id=29",
                       ('{"_managedSeed":{"cleanupAttempt":1,"minutes":43200,"release":1}}',))
            from storiesonhand_core.client_observation import MISSING
            db.execute("UPDATE acquisition_job SET message=?,client_id='sabnzbd:sample' WHERE id=32",(MISSING,))
            try:
                return jsonify(history(db,request.args))
            except ValueError:
                return jsonify(error='Invalid filter'),400

    @app.get('/api/admin/activity')
    def activity():
        row={'catalog_id':1,'title':'The Last Lighthouse','kind':'tv','total':12,'ready':2,'active':1,'waiting':8,'attention':1,'monitoring':True,'state':'attention','updated':'2026-01-15T16:00:00Z'}
        rows=[row] if request.args.get('status','current') in ('current','active','attention','waiting','all') and request.args.get('kind','') in ('','tv') and request.args.get('q','').casefold() in row['title'].casefold() else []
        return jsonify(downloadsEnabled=False,states=[{'state':'waiting','count':8},{'state':'available','count':2},{'state':'downloading','count':1},{'state':'blocked','count':1}],
          jobGroups={'items':rows,'page':1,'pages':1,'total':len(rows),'pageSize':10},cacheEntries=0,recentActions=[])

    @app.get('/api/admin/activity/<int:catalog_id>')
    def activity_detail(catalog_id):
        sample=[
            {'id':31,'label':'S01E04','state':'blocked','percent':100,'client':'SABnzbd',
             'message':'The location of the completed download needs a review. Existing files were kept.'},
            {'id':30,'label':'S01E03','state':'downloading','percent':62,'client':'qBittorrent',
             'message':'Downloading in qBittorrent','secondsLeft':184},
            {'id':29,'label':'S01E02','state':'available','percent':100,'message':'Ready in your library'},
            {'id':28,'label':'S01E01','state':'available','percent':100,'message':'Ready in your library'},
            *[{'id':32+n,'label':f'S01E{5+n:02}','state':'waiting','percent':0,'message':'Waiting for a release'} for n in range(8)],
        ] if catalog_id==1 else []
        return jsonify(items=sample,page=1,pages=1,total=len(sample))

    @app.get('/api/admin/profiles')
    def profiles():
        definitions=[{'preferredResolution':2160,'targetSizeGB':[18,20]},
                     {'preferredResolution':720,'allowedResolutions':[480,720,1080],'videoPolicy':{'seasonPacks':True}},
                     {'preferredResolution':720,'allowedResolutions':[480,720,1080],'videoPolicy':{'seasonPacks':True}},
                     {'preferredResolution':1080,'allowedResolutions':[720,1080],'videoPolicy':{'seasonPacks':True}},
                     {'preferredResolution':2160,'allowedResolutions':[2160]}]
        rows=[{'id':n,'name':name,'description':desc,'mediaTypes':kinds,'definition':definitions[n-1]} for n,name,desc,kinds in
              [(1,'4K Balanced','Fictional example movie profile.',['movie']),(2,'720p Balanced','Fictional example television profile.',['tv']),(3,'Anime','Fictional example anime profile.',['anime']),
               (4,'1080p Balanced','HD series with 720p fallback.',['tv','anime']),(5,'4K UHD (2160p only)','4K series only.',['tv','anime'])]]
        return jsonify(defaults={'movie':1,'tv':2,'anime':3},folders=FOLDERS,downloadsEnabled=False,readOnly=True,fictional=True,
            profiles=rows)

    @app.get('/api/admin/guides')
    def guides():
        rows=[]
        for application,name,qualities,minutes,minimum,maximum in [
                ('radarr','Fictional HD movie guide',['WEBDL-1080p','Bluray-1080p'],120,4,8),
                ('sonarr','Fictional TV and anime guide',['WEBDL-720p','WEBDL-1080p'],45,.5,2)]:
            rows.append({'path':'demo/guides/'+application+'/fictional.json','application':application,'name':name,
                'description':'Fictional compatibility review. Imports and changes are disabled.',
                'exampleIssues':['Example resolution · Condition 1 · This resolution condition is not supported.',
                                 'No explicit default score for Example source'],
                'qualities':qualities,'cutoff':qualities[0],'formatCount':2,'available':False,'ready':False,
                'sizeEstimate':{'items':[{'label':'Example movie' if application=='radarr' else 'Example episode','minutes':minutes,'minimumGB':minimum,'maximumGB':maximum}],
                    'note':'Illustrative fictional sizes; actual releases vary.'}})
        return jsonify(revision='fictional-demo',updates={'interval':7},snapshotDate='2026-01-15',profiles=rows,readOnly=True,fictional=True)

    @app.get('/api/admin/library/inventory')
    def inventory():return jsonify(items=[],running=False)

    @app.get('/api/admin/library/mappings')
    def library_mappings():return jsonify(enabled=True,primaryServer='auto',intervalSeconds=600,pathMappings={},approvedRoots=['/library','/existing'])

    @app.get('/api/admin/library/setup')
    def library_setup():
        from .library_setup import CATEGORY_NAMES
        return jsonify(mode='isolated',roots=[{'path':'/library','available':True,'writable':True,'library':True}],writeRoots=[],categories=CATEGORY_NAMES,readOnly=True,
            moveFolders=[{'id':1,'name':'Movies','kind':'movie','path':'/library/Movies'},{'id':2,'name':'Films','kind':'movie','path':'/library/Films'}])

    @app.get('/api/admin/library/bulk-import/sample/1/choices')
    def fictional_matches():
        matches=request.args.get('q','').strip().casefold() in 'fictional film'
        return jsonify(items=[dict(jobId=1,title='Fictional Film',kind='movie',unit='')] if matches else [],hasMore=False)

    @app.get('/api/admin/library/organize')
    def organize_titles():
        query=request.args.get('q','').strip().casefold()
        return jsonify(items=[dict(id=i['catalogId'],title=i['title'],kind=i['kind'],year=i['year'],
                                   provider='demo',providerId=i['catalogId'])
                              for i in ITEMS if query and query in i['title'].casefold()][:20],
                       folders=FOLDERS,more=False)

    @app.get('/api/admin/video-repair')
    def fictional_repair():
        q=request.args.get('q','').strip().casefold()
        return jsonify(items=[dict(id=1,title='The Last Lighthouse',year=2025,kind='tv',provider='tmdb',providerId='4242')]
                       if q and q in 'the last lighthouse' else [],more=False)

    @app.get('/api/admin/library/duplicates')
    def library_duplicates():
        return jsonify(groups=[{'provider':'tmdb','providerId':'4242','kind':'movie','pathCount':2,'paths':[
            {'path':'/library/Movies/Fictional Film Extended 1080p.mkv','title':'Fictional Film','kind':'movie','edition':'Extended Edition','quality':'1080p'},
            {'path':'/library/Movies/Fictional Film Theatrical 2160p.mkv','title':'Fictional Film','kind':'movie','edition':'Theatrical','quality':'2160p'}
        ]}],total=1,limit=50,offset=0,hasMore=False,readOnly=True,deletedFiles=0,
            message='This report only lists paths. It does not delete, merge or rename files.')

    @app.get('/api/admin/settings/overview')
    def settings_overview():return jsonify(libraryImports=False,configuredServices=0,retentionDays=7)

    @app.get('/api/admin/setup')
    def setup_guide():
        from .connections import CONNECTIONS
        return jsonify(step=0,required=False,completed=True,downloadsEnabled=False,folders=[],readOnly=True,visibleKinds=list(KINDS),
                       connections=[{'id':key,'name':value[0],'configured':False,'fields':{},'credentialField':value[2],'credentialConfigured':False} for key,value in CONNECTIONS.items()])

    @app.get('/api/admin/library/video-policy')
    def video_policy():return jsonify(replaceUpgrades=False,hardlinkImports=False)

    @app.get('/api/admin/catalog/<int:identity>/managed-copy-requests')
    def managed_copy_requests(identity):return jsonify(requests=[])

    @app.get('/api/admin/migration/seerr')
    def demo_seerr():
        return jsonify(items=[dict(planId='example',status='completed',progress=100,
            result=dict(message='Example history only. Imports are disabled in the demo.'))],readOnly=True,
            examplePreview=dict(blocklist=1,tagReview=dict(configured=True,matches=dict(total=2,
                sample=[dict(kind='movie',tmdbId='900000001'),dict(kind='tv',tmdbId='900000002')])),matchedRequests=8,unmatchedRequests=0,accounts=[
                dict(sourceId=24,sourceName='Fictional queue helper',targetName='Fictional queue helper',matched=True,
                     helperReview=dict(targetId=2,suggestions=['requests.view','requests.approve','requests.manage']),
                     requests=8,watchlist=2,breakdown=dict(movies=5,series=3,other=0,uhd=2),
                     videoPolicy=dict(modes={kind:{'standard':'review','4k':'review'} for kind in ('movie','series')},
                                      quotas=dict(movie=dict(limit=4,days=7,sourceUsed=3,expiringUnits=2,
                                                             nextExpiry=int(time.time())+86400,
                                                             laterExpirations=[dict(at=int(time.time())+259200,units=1)],moreExpirations=0),
                                                  series=dict(limit=5,days=7,sourceUsed=5,expiringUnits=3,
                                                              nextExpiry=int(time.time())+345600,
                                                              laterExpirations=[dict(at=int(time.time())+518400,units=2)],moreExpirations=0))))]))

    @app.get('/api/admin/naming')
    def naming():
        from storiesonhand_core.naming import Naming,TOKENS
        from storiesonhand_core.naming import video_presets
        return jsonify(settings=Naming().get(),preview=Naming.preview(),tokens=TOKENS,presets=video_presets(),readOnly=True)

    @app.get('/api/admin/connections')
    @app.get('/api/admin/connections/configuration')
    def connections():return jsonify(items=[],message='No services are connected to this isolated demo.')

    @app.get('/api/admin/users/2/jellyfin-access')
    def demo_jellyfin_access():
        return jsonify(playbackVerified=False,libraryAccess='all',mediaPlayback=True,
                       liveTV=False,downloads=False,readOnly=True)

    @app.get('/api/admin/users/2/privileges')
    def demo_member_privileges():
        directory=privileges().get_json()
        return jsonify(id=2,labels=directory['capabilities'],capabilities=directory['users'][0]['capabilities'],readOnly=True)

    @app.get('/api/admin/users')
    def users():
        def member(identity,name):
            return dict(id=identity,display_name=name,username=name,is_admin=identity==1,disabled=False,
                        accounts=[dict(provider='jellyfin')] if identity==2 else [],can_request=True,contentPolicy={'allowedKinds':list(KINDS)})
        return jsonify(items=[member(1,'Demo Visitor'),member(2,'Fictional queue helper')],
                       suggestions=[],sources=[],syncAvailable=False,syncRunning=False)

    @app.get('/api/issues')
    def sample_issues():
        return jsonify(items=[dict(id=1,catalog_id=3,title=ITEMS[2]['title'],kind='movie',type='subtitles',
                                   body='The captions are two seconds late.',state='open',created_at='2026-12-28T10:00:00Z')],
                       page=1,pages=1,total=1)

    @app.get('/api/issues/1')
    def sample_thread():
        return jsonify(canReply=True,comments=[],readOnly=True)

    @app.get('/api/admin/blocklist')
    def empty():return jsonify(items=[],types={},page=1,pages=1,total=0)

    @app.get('/disclaimer')
    @app.get('/license')
    @app.get('/ai-disclosure')
    def legal():
        from .branding import legal_page
        return legal_page(request.path.lstrip('/'))

    @app.get('/')
    @app.get('/<path:path>')
    def index(path=''):
        if path.startswith(('api/','assets/','brand-assets/')):return jsonify(message='This feature is not available in the read-only demo.'),404
        return app.send_static_file('hub/index.html')

    from .help_pages import register as register_help
    register_help(app)
    return app


app=create_demo()
