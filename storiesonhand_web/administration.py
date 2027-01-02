"""Delegation, private instance preferences and bounded redacted diagnostics."""
import os, platform
from importlib.metadata import version, PackageNotFoundError
from flask import jsonify, request
from storiesonhand_core.library import Principal
from storiesonhand_core.privileges import CAPABILITIES,capabilities,save_many,save as save_privileges


def register(app,config,db,account,authenticated,administrator,instance,catalog):
    @app.get('/api/admin/privileges')
    @administrator
    def privilege_directory():
        users=[]
        for row in db().execute('SELECT id,display_name,is_admin FROM gather_user WHERE disabled=0 AND merged_into IS NULL ORDER BY id LIMIT 10000'):
            users.append({'id':row['id'],'name':row['display_name'],'admin':bool(row['is_admin']),
                          'capabilities':capabilities(db(),Principal(row['id'],is_admin=bool(row['is_admin'])))})
        return jsonify(users=users,capabilities=CAPABILITIES)

    @app.get('/api/admin/users/<int:identity>/privileges')
    @administrator
    def member_privileges(identity):
        conn=db()
        if identity==1 or not conn.execute('SELECT 1 FROM gather_user WHERE id=? AND is_admin=0 AND disabled=0 AND merged_into IS NULL',(identity,)).fetchone():
            return jsonify(message='Choose an active member.'),404
        return jsonify(id=identity,labels=CAPABILITIES,capabilities=capabilities(conn,Principal(identity)))

    @app.post('/api/admin/users/<int:identity>/privileges')
    @administrator
    def delegated_access(identity):
        value=save_privileges(db(),account(),identity,request.get_json(silent=True))
        return jsonify(capabilities=value,message='Delegated access saved. Requester names remain administrator-only.')

    @app.post('/api/admin/privileges/bulk')
    @administrator
    def bulk_delegated_access():
        body=request.get_json(silent=True)
        if not isinstance(body,dict) or set(body)!={'userIds','changes'}:
            raise ValueError('Choose members and permission changes.')
        updates=save_many(db(),account(),body['userIds'],body['changes'])
        return jsonify(members=[{'id':identity,'capabilities':value} for identity,value in updates.items()],
                       message=f'Permissions updated for {len(updates)} members.')

    @app.get('/api/admin/instance')
    @administrator
    def instance_configuration():return jsonify(settings=instance.describe(),release=release())

    @app.post('/api/admin/instance')
    @administrator
    def save_instance():
        with instance.lock,db():
            db().execute('BEGIN IMMEDIATE')
            live=db().execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(account().id,)).fetchone()
            if not live or not live[0] or live[1] or live[2] is not None:raise PermissionError('Only active administrators can change instance settings.')
            value=instance.save(account(),request.get_json(silent=True))
        if hasattr(catalog,'clear_cache'):catalog.clear_cache()
        return jsonify(settings=value,message='Instance preferences saved. New catalog requests use these preferences.')

    def release():
        from .updates import release_stage
        raw=os.environ.get('STORIESONHAND_VERSION','development')
        revision=os.environ.get('STORIESONHAND_REVISION','unknown')
        import re
        return {'version':raw if re.fullmatch(r'[A-Za-z0-9.+_-]{1,80}',raw) else 'development',
                'revision':revision if re.fullmatch(r'[a-fA-F0-9]{7,64}',revision) else 'unknown',
                'stage':release_stage(raw),'source':'/api/source','license':'/license'}

    @app.get('/api/version')
    @authenticated
    def build_version():return jsonify(release())

    @app.get('/api/admin/diagnostics')
    @administrator
    def diagnostics():
        packages={}
        import pyvips
        packages['libvips']='.'.join(str(pyvips.version(i)) for i in range(3))
        for name in ('Flask','requests','cryptography','pyvips','pywebpush'):
            try:packages[name]=version(name)
            except PackageNotFoundError:packages[name]='unavailable'
        connection=db();tables={r[0] for r in connection.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        counts={}
        for table,label in (('request','requests'),('acquisition_job','jobs'),('media_issue','issues'),('notification_event','notices')):
            counts[label]=connection.execute('SELECT count(*) FROM '+table).fetchone()[0] if table in tables else 0
        # Fixed labels only: never expose provider error text, titles, paths, owners,
        # endpoints, account details, environment variables, configuration or logs.
        states={}
        if 'acquisition_job' in tables:
            for label in ('queued','waiting','manual','blocked','uncertain','downloading','importing','available'):
                states[label]=connection.execute('SELECT count(*) FROM acquisition_job WHERE state=? AND detached=0',(label,)).fetchone()[0]
        return jsonify(release=release(),runtime={'python':platform.python_version(),'architecture':platform.machine()},
                       packages=packages,counts=counts,jobStates=states,
                       acquisitionEnabled=bool((connection.execute("SELECT value FROM engine_setting WHERE key='enabled'").fetchone() or ['false'])[0]=='true'),
                       redacted=True,scope='Aggregate counts and build versions. No records, service addresses, credentials or logs.')
