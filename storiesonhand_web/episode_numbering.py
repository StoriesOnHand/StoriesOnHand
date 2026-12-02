"""Admin-reviewed episode numbering. Stored and delivered files stay canonical."""
import json,re,math
from flask import Blueprint,jsonify,request
from storiesonhand_core.episode_numbering import initialize,revision,save
from storiesonhand_core.content_policy import ContentPolicies
from .subtitles import administrator
from .video_tools import VideoTools,integer
from .catalog import plain


def proposal(group,canonical):
    groups=group.get('groups');kind=group.get('type')
    if type(kind) is not int or kind not in range(1,8) or not isinstance(groups,list) or not 1<=len(groups)<=100 or any(not isinstance(row,dict) for row in groups):raise ValueError('This episode group cannot be mapped safely.')
    if kind==2 and len(groups)!=1:raise ValueError('Absolute ordering must be a single unambiguous group.')
    orders=[row.get('order') for row in groups]
    if any(type(value) is not int for value in orders) or set(orders)!=set(range(len(groups))):raise ValueError('This group has missing or ambiguous season positions. Use reviewed manual numbers.')
    found={};seen=set();visited=0
    for entry in groups:
        episodes=entry.get('episodes')
        if not isinstance(episodes,list) or not episodes or any(not isinstance(row,dict) for row in episodes):raise ValueError('This group has no verified episode order.')
        numbers=[row.get('order') for row in episodes]
        if any(type(value) is not int for value in numbers) or set(numbers)!=set(range(len(episodes))):raise ValueError('This group has missing or ambiguous episode positions.')
        for row in episodes:
            visited+=1
            if visited>10000:raise ValueError('This episode group exceeds the mapping work limit.')
            identity=row.get('id')
            if type(identity) is not int or identity<1 or identity in seen:raise ValueError('This group repeats or omits canonical episode identities.')
            seen.add(identity)
            found[identity]={'sceneSeason':None if kind==2 else entry['order']+1,'sceneEpisode':None if kind==2 else row['order']+1,'absolute':row['order']+1 if kind==2 else None}
    return {episode:found[identity] for episode,identity in canonical.items() if identity in found}


