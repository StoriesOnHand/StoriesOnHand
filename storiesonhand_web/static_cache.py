"""Only Vite assets with content hashes can outlive an app update."""
import re

from flask import request


def cache_bundle(response):
    if (request.endpoint == 'static' and response.status_code in (200, 304)
            and re.fullmatch(r'/assets/hub/static/[\w.-]+-[\w-]{8,}\.(js|css)', request.path)):
        response.headers['Cache-Control'] = 'public, max-age=31536000, immutable'
    return response
