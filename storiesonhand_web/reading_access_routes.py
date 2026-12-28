"""Administrator routes for shared reading grants. File checks live in ReadingAccess."""
from flask import Blueprint, jsonify, request

from storiesonhand_core.reading_access import ReadingAccess


def register(app, db, account, administrator):
    routes = Blueprint('reading_access', __name__)

    def access():
        return ReadingAccess(db())

    def body(*keys):
        payload = request.get_json(silent=True)
        if not isinstance(payload, dict) or set(payload) != set(keys):
            raise ValueError('Check the reading access fields.')
        return payload

    @routes.get('/api/admin/reading-access')
    @administrator
    def reading_access_overview():
        return jsonify(access().overview(account()))

    @routes.post('/api/admin/reading-access/grants')
    @administrator
    def grant_reading_folder():
        try:
            payload = body('userId', 'folderId')
            return jsonify(access().grant_folder(account(), payload['userId'], payload['folderId'])), 201
        except ValueError as error:
            return jsonify(message=str(error)), 400

    @routes.delete('/api/admin/reading-access/grants/<int:grant_id>')
    @administrator
    def revoke_reading_folder(grant_id):
        try:
            return jsonify(access().revoke_folder(account(), grant_id))
        except ValueError as error:
            return jsonify(message=str(error)), 400

    @routes.post('/api/admin/reading-access/exceptions')
    @administrator
    def save_reading_exception():
        try:
            payload = body('userId', 'catalogId', 'effect')
            return jsonify(access().save_exception(
                account(), payload['userId'], payload['catalogId'], payload['effect']))
        except ValueError as error:
            return jsonify(message=str(error)), 400

    @routes.delete('/api/admin/reading-access/exceptions/<int:exception_id>')
    @administrator
    def revoke_reading_exception(exception_id):
        try:
            return jsonify(access().revoke_exception(account(), exception_id))
        except ValueError as error:
            return jsonify(message=str(error)), 400

    app.register_blueprint(routes)
