"""Identify comparable corrected video releases from their published names."""
import hashlib
import re

GROUP = re.compile(r'-([a-zA-Z0-9][a-zA-Z0-9_]{0,31})$')
QUALITY = re.compile(r'(?<![a-z0-9])(?:480|576|720|1080|2160)[pi](?![a-z0-9])', re.I)
MARK = re.compile(r'(?<![a-z0-9])(proper|repack)([1-9]?)(?![a-z0-9])', re.I)
SEPARATOR = re.compile(r'[\W_]+', re.UNICODE)


def evidence(release):
    """A group and a comparable release name are required for a corrective upgrade."""
    title = release.get('title') or ''
    if release.get('baselineOnly') or len(title) > 1000:
        return {}
    name = re.sub(r'\.(?:mkv|m4v|mp4|avi)$', '', title, flags=re.I).strip()
    group = GROUP.search(name)
    if not group or MARK.fullmatch(group[1]) or group[1].casefold() in {'dl', 'rip', 'ray'}:
        return {}
    known_group = release.get('releaseGroup')
    if known_group and str(known_group).casefold() != group[1].casefold():
        return {}
    stem = name[:group.start()]
    quality = QUALITY.search(stem)
    if not quality:
        return {}
    # A word in a film or episode title is not evidence. Accept a standalone
    # marker in the technical suffix, or between a year/episode and resolution.
    markers = [m for m in MARK.finditer(stem)
               if m.start() >= quality.end() or
               (m.end() <= quality.start() and not SEPARATOR.sub('', stem[m.end():quality.start()])
                and re.search(r'(?:\b(?:19|20)\d{2}|s\d{1,2}e\d{1,3})[\W_]+$', stem[:m.start()], re.I))]
    if len(markers) > 1:
        return {}
    marker = markers[0] if markers else None
    kind = marker[1].lower() if marker else ''
    revision = int(marker[2] or 1) if marker else 0
    if marker:
        stem = stem[:marker.start()] + ' ' + stem[marker.end():]
    family = SEPARATOR.sub(' ', stem.casefold()).strip().encode('utf-8')
    return {'family': hashlib.sha256(family).hexdigest(), 'group': group[1].casefold(),
            'kind': kind, 'revision': revision}
