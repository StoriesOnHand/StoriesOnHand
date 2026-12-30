"""Administrator-only, credential-free FlareSolverr readiness checks."""
import json
import re
from urllib.parse import urlsplit

from flask import jsonify, request
import requests

from .addresses import valid_url


def probe(address):
    with requests.Session() as session:
        session.trust_env = False
        with session.get(address+'/', timeout=(3,5), allow_redirects=False, stream=True) as response:
            if response.status_code!=200:
                raise ValueError()
            body=bytearray()
            for part in response.iter_content(4096):
                body.extend(part)
                if len(body)>16384:
                    raise ValueError()
            status=json.loads(body)
    if not isinstance(status,dict) or status.get('msg')!='FlareSolverr is ready!':
        raise ValueError()
    version=status.get('version')
    if not isinstance(version,str) or not re.fullmatch(r'v?[0-9]+(?:\.[0-9]+){1,3}(?:[-+][a-zA-Z0-9.-]{1,30})?',version):
        raise ValueError()
    return version


def register(app,db,administrator):
    key='flaresolverr-address'
    path='/api/admin/flaresolverr'

    @app.get(path)
    @administrator
    def flaresolverr_address():
        saved=db().execute('SELECT value FROM engine_setting WHERE key=?',(key,)).fetchone()
        return jsonify(address=saved[0] if saved else '')

    @app.post(path)
    @administrator
    def flaresolverr_check():
        body=request.get_json(silent=True)
        if not isinstance(body,dict):
            return jsonify(message='Check the connection settings.'),400
        if body=={'action':'remove'}:
            with db():
                db().execute('DELETE FROM engine_setting WHERE key=?',(key,))
            return jsonify(ok=True,message='Connection removed.')
        if set(body)!={'action','address'} or body['action'] not in ('test','save'):
            return jsonify(message='Choose Test or Save.'),400
        try:
            address=valid_url(body['address'])
            parsed=urlsplit(address)
            if parsed.path or not parsed.hostname or any(c in address for c in ('@','\\','?','#','%')):
                raise ValueError()
        except ValueError:
            return jsonify(message='Enter the base address only, without credentials or a path.'),400
        try:
            version=probe(address)
        except (requests.RequestException,ValueError,RecursionError):
            return jsonify(message='Could not confirm FlareSolverr readiness. Check the service address and network. Saved settings were kept.'),400
        if body['action']=='save':
            with db():
                db().execute('INSERT INTO engine_setting(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value',(key,address))
        return jsonify(ok=True,version=version,address=address,message='Connection saved.' if body['action']=='save' else 'Service ready.')
