"""Administrator library mappings, saved in private application data only."""
from contextlib import closing
from pathlib import Path, PurePosixPath, PureWindowsPath
import json

from flask import Blueprint, jsonify, request


class InventoryConfiguration:
    def __init__(self, inventory):
        self.inventory = inventory
        self.config = inventory.config

    @property
    def approved(self):
        options = self.config.get('engine', {})
        return [Path(options.get(name, default)).resolve() for name, default in
            (('library_root', '/library'), ('existing_root', '/existing'))]

    def load(self):
        with closing(self.inventory.connection()) as db:
            db.execute('CREATE TABLE IF NOT EXISTS inventory_configuration(id INTEGER PRIMARY KEY CHECK(id=1),payload TEXT NOT NULL)')
            row = db.execute('SELECT payload FROM inventory_configuration WHERE id=1').fetchone()
        self.inventory.configuration_error = False
        if row:
            try:
                settings = self.validate(json.loads(row[0]), require_existing=False)
                self.config['library_inventory'] = {**self.config.get('library_inventory', {}), **settings}
            except (ValueError, TypeError):
                self.inventory.configuration_error = True
                self.config['library_inventory'] = {**self.config.get('library_inventory', {}), 'enabled': False}

    def target(self, value, require_existing):
        if not isinstance(value, str) or not 1 <= len(value) <= 1000 or any(ord(c)<32 for c in value):
            raise ValueError('Choose an absolute folder inside a mounted library.')
        path = Path(value)
        if not path.is_absolute() or '..' in path.parts:
            raise ValueError('Choose an absolute folder inside a mounted library.')
        path = path.resolve()
        if not any(path.is_relative_to(root) for root in self.approved) or require_existing and not path.is_dir():
            raise ValueError('The folder must exist inside a mounted library. No folders were created.')
        return str(path)

    def validate(self, body, *, require_existing=True):
        keys = {'enabled', 'intervalSeconds', 'pathMappings', 'readingRoots','primaryServer'}
        if not isinstance(body, dict) or set(body) - keys or type(body.get('enabled')) is not bool:
            raise ValueError('Choose valid library matching settings.')
        interval = body.get('intervalSeconds', 600)
        if type(interval) is not int or not 300 <= interval <= 86400:
            raise ValueError('Choose a refresh interval between 5 minutes and 24 hours.')
        primary=body.get('primaryServer','auto')
        if primary not in ('auto','all','plex','emby','jellyfin'):
            raise ValueError('Choose an automatic, individual or combined library source.')
        mappings = body.get('pathMappings', {})
        if not isinstance(mappings, dict) or set(mappings) - {'plex','emby','jellyfin','audiobookshelf'}:
            raise ValueError('Choose a supported media server for each mapping.')
        validated = {}
        for provider, pairs in mappings.items():
            if not isinstance(pairs, list) or len(pairs)>30:
                raise ValueError('Use no more than 30 folder mappings for each server.')
            validated[provider] = {}
            for pair in pairs:
                if not isinstance(pair, dict) or set(pair) != {'serverPath','localPath'}:
                    raise ValueError('Each mapping needs a server folder and a mounted local folder.')
                source = pair['serverPath']
                if not isinstance(source, str) or not 1<=len(source)<=1000 or any(ord(c)<32 for c in source) or '://' in source:
                    raise ValueError('Use an absolute server folder without a URL or credentials.')
                flavor = PureWindowsPath if PureWindowsPath(source).is_absolute() and not source.startswith('/') else PurePosixPath
                path = flavor(source)
                if not path.is_absolute() or '..' in path.parts or '?' in source or '#' in source or str(path) in validated[provider]:
                    raise ValueError('Use distinct absolute server folders without parent traversal.')
                validated[provider][str(path)] = self.target(pair['localPath'], require_existing)
            if not validated[provider]:validated.pop(provider)
        reading = body.get('readingRoots', [])
        if not isinstance(reading, list) or len(reading)>30:
            raise ValueError('Use no more than 30 reading folders.')
        roots = []
        for entry in reading:
            if not isinstance(entry, dict) or set(entry) != {'kind','path'} or entry['kind'] not in ('book','audiobook','manga','manhwa','comic','webtoon'):
                raise ValueError('Choose a reading category and mounted folder.')
            value = {'kind':entry['kind'], 'path':self.target(entry['path'], require_existing)}
            if not any(Path(value['path']).is_relative_to(root) for root in self.approved):
                raise ValueError('Reading folders must be inside a mounted library or existing-media parent.')
            if value not in roots:roots.append(value)
        return {'enabled':body['enabled'], 'interval_seconds':interval, 'primary_source':primary,'path_mappings':validated, 'reading_roots':roots}

    def describe(self):
        settings = self.config.get('library_inventory', {})
        return {'enabled':bool(settings.get('enabled')), 'intervalSeconds':settings.get('interval_seconds',600),
            'primaryServer':settings.get('primary_source','auto'),
            'pathMappings':{provider:[{'serverPath':source,'localPath':target} for source,target in pairs.items()]
                for provider,pairs in settings.get('path_mappings',{}).items() if provider in ('plex','emby','jellyfin','audiobookshelf')},
            'readingRoots':settings.get('reading_roots',[]), 'approvedRoots':[str(root) for root in self.approved],
            'configurationNeedsReview':bool(getattr(self.inventory,'configuration_error',False))}

    def save(self, body, *, actor_id=None):
        value = self.validate(body)
        if not self.inventory.lock.acquire(blocking=False):
            raise ValueError('A library refresh is running. Save these mappings after it finishes.')
        try:
            # Persist the API representation so load reuses the exact validator.
            previous = self.config.get('library_inventory', {})
            with closing(self.inventory.connection()) as db, db:
                db.execute('BEGIN IMMEDIATE')
                if actor_id is not None:
                    actor=db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(actor_id,)).fetchone()
                    if not actor or not actor[0] or actor[1] or actor[2]:raise PermissionError('Administrator access changed before the mappings were saved.')
                tasks=db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='video_operation'").fetchone()
                if tasks and db.execute("SELECT 1 FROM video_operation WHERE state IN ('queued','running')").fetchone():
                    raise ValueError('Wait for the current library file operation before changing folder mappings.')
                db.execute('INSERT INTO inventory_configuration VALUES(1,?) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload', (json.dumps(body),))
                for provider in ('plex','emby','jellyfin','audiobookshelf'):
                    if previous.get('path_mappings',{}).get(provider) != value['path_mappings'].get(provider):
                        db.execute('DELETE FROM inventory_item WHERE source=?',(provider,))
                        db.execute('DELETE FROM inventory_status WHERE source=?',(provider,))
                if previous.get('reading_roots',[]) != value['reading_roots']:
                    db.execute("DELETE FROM inventory_item WHERE source='reading'")
                    db.execute("DELETE FROM inventory_status WHERE source='reading'")
            self.config['library_inventory'] = {**self.config.get('library_inventory',{}), **value}
            self.inventory.configuration_error = False
            self.inventory.reload()
        finally:self.inventory.lock.release()
        if value['enabled']:
            self.inventory.start()
            self.inventory.trigger.set()
        return self.describe()


def register(app, config, inventory, db, account, administrator):
    routes = Blueprint('inventory_configuration', __name__)
    @routes.get('/api/admin/library/mappings')
    @administrator
    def settings():return jsonify(**InventoryConfiguration(inventory).describe())
    @routes.post('/api/admin/library/mappings')
    @administrator
    def save():
        result = InventoryConfiguration(inventory).save(request.get_json(),actor_id=account().id)
        return jsonify(**result, message='Library mappings saved. Existing files are unchanged.')
    app.register_blueprint(routes)
