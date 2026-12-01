"""Member-safe advanced discovery, credits, offers and episode browser."""
import json
from pathlib import Path
from flask import Blueprint,jsonify,request
from storiesonhand_core.seasons import SeasonRequests,includes
from .video_tools import VideoTools
from storiesonhand_core.languages import LanguagePreferences


def register(app,config,catalog,db,account,authenticated,catalog_item,filter_content,remember,inventory):
    routes=Blueprint('video_tools',__name__);tools=VideoTools(catalog)

    def discovery_preferences():return LanguagePreferences(db()).settings(account().id)

    @routes.get('/api/explore/options')
    @authenticated
    def options():return jsonify(tools.options(request.args.get('kind','movie'),request.args.get('region',discovery_preferences()['discoveryRegion'])))

    @routes.get('/api/explore')
    @authenticated
    def discover():
        args=dict(request.args)
        preferences=discovery_preferences()
        args.setdefault('region',preferences['discoveryRegion'])
        if args.get('kind')!='anime':args.setdefault('language',preferences['discoveryLanguage'])
        result=tools.discover(args);result['items']=remember(filter_content(result['items']));return jsonify(result)

    @routes.get('/api/catalog/<int:identity>/episodes')
    @authenticated
    def episodes(identity):
        item=catalog.details(catalog_item(identity))
        if not filter_content([item]):raise PermissionError()
        result=tools.episodes(item,request.args.get('season'),request.args.get('page',1));season=result['season']
        scopes=SeasonRequests(db());members=[(row['owner_id'],row['variant'],scopes.get(row['id'])) for row in db().execute('SELECT id,owner_id,variant FROM request WHERE catalog_id=?',(identity,))]
        actor=account();result['canMonitor']=bool(actor.can_request or actor.is_admin)
        for episode in result['items']:
            key=f"s{season:02}e{episode['number']:02}";ref=item['ref']+':'+key
            present=any(Path(p).is_file() for record in inventory.index.get(ref,[]) for p in record.get('paths',[]))
            if not present:
                for row in db().execute("SELECT imported FROM acquisition_job WHERE catalog_id=? AND unit_key=? AND state='available' AND detached=0",(identity,key)):
                    encoded=json.loads(row[0] or '{}');engine=config.get('engine',{})
                    root=Path(engine.get('existing_root','/existing') if encoded.get('existing') else engine.get('library_root','/library') if encoded.get('root')=='library' else engine.get('test_library','/testing')).resolve()
                    if any((root/p).resolve().is_relative_to(root) and (root/p).is_file() for p in encoded.get('files',[])):present=True;break
            episode.update(inLibrary=present,requested=any(includes(scope,season,episode['number']) for _,_,scope in members),requestedByYou=any(owner==actor.id and variant=='standard' and includes(scope,season,episode['number']) for owner,variant,scope in members))
        return jsonify(result)

    @routes.get('/api/catalog/<int:identity>/providers')
    @authenticated
    def providers(identity):return jsonify(tools.providers(catalog_item(identity),request.args.get('region',discovery_preferences()['discoveryRegion'])))

    @routes.get('/api/people/<int:identity>')
    @authenticated
    def person(identity):
        result=tools.person(identity,request.args.get('page',1));result['items']=remember(filter_content(result['items']));return jsonify(result)

    app.register_blueprint(routes)