def register(app,engine,catalog,db,account,admin,catalog_item):
    routes=Blueprint('episode_numbering',__name__);tools=VideoTools(catalog)

    def local_guard(identity,item):
        administrator(db(),account())
        stored=db().execute('SELECT metadata FROM catalog WHERE id=?',(identity,)).fetchone()
        current=json.loads(stored[0]) if stored else None
        if not current or (current.get('provider'),current.get('providerId'),current.get('kind'))!=(item.get('provider'),item.get('providerId'),item.get('kind')):raise ValueError('The catalog identity changed. Reload before saving.')
        policies=ContentPolicies(db());policy=policies.get(account().id)
        if not policies.permits(policy,item) or not policies.categories_allowed(policy,current):raise PermissionError()
        if db().execute('SELECT 1 FROM blocked_title WHERE ref=?',(current.get('ref'),)).fetchone():raise PermissionError()

    def page(identity):
        item=catalog.details(catalog_item(identity))
        if item.get('provider')!='tmdb' or item.get('kind') not in ('tv','anime'):raise ValueError('Choose a catalog television series.')
        listed=[row['number'] for row in item.get('seasonList',[])]
        default=next((number for number in listed if number>0),listed[0] if listed else 1)
        season=integer(request.args.get('season',default),'season',0,1000)
        if season not in {row['number'] for row in item.get('seasonList',[])}:raise ValueError('Choose a listed canonical season.')
        number=integer(request.args.get('page',1),'episode page',1,500)
        data=tools.cached(('numbering-season',item['providerId'],season),lambda:catalog.tmdb(f"tv/{item['providerId']}/season/{season}"))
        if data.get('season_number')!=season:raise ValueError('The canonical season changed. Reload it.')
        canonical={row['episode_number']:row['id'] for row in data.get('episodes',[])[:10000] if type(row.get('episode_number')) is int and 1<=row['episode_number']<=10000 and type(row.get('id')) is int and row['id']>0 and row.get('season_number')==season}
        rows=[{'number':row['episode_number'],'season':season,'name':plain(row.get('name')),'airDate':row.get('air_date')} for row in data.get('episodes',[])[:10000] if row.get('episode_number') in canonical]
        if len(rows)!=len(canonical) or len(set(canonical.values()))!=len(canonical):raise ValueError('The canonical season contains ambiguous episode identities.')
        rows.sort(key=lambda row:row['number']);pages=max(1,math.ceil(len(rows)/20));number=min(number,pages)
        result={'items':rows[(number-1)*20:number*20],'page':number,'totalPages':pages,'total':len(rows),'hasMore':number<pages,'season':season}
        return item,season,result,canonical,{row['number']:row['airDate'] for row in rows}

    @routes.get('/api/admin/catalog/<int:identity>/numbering')
    @admin
    def numbering(identity):
        item,season,result,canonical,dates=page(identity)
        stored={e:json.loads(payload) for e,payload in db().execute('SELECT episode,payload FROM episode_numbering WHERE catalog_id=? AND season=?',(identity,season))}
        for row in result['items']:
            mapping=stored.get(row['number'],{});row.update(mapping=mapping if mapping.get('canonicalId')==canonical.get(row['number']) else {},canMap=row['number'] in canonical)
        local_guard(identity,item)
        return jsonify(**result,revision=revision(db(),identity),title=item['title'],canonicalProvider='TMDB',seasons=[{'number':s['number'],'name':s['name']} for s in item.get('seasonList',[])])

    @routes.get('/api/admin/catalog/<int:identity>/numbering/groups')
    @admin
    def numbering_groups(identity):
        item=catalog_item(identity)
        if item.get('provider')!='tmdb' or item.get('kind') not in ('tv','anime'):raise ValueError('Choose a catalog television series.')
        data=tools.cached(('numbering-groups',item['providerId']),lambda:catalog.tmdb(f"tv/{item['providerId']}/episode_groups"))
        rows=[{'id':row['id'],'name':plain(row.get('name')),'type':row.get('type')} for row in data.get('results',[])[:100] if isinstance(row.get('id'),str) and re.fullmatch(r'[A-Za-z0-9_-]{1,80}',row['id'])]
        local_guard(identity,item)
        return jsonify(items=rows)

    @routes.post('/api/admin/catalog/<int:identity>/numbering/preview')
    @admin
    def numbering_preview(identity):
        item,season,result,canonical,dates=page(identity);body=request.get_json(silent=True)
        if not isinstance(body,dict) or set(body)!={'groupId'} or not isinstance(body['groupId'],str) or not re.fullmatch(r'[A-Za-z0-9_-]{1,80}',body['groupId']):raise ValueError('Choose a listed episode group.')
        listing=tools.cached(('numbering-groups',item['providerId']),lambda:catalog.tmdb(f"tv/{item['providerId']}/episode_groups"))
        if body['groupId'] not in {row.get('id') for row in listing.get('results',[])[:100]}:raise ValueError('This group does not belong to this series.')
        group=tools.cached(('numbering-group',body['groupId']),lambda:catalog.tmdb('tv/episode_group/'+body['groupId']))
        if group.get('id')!=body['groupId']:raise ValueError('The episode group identity changed.')
        proposed=proposal(group,canonical);visible={row['number'] for row in result['items']}
        local_guard(identity,item)
        return jsonify(items=[dict(episode=number,**value) for number,value in proposed.items() if number in visible],message='Review these proposed numbers, then save this page to apply them. Existing files stay canonical.')

    @routes.post('/api/admin/catalog/<int:identity>/numbering')
    @admin
    def numbering_save(identity):
        item,season,result,canonical,dates=page(identity);body=request.get_json(silent=True)
        if not isinstance(body,dict) or set(body)!={'revision','mappings'} or not isinstance(body['revision'],str):raise ValueError('Check the numbering preview.')
        with engine.lock,db():
            db().execute('BEGIN IMMEDIATE');local_guard(identity,item)
            if db().execute("""SELECT 1 FROM acquisition_job WHERE catalog_id=? AND detached=0 AND
                (state IN ('searching','expanding','submitting','uncertain','downloading','importing') OR
                (state='manual' AND message IN ('Manual import in progress','Reviewed staging import in progress'))) LIMIT 1""",(identity,)).fetchone():raise ValueError('Pause or finish active work for this title before changing episode numbering.')
            stamp=save(db(),identity,season,body['mappings'],canonical,body['revision'],dates=dates)
        engine.wake.set()
        return jsonify(ok=True,revision=stamp,message='Episode numbering saved. Canonical folders, existing media and request history were kept. Refresh cached versions before choosing a release.')

    app.register_blueprint(routes)
