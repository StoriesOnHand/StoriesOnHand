"""Authenticated EPUB annotation routes."""
import re

from flask import Blueprint, jsonify, request

from storiesonhand_core.book_annotations import BookAnnotations
from . import book_reader


def register(app, config, inventory, db, account, authenticated, catalog_item):
    routes = Blueprint('reader_annotations', __name__)
    prefix = '/api/catalog/<int:identity>/book/<edition>/annotations'

    @routes.route(prefix, methods=['GET', 'POST'])
    @routes.route(prefix+'/<int:annotation>', methods=['PATCH', 'DELETE'])
    @authenticated
    def annotations(identity, edition, annotation=None):
        item = catalog_item(identity)
        if not re.fullmatch(r'[0-9a-f]{64}', edition):
            return jsonify(message='Book not found.'), 404
        principal = account()
        connection = db()
        location = book_reader.candidates(config, inventory, connection, identity, item, principal).get(edition)
        if location is None:
            return jsonify(message='Book not found.'), 404
        service = BookAnnotations(connection, principal.id, identity, edition)
        if request.method == 'GET':
            return jsonify(items=service.list())
        if request.method == 'POST':
            try:
                with book_reader.open_archive(location, edition) as archive:
                    chapters = len(book_reader.spine(archive))
            except book_reader.READ_ERRORS:
                return jsonify(message='This edition could not be opened.'), 422
            return jsonify(items=service.create(request.json, chapters)), 201
        result = service.change(annotation, request.get_json(silent=True), delete=request.method == 'DELETE')
        if result is None:
            return jsonify(message='Annotation not found.'), 404
        return jsonify(items=result)

    app.register_blueprint(routes)
