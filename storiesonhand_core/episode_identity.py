"""Episode evidence shared by release selection and downloaded-file validation."""
from datetime import date
import re

PAIR=re.compile(r'(?i)(?<![a-z0-9])(?:s(\d{1,3})[ ._-]*e(\d{1,4})|(\d{1,3})x(\d{2,4}))(?!\d)')
MULTI=re.compile(r'(?i)(?:s\d{1,3}[ ._-]*e\d{1,4}|\d{1,3}x\d{2,4})(?:[ ._-]*e\d+|[ ._-]*x(?!26[45]\b)\d+|[ ._]*-[ ._]*(?:e|x)?\d{1,4}(?![\dp]))')
DATE=re.compile(r'(?<!\d)((?:19|20)\d{2})[ ._-](\d{2})[ ._-](\d{2})(?!\d)')
ABSOLUTE_MULTI=re.compile(r'(?i)(?:\b(?:ep(?:isode)?|e)[ ._-]*|\s+-\s*|^)\d{1,4}(?:v\d)?[ ._]*(?:[-~+&,]|to\b|[ ._]+ep?)[ ._]*(?:(?:ep|e)[ ._-]*)?\d{1,4}(?![\dp])')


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
    return {'pairs':pairs,'dates':dates,'absolute':absolute,'multi':bool(MULTI.search(text) or ABSOLUTE_MULTI.search(text))}


def matches(name,unit,*,anime=False,allow_opaque=False,_evidence=None,canonical=False):
    """Explicit contradictions win; opaque client filenames carry no new proof."""
    info=_evidence or evidence(name);pair=(unit.get('season'),unit.get('episode'))
    expected={pair}
    scene=unit.get('scene')
    if not canonical and unit.get('_numberingScheme')=='alternate':
        expected={(scene.get('season'),scene.get('episode'))} if isinstance(scene,dict) else set()
    elif not canonical and isinstance(scene,dict) and type(scene.get('season')) is int and type(scene.get('episode')) is int:
        expected={(scene['season'],scene['episode'])}
    if info['multi']:return False
    if info['pairs']:return len(info['pairs'])==1 and info['pairs'].issubset(expected)
    if info['dates']:
        return unit.get('dateUnique') is True and info['dates']=={unit.get('airDate')}
    if info['absolute']:
        return anime and unit.get('absoluteVerified') is True and type(unit.get('absolute')) is int and info['absolute']=={unit['absolute']}
    return bool(allow_opaque and expected)
