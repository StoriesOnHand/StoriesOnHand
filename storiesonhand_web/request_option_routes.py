"""Owner/delegated request preferences, using native engine option identities."""
from flask import jsonify,request
from storiesonhand_core.request_options import RequestOptions
from storiesonhand_core.privileges import allows


def register(app,db,account,authenticated,catalog_item,engine):
    def visible(options,catalog_id,request_id=None):
        actor=account();live=db().execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(actor.id,)).fetchone()
        administrator=bool(live and live[0] and not live[1] and live[2] is None)
        choices=options.choices(catalog_id)
        if not administrator:choices={key:value for key,value in choices.items() if key=='variants'}
        if request_id is not None:
            saved=options.get(request_id)
            choices['options']=saved if administrator else {'variant':saved['variant'],'advancedConfigured':bool(saved['profileId'] is not None or saved['folderId'] is not None or saved.get('edition','any')!='any')}
        choices['canConfigure']=administrator
        return choices
    def authorized(identity):
        row=db().execute('SELECT * FROM request WHERE id=?',(identity,)).fetchone()
        if not row:raise ValueError('Choose an existing request.')
        actor=account()
        if row['owner_id']!=actor.id and not allows(db(),actor,'requests.manage'):raise PermissionError('This request belongs to another account.')
        catalog_item(row['catalog_id'])
        return row

    @app.get('/api/request-options')
    @authenticated
    def request_choices():
        identity=request.args.get('catalogId',type=int)
        if not identity:raise ValueError('Choose a video title.')
        item=catalog_item(identity)
        choices=visible(RequestOptions(db()),identity)
        if choices['canConfigure']:
            from storiesonhand_core.profiles import Profiles,library_folder
            profiles=Profiles(db())
            folder=library_folder(db(),item)
            default=profiles.defaults().get(item['kind'])
            choices['automaticFolderId']=folder['id'] if folder else None
            choices['defaultProfileId']=default
            effective={row['id']:row['effectiveProfileId'] for row in profiles.folders()}
            for entry in choices['folders']:
                entry['profileId']=effective.get(entry['id'])
            definitions={row['id']:row['definition'] for row in profiles.all()}
            for entry in choices['profiles']:
                definition=definitions[entry['id']]
                entry['resolutions']=definition.get('allowedResolutions',[])
                entry['preferred']=definition.get('preferredResolution')
        return jsonify(kind=item['kind'],**choices)

    @app.get('/api/requests/<int:identity>/options')
    @authenticated
    def request_options(identity):
        row=authorized(identity);options=RequestOptions(db())
        return jsonify(visible(options,row['catalog_id'],identity))

    @app.post('/api/requests/<int:identity>/options')
    @authenticated
    def save_request_options(identity):
        with engine.lock:
            row=authorized(identity)
            live=db().execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(account().id,)).fetchone()
            if not live or not live[0] or live[1] or live[2] is not None:raise PermissionError('Only administrators can edit request profiles or destinations.')
            RequestOptions(db()).save(account(),identity,request.get_json(silent=True))
            engine.hold_saved_request(db(),identity)
        # Saving preferences detaches obsolete queued jobs; explicit Start or
        # version selection is required before acquisition resumes.
        return jsonify(**visible(RequestOptions(db()),row['catalog_id'],identity),message='Request options saved. Start the request when ready; active and existing files are kept.')
