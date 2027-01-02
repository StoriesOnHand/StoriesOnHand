"""Only Vite assets with content hashes can outlive an app update."""
import re

from flask import request, send_from_directory
from werkzeug.exceptions import NotFound


_BUNDLE = re.compile(r'hub/static/[\w.-]+-[\w-]{8,}\.(js|css)')


def install_bundles(app):
    # Serve only precompressed public build outputs. Never compress private responses.
    original = app.view_functions['static']

    def serve(filename):
        if not _BUNDLE.fullmatch(filename):
            return original(filename=filename)
        if ('Range' not in request.headers and
                request.accept_encodings.best_match(['gzip', 'identity']) == 'gzip'):
            try:
                response = send_from_directory(
                    app.static_folder, filename + '.gz',
                    mimetype='text/css' if filename.endswith('.css') else 'text/javascript')
            except NotFound:
                pass  # Local builds may only have the original file.
            else:
                response.headers['Content-Encoding'] = 'gzip'
                response.vary.add('Accept-Encoding')
                return response
        response = original(filename=filename)
        response.vary.add('Accept-Encoding')
        return response

    app.view_functions['static'] = serve


def cache_bundle(response):
    if (request.endpoint == 'static' and response.status_code in (200, 304)
            and _BUNDLE.fullmatch(request.path.removeprefix('/assets/'))):
        response.headers['Cache-Control'] = 'public, max-age=31536000, immutable'
    return response
