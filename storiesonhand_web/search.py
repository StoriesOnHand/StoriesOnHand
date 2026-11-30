"""Bounded, progressive provider searches; account policy is applied by the API."""
from concurrent.futures import ThreadPoolExecutor
import json
import threading
import time

from .catalog import ALL_KINDS, VIDEO_KINDS, CatalogUnavailable
from .reading import ReadingCatalog, merge_sources
from storiesonhand_core.media_types import type_visible


class ProgressiveSearch:
    def __init__(self, catalog):
        self.catalog = catalog
        self.pool = ThreadPoolExecutor(max_workers=6, thread_name_prefix='catalog-search')
        self.source_pool = ThreadPoolExecutor(max_workers=2, thread_name_prefix='reading-search')
        self.lock = threading.Lock()
        self.jobs = {}
        self.latest = {}

    def clear(self):
        with self.lock:
            for job in self.jobs.values():
                for _, future in job['parts']:
                    future.cancel()
            self.jobs.clear()
            self.latest.clear()

    def close(self):
        self.clear()
        self.pool.shutdown(wait=True, cancel_futures=True)
        self.source_pool.shutdown(wait=True, cancel_futures=True)

    def parts(self, query, kind, allow_mature,enabled_kinds=None):
        catalog = self.catalog
        enabled=set(ALL_KINDS if enabled_kinds is None else enabled_kinds)&ALL_KINDS
        if kind!='all' and kind not in enabled:return []
        reading=next((category for category in ('book','audiobook','comic') if category in enabled),'book')
        result = []
        if (kind == 'all' and enabled&VIDEO_KINDS) or kind in VIDEO_KINDS:
            result.append(('Movies and shows', lambda: (catalog.video_search(query, kind), [])))
        if (kind == 'all' and enabled&{'book','audiobook','comic'}) or kind in ('book', 'audiobook', 'comic'):
            result.append(('Books', lambda: (catalog.book_search(query, reading if kind == 'all' else kind), [])))
        if (kind == 'all' and enabled&{'manga','manhwa','webtoon'}) or kind in ('manga', 'manhwa', 'webtoon'):
            enabled_reading=enabled&{'manga','manhwa','webtoon'}
            illustrated = (next(iter(enabled_reading)) if len(enabled_reading)==1 else 'illustrated') if kind == 'all' else kind
            result.append(('Illustrated series', lambda: (catalog.illustrated_search(query, illustrated), [])))
            for source in ReadingCatalog(catalog.config).sources(illustrated):
                def load(source=source):
                    if source.get('native'):
                        from .native_reading import NativeReading
                        rows=NativeReading(catalog.config).search(query,source['native'],allow_mature)
                        return rows,[{'name':source['name'],'available':True}]
                    # The connector stores source preferences globally. Reuse the
                    # same policy-aware locked adapter, independently per source.
                    services = catalog.config.get('services', {})
                    config = dict(catalog.config, services={**services, 'suwayomi': {
                        **services['suwayomi'], 'catalog_sources': [source]}})
                    reader = ReadingCatalog(config)
                    rows = reader.search(query, illustrated, allow_mature=allow_mature)
                    if not reader.statuses or not reader.statuses[0]['available']:
                        raise CatalogUnavailable()
                    return rows, reader.statuses
                result.append((source['name'], load, True))
        return result

    def snapshot(self, user_id, query, kind='all', allow_mature=False, since=None, flow='',enabled_kinds=None):
        if kind != 'all' and kind not in ALL_KINDS:
            raise ValueError('Choose a supported media type')
        enabled=tuple(sorted(ALL_KINDS if enabled_kinds is None else set(enabled_kinds)&ALL_KINDS))
        key = (user_id, flow, kind, query.casefold(), allow_mature)+((enabled,) if enabled_kinds is not None else ())
        client = (user_id, flow)
        now = time.monotonic()
        with self.lock:
            for expired in [k for k, v in self.jobs.items() if now-v['accessed'] > 600]:
                for _, future in self.jobs.pop(expired)['parts']:
                    future.cancel()
            self.latest = {client_id: job_key for client_id, job_key in self.latest.items() if job_key in self.jobs}
            previous = self.latest.get(client)
            if previous != key and previous in self.jobs:
                old = self.jobs[previous]
                if any(not future.done() for _, future in old['parts']):
                    for _, future in old['parts']:
                        future.cancel()
                    del self.jobs[previous]
            self.latest[client] = key
            if key not in self.jobs:
                if len(self.jobs) >= 32:
                    oldest = min(self.jobs, key=lambda k: self.jobs[k]['accessed'])
                    for _, future in self.jobs.pop(oldest)['parts']:
                        future.cancel()
                parts = self.parts(query, kind, allow_mature) if enabled_kinds is None else self.parts(query, kind, allow_mature,enabled)
                scheduled=[]
                for name, operation, *reading_source in parts:
                    executor=self.source_pool if reading_source and reading_source[0] else self.pool
                    scheduled.append((name,executor.submit(self.catalog.cached,
                        ('progressive-part-v1', name, kind, query.casefold(), allow_mature,enabled), operation)))
                self.jobs[key] = {'accessed': now, 'parts': scheduled}
            job = self.jobs[key]
            job['accessed'] = now
            parts = list(job['parts'])
        items, supplements, providers, pending = [], [], [], []
        for name, future in parts:
            if not future.done():
                pending.append(name)
                continue
            try:
                rows, statuses = future.result()
                # Cached values are cloned so a merge cannot mutate another
                # user's source or metadata cache.
                rows, statuses = json.loads(json.dumps([rows, statuses]))
                if statuses:
                    supplements.extend(rows)
                    providers.extend(statuses)
                else:
                    items.extend(rows)
                    providers.append({'name': name, 'available': True})
            except Exception:
                # Provider exceptions can contain credential-bearing URLs.
                providers.append({'name': name, 'available': False})
        revision = len(parts)-len(pending)
        if enabled_kinds is not None:revision=str(revision)+':'+','.join(enabled)
        if not pending and any(not provider['available'] for provider in providers):
            with self.lock:
                if self.jobs.get(key) is job:
                    self.jobs.pop(key, None)
        if since is not None and str(since) == str(revision):
            return {'items': [], 'providers': [], 'unchanged': True, 'revision': revision,
                    'pending': bool(pending), 'pendingProviders': pending, 'retryAfterMs': 700 if pending else 0}
        items = merge_sources(items, supplements)
        groups = {}
        for item in items:
            if not type_visible(item,enabled):continue
            groups.setdefault(item['kind'], []).append(item)
        ordered = []
        while any(groups.values()):
            for group in groups.values():
                if group:
                    ordered.append(group.pop(0))
        return {'items': ordered, 'providers': providers, 'pending': bool(pending),
                'pendingProviders': pending, 'retryAfterMs': 350 if pending else 0, 'revision': revision}
