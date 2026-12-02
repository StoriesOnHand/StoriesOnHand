"""Bounded, read-only Plex inventory. No watch history or user records are stored."""
import json
import re

import requests
from defusedxml import ElementTree

from .addresses import valid_url
from .media_auth import MediaAuth


class PlexInventory:
    PAGE_SIZE = 500
    MAX_ITEMS = 50000
    MAX_RESPONSE = 12_000_000

    def __init__(self, inventory):
        self.inventory = inventory
        self.config = inventory.config
        server = self.config.get('media_providers', {}).get('plex', {})
        service = self.config.get('services', {}).get('plex', {})
        self.base = valid_url(service.get('url') or server.get('url'))
        self.server_id = server.get('server_id')
        self.token = self.config.get('user_directory', {}).get('plex', {}).get('token')
        if not self.server_id or not isinstance(self.token, str) or not self.token:
            raise ValueError('Configure the Plex server connection before matching its library.')
        self.headers = {'Accept': 'application/json', **MediaAuth(self.config).plex_headers(self.token)}
        self.session = requests.Session()
        self.session.trust_env = False
        self.scanned = 0

    def read(self, path, *, params=None, authenticated=True):
        headers = self.headers if authenticated else {'Accept': 'application/json'}
        with self.session.get(self.base + path, headers=headers, params=params,
                              timeout=(3, 20), allow_redirects=False, stream=True) as response:
            if response.status_code != 200:
                raise ValueError('Plex inventory is unavailable; previous matches were kept.')
            chunks = []
            size = 0
            for chunk in response.iter_content(65536):
                size += len(chunk)
                if size > self.MAX_RESPONSE:
                    raise ValueError('Plex returned an oversized inventory page.')
                chunks.append(chunk)
            raw = b''.join(chunks)
        if raw.lstrip().startswith(b'<'):
            return self.xml_container(ElementTree.fromstring(raw))
        data = json.loads(raw)
        container = data.get('MediaContainer') if isinstance(data, dict) else None
        if not isinstance(container, dict):
            raise ValueError('Plex returned an unsupported inventory page.')
        return container

    @staticmethod
    def xml_container(root):
        if root.tag != 'MediaContainer':
            raise ValueError('Plex returned an unsupported inventory page.')
        container = dict(root.attrib)
        container['Directory'] = []
        container['Metadata'] = []
        for node in root:
            row = dict(node.attrib)
            row['Guid'] = [dict(child.attrib) for child in node.findall('Guid')]
            row['Field'] = [dict(child.attrib) for child in node.findall('Field')]
            row['Media'] = []
            for media in node.findall('Media'):
                entry = dict(media.attrib)
                entry['Part'] = [dict(part.attrib) for part in media.findall('Part')]
                row['Media'].append(entry)
            container['Directory' if node.tag == 'Directory' and not row.get('ratingKey') else 'Metadata'].append(row)
        return container

    @staticmethod
    def number(value, *, maximum=50000):
        if type(value) is int and 0 <= value <= maximum:
            return value
        if isinstance(value, str) and re.fullmatch(r'\d{1,10}', value) and int(value) <= maximum:
            return int(value)
        raise ValueError('Plex returned invalid inventory pagination or episode numbers.')

    def pages(self, path, **filters):
        offset = 0
        seen = set()
        while offset < self.MAX_ITEMS:
            container = self.read(path, params={**filters, 'includeGuids': 1,
                'X-Plex-Container-Start': offset, 'X-Plex-Container-Size': self.PAGE_SIZE})
            rows = container.get('Metadata', [])
            if not isinstance(rows, list) or len(rows) > self.PAGE_SIZE or any(not isinstance(row, dict) for row in rows):
                raise ValueError('Plex returned an unsupported inventory page.')
            if 'offset' in container and self.number(container['offset']) != offset:
                raise ValueError('Plex repeated an inventory page.')
            total = self.number(container['totalSize']) if 'totalSize' in container else None
            if total is not None and (total < offset + len(rows) or not rows and offset < total):
                raise ValueError('Plex returned an incomplete inventory snapshot.')
            for row in rows:
                identity = str(row.get('ratingKey', ''))
                if not re.fullmatch(r'\d{1,20}', identity) or identity in seen:
                    raise ValueError('Plex repeated an item or returned an invalid identity.')
                seen.add(identity)
            self.scanned += len(rows)
            if self.scanned > self.MAX_ITEMS:
                raise ValueError('Plex library exceeds the bounded inventory size.')
            yield from rows
            offset += len(rows)
            if total is not None and offset == total or total is None and len(rows) < self.PAGE_SIZE:
                return
        raise ValueError('Plex library exceeds the bounded inventory size.')

    @staticmethod
    def tmdb(row):
        ids = set()
        guids = row.get('Guid', [])
        if not isinstance(guids, list):
            return None
        for guid in [row.get('guid'), *(entry.get('id') for entry in guids if isinstance(entry, dict))]:
            if not isinstance(guid, str):
                continue
            match = re.fullmatch(r'tmdb://(\d{1,10})', guid)
            legacy = re.fullmatch(r'com\.plexapp\.agents\.themoviedb://(\d{1,10})(?:\?[^#\s]*)?', guid)
            if match or legacy:
                ids.add((match or legacy)[1])
        return next(iter(ids)) if len(ids) == 1 else None

    def paths(self, row):
        paths = []
        video = {}
        media_list = row.get('Media', [])
        if not isinstance(media_list, list) or len(media_list) > 100:
            return paths, video
        for media in media_list:
            if not isinstance(media, dict) or not isinstance(media.get('Part', []), list):
                continue
            metadata = {}
            for field in ('height', 'width', 'bitrate'):
                try: metadata[field] = self.number(media.get(field), maximum=100_000_000)
                except ValueError: pass
            codec = media.get('videoCodec')
            if isinstance(codec, str) and re.fullmatch(r'[a-zA-Z0-9_-]{1,30}', codec):
                metadata['codec'] = codec
            for part in media.get('Part', [])[:100]:
                if not isinstance(part, dict):
                    continue
                local = self.inventory.local_path('plex', part.get('file'))
                if local and local not in paths:
                    paths.append(local)
                    video[local] = metadata
        return paths, video

    def fetch(self):
        try:
            # Verify the fixed server before transmitting the configured token.
            if self.read('/identity', authenticated=False).get('machineIdentifier') != self.server_id:
                raise ValueError('The Plex server identity changed; review the connection.')
            sections = self.read('/library/sections').get('Directory', [])
            if not isinstance(sections, list) or len(sections) > 500:
                raise ValueError('Plex returned an unsupported library list.')
            result = []
            for section in sections:
                if not isinstance(section, dict) or section.get('type') not in ('movie', 'show'):
                    continue
                key = str(section.get('key', ''))
                if not re.fullmatch(r'\d{1,20}', key):
                    raise ValueError('Plex returned an invalid library identity.')
                kind = section['type']
                shows = {}
                for row in self.pages('/library/sections/' + key + '/all', type=1 if kind == 'movie' else 2):
                    if row.get('type') != kind:
                        continue
                    identifier = self.tmdb(row)
                    if not identifier:
                        continue  # Similar names are never identity evidence.
                    if kind == 'show':
                        shows[str(row['ratingKey'])] = identifier
                    else:
                        paths, video = self.paths(row)
                        if paths:
                            result.append((str(row['ratingKey']), {'kind': 'movie',
                                'refs': ['tmdb:movie:' + identifier], 'paths': paths, 'video': video,
                                'ratingItemId':str(row['ratingKey']),
                                'edition':str(row.get('editionTitle') or '')[:160]}))
                if kind != 'show':
                    continue
                for row in self.pages('/library/sections/' + key + '/allLeaves'):
                    identifier = shows.get(str(row.get('grandparentRatingKey', '')))
                    if row.get('type') != 'episode' or not identifier:
                        continue
                    try:
                        season = self.number(row.get('parentIndex'), maximum=1000)
                        episode = self.number(row.get('index'), maximum=10000)
                        end = self.number(row.get('indexEnd', episode), maximum=10000)
                        if end < episode or end - episode > 20:
                            continue
                    except ValueError:
                        continue
                    paths, video = self.paths(row)
                    if not paths:
                        continue
                    refs = ['tmdb:' + media + ':' + identifier + suffix
                        for media in ('tv', 'anime')
                        for suffix in ['', *(f':s{season:02}e{number:02}' for number in range(episode, end + 1))]]
                    result.append((str(row['ratingKey']), {'kind': 'tv', 'refs': refs,
                        'paths': paths, 'video': video,'ratingItemId':str(row['grandparentRatingKey'])}))
                if len(result) > self.MAX_ITEMS:
                    raise ValueError('Plex library exceeds the bounded inventory size.')
            return result
        finally:
            self.session.close()
