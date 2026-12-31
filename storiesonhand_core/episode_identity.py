"""Episode evidence shared by release selection and downloaded-file validation."""
from datetime import date
import re

PAIR=re.compile(r'(?i)(?<![a-z0-9])(?:s(\d{1,3})[ ._-]*e(\d{1,4})|(\d{1,3})x(\d{2,4}))(?!\d)')
MULTI=re.compile(r'(?i)(?:s\d{1,3}[ ._-]*e\d{1,4}|\d{1,3}x\d{2,4})(?:[ ._-]*e\d+|[ ._-]*x(?!26[45]\b)\d+|[ ._]*-[ ._]*(?:e|x(?!26[45]\b))?\d{1,4}(?![\dp]))')
DATE=re.compile(r'(?<!\d)((?:19|20)\d{2})[ ._-](\d{2})[ ._-](\d{2})(?!\d)')
ABSOLUTE_MULTI=re.compile(r'(?i)(?:\b(?:ep(?:isode)?|e)[ ._-]*|\s+-\s*|^)\d{1,4}(?:v\d)?[ ._]*(?:[-~+&,]|to\b|[ ._]+ep?)[ ._]*(?:(?:ep|e)[ ._-]*)?\d{1,4}(?![\dp])')


# Combined files use an explicit, contiguous range in one release season.
RANGE = re.compile(
    r'(?i)(?<![a-z0-9])(?:s(?P<season>\d{1,3})e(?P<first>\d{1,4})'
    r'(?:-(?:s(?P<end_season>\d{1,3})e|e)?(?P<last>\d{1,4})|(?P<listed>(?:e\d{1,4})+))'
    r'|(?P<x_season>\d{1,3})x(?P<x_first>\d{2,4})-(?P<x_end_season>\d{1,3})x(?P<x_last>\d{2,4}))(?![a-z0-9])'
)


def combined(name):
    """Return the exact range only when the rest of the name adds no episode evidence."""
    found = list(RANGE.finditer(name))
    if len(found) != 1:
        return None
    match = found[0]
    if match['x_season'] is not None:
        season,first,last=int(match['x_season']),int(match['x_first']),int(match['x_last'])
        if int(match['x_end_season'])!=season:return None
    else:
        season,first=int(match['season']),int(match['first'])
        if match['end_season'] and int(match['end_season'])!=season:return None
        if match['last']:
            last=int(match['last'])
        else:
            listed=[int(value) for value in re.findall(r'\d+',match['listed'])]
            if len(listed)>299 or any(number!=first+index for index,number in enumerate(listed,1)):
                return None
            last=listed[-1]
    if not 0 < first < last <= min(10000, first + 299):
        return None
    if not clear_range_context(name, match.start(), match.end()):
        return None
    return season, first, last


def clear_range_context(name, start, end):
    """Reject additional episode evidence outside a parsed release scope."""
    tail = name[end:]
    if re.match(r'^[ ._]*[-~+&,][ ._]*(?:e|x)?\d+(?![\dp])', tail, re.I):
        return None
    remainder = name[:start] + ' ' + tail
    if re.search(r'(?i)(?<![a-z0-9])(?:s|seasons?[ ._-]+)\d{1,3}(?![a-z0-9])', remainder):
        return None
    return not any(evidence(remainder).values())


def episode_count(unit):
    if unit.get('_pack'):
        return len(unit['_pack'])
    first, last = unit.get('episode'), unit.get('episodeEnd')
    if type(first) is int and type(last) is int and 0 < first < last <= first + 299:
        return last - first + 1
    return 1


def evidence(name):
    """Keep punctuation: AAC 2.0 and a CRC must never become episode numbers."""
    text=str(name);pairs={(int(m[1] or m[3]),int(m[2] or m[4])) for m in PAIR.finditer(text)}
    dates=set()
    for found in DATE.finditer(text):
        try:dates.add(date(*map(int,found.groups())).isoformat())
        except ValueError:pass
    # Explicit episode labels or the conventional fansub ' - 002 [quality]' form.
    absolute=set()
    for match in re.finditer(r'(?i)(?:\b(?:ep(?:isode)?|e)[ ._-]*|\s+-\s*)(\d{1,4})(?:v\d)?(?=$|[ ._\[\]()\-])',text):
        tail=text[match.end():]
        if re.match(r'[.]\d|[ ._-]*(?:0[ .]|ch\b|channels?\b|bits?\b|hz\b|kbps\b)',tail,re.I):continue
        number=int(match[1])
        if number>0:absolute.add(number)
    if re.fullmatch(r'\d{1,4}(?:v\d)?',text):absolute.add(int(re.match(r'\d+',text)[0]))
    return {'pairs':pairs,'dates':dates,'absolute':absolute,'multi':bool(MULTI.search(text) or ABSOLUTE_MULTI.search(text) or re.search(r'(?i)(?:s\d{1,3}e\d{1,4}|\d{1,3}x\d{2,4})[ ._]*[+&,~][ ._]*(?:e|x)?\d+',text))}


def matches(name,unit,*,anime=False,allow_opaque=False,_evidence=None,canonical=False,verified_pack_span=None):
    """Explicit contradictions win; opaque client filenames carry no new proof."""
    info=_evidence or evidence(name);pair=(unit.get('season'),unit.get('episode'))
    expected={pair}
    scene=unit.get('scene')
    if not canonical and unit.get('_numberingScheme')=='alternate':
        expected={(scene.get('season'),scene.get('episode'))} if isinstance(scene,dict) else set()
    elif not canonical and isinstance(scene,dict) and type(scene.get('season')) is int and type(scene.get('episode')) is int:
        expected={(scene['season'],scene['episode'])}
    if unit.get('episodeEnd') is not None:
        if verified_pack_span is not None:return combined(name)==verified_pack_span
        return (not scene and unit.get('_numberingScheme') != 'alternate' and
                combined(name) == (pair[0], pair[1], unit['episodeEnd']))
    if info['multi']:return False
    if anime:
        # A dotted S02.E04 is one label. Check independent absolute numbers
        # only after removing the season/episode token.
        remainder=PAIR.sub(' ',str(name))
        extra=evidence(remainder) if info['pairs'] else info
        if extra['multi']:return False
        absolute=extra['absolute']
        if absolute and (unit.get('absoluteVerified') is not True
                         or type(unit.get('absolute')) is not int
                         or absolute!={unit['absolute']}):
            return False
        if info['pairs'] or absolute:
            from .season_packs import season_scope
            seasons,_=season_scope(remainder)
            if seasons is None or (seasons and seasons!={s for s,_ in expected}):
                return False
    if info['pairs']:return len(info['pairs'])==1 and info['pairs'].issubset(expected)
    if info['dates']:
        return unit.get('dateUnique') is True and info['dates']=={unit.get('airDate')}
    if info['absolute']:
        return anime and unit.get('absoluteVerified') is True and type(unit.get('absolute')) is int and info['absolute']=={unit['absolute']}
    return bool(allow_opaque and expected)
