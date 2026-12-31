"""Authenticated inbox and role-separated, write-only delivery settings."""
import json,os
from flask import Blueprint,jsonify,request
from storiesonhand_core.notifications import list_events,mark_read
from storiesonhand_core.community import Community


def register(app,db,account,authenticated,administrator,settings,worker):
    routes=Blueprint('notifications',__name__)

    def result(operation):
        try:return jsonify(operation())
        except ValueError as error:return jsonify(message=str(error)),400

    @routes.get('/api/notifications')
    @authenticated
    def inbox():
        principal=account()
        if request.args.get('scope')=='personal':
            from storiesonhand_core.library import Principal
            principal=Principal(principal.id)
        video_only=os.getenv('STORIESONHAND_VIDEO_ONLY')=='1'
        from storiesonhand_core.content_policy import ContentPolicies
        policies=ContentPolicies(db());policy=policies.get(principal.id);blocked=Community(db()).blocks();cache={}
        def permits(event):
            identity=event['catalog_id']
            if identity is None:return True
            if identity not in cache:
                row=db().execute('SELECT metadata FROM catalog WHERE id=?',(identity,)).fetchone()
                item=json.loads(row[0]) if row else None
                cache[identity]=bool(item and (not video_only or item.get('kind') in ('movie','tv','anime'))
                                     and item.get('ref') not in blocked and policies.permits(policy,item))
            return cache[identity]
        return result(lambda:list_events(db(),principal,int(request.args.get('page',1)),permits))

    @routes.post('/api/notifications/read')
    @authenticated
    def read():
        body=request.get_json();mark_read(db(),account(),body.get('id'))
        return jsonify(ok=True)

    def administration():return request.path.startswith('/api/admin/')

    @routes.get('/api/notification-settings')
    @routes.get('/api/admin/notification-settings')
    @authenticated
    def describe():
        data=settings.describe(account(),administration())
        if not administration():
            row=db().execute('SELECT settings FROM user_preferences WHERE user_id=?',(account().id,)).fetchone()
            if row:
                drafts=json.loads(row[0]).get('seerrEventDrafts')
                if drafts:data['eventDrafts']=drafts
        return jsonify(data)

    @routes.post('/api/notification-settings/channels')
    @routes.post('/api/admin/notification-settings/channels')
    @authenticated
    def save():
        def operation():
            identity=settings.save_channel(account(),request.get_json(),administration());worker.start()
            return {'id':identity,'message':'Notification channel saved.'}
        return result(operation)

    @routes.delete('/api/notification-settings/channels/<identity>')
    @routes.delete('/api/admin/notification-settings/channels/<identity>')
    @authenticated
    def delete(identity):
        settings.delete(account(),identity,administration());return jsonify(ok=True,message='Notification channel removed.')

    @routes.post('/api/notification-settings/channels/<identity>/<action>')
    @routes.post('/api/admin/notification-settings/channels/<identity>/<action>')
    @authenticated
    def channel_action(identity,action):
        def operation():
            if action=='test':message=worker.test(account(),identity,administration())
            elif action=='email-code':message=worker.send_email_code(account(),identity,administration())
            elif action=='email-verify':
                worker.verify_email(account(),identity,request.get_json().get('code'),administration());message='Email address verified. You can now enable this channel.'
            else:return {'message':'Unknown notification action.'}
            return {'message':message}
        return result(operation)

    @routes.post('/api/admin/notification-settings/smtp')
    @administrator
    def smtp():return result(lambda:(settings.save_smtp(account(),request.get_json()) or {'message':'Email server saved.'}))

    @routes.post('/api/admin/notification-settings/servers')
    @administrator
    def server():return result(lambda:{'id':settings.save_server(account(),request.get_json()),'message':'Notification server added.'})

    @routes.delete('/api/admin/notification-settings/servers/<identity>')
    @administrator
    def delete_server(identity):return result(lambda:(settings.delete_server(account(),identity) or {'message':'Notification server removed.'}))

    app.register_blueprint(routes)
