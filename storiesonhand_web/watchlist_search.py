"""Watchlist search runs before pagination in both the app and demo."""
import re


APOSTROPHES = str.maketrans('', '', "'‘’ʼ＇")


def key(value):
    return re.sub(r'[.\s]+', ' ', str(value or '').casefold().translate(APOSTROPHES)).strip()


def matches(item, query, kind):
    if kind and kind != 'all' and item.get('kind') != kind:
        return False
    if not query:
        return True
    fields = [item.get('title'), item.get('network'), item.get('studio')]
    fields.extend(g.get('name') if isinstance(g, dict) else g for g in item.get('genres') or [])
    needle = key(query)
    return any(needle in key(v) if needle else query in str(v or '') for v in fields)
