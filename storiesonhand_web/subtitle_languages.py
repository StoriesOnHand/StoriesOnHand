"""OpenSubtitles language metadata, with a complete bundled offline fallback.

Snapshot: https://api.opensubtitles.com/api/v1/infos/languages (2026-11-30).
The public metadata request contains no credentials or library information.
"""
import json
import re
import threading
import time
from pathlib import Path
from storiesonhand_core.languages import LANGUAGES as LEGACY_LANGUAGES,ALIASES as LEGACY_ALIASES
from .services import ServiceError

BUNDLED=json.loads(Path(__file__).with_suffix('.json').read_text(encoding='utf-8'))
# ISO 639-3 special codes: https://iso639-3.sil.org/sites/iso639-3/files/downloads/iso-639-3.tab
# ISO 639-2 facts: https://www.loc.gov/standards/iso639-2/ISO-639-2_utf-8.txt
ISO3=json.loads(Path(__file__).with_name('subtitle_language_aliases.json').read_text(encoding='utf-8'))


def validated(value):
    rows=value.get('data') if isinstance(value,dict) else None
    if not isinstance(rows,list) or not 1<=len(rows)<=256:raise ValueError('Invalid subtitle language catalog.')
    result={}
    for row in rows:
        if not isinstance(row,dict):raise ValueError('Invalid subtitle language catalog.')
        code,name=row.get('language_code'),row.get('language_name')
        if not isinstance(code,str) or not re.fullmatch(r'[a-z]{2,3}(?:-[a-z]{2,3})?',code) or code in result or not isinstance(name,str) or not 1<=len(name)<=80 or any(ord(c)<32 for c in name):raise ValueError('Invalid subtitle language catalog.')
        result[code]=name
    if 'en' not in result:raise ValueError('Invalid subtitle language catalog.')
    return dict(sorted(result.items(),key=lambda pair:pair[1].casefold()))


class SubtitleLanguages:
    def __init__(self,fetch):
        self.fetch=fetch;self.values=dict(BUNDLED);self.source='bundled';self.next_refresh=time.monotonic()+86400;self.lock=threading.Lock();self.next_manual_refresh=0;self.last_refresh_ok=False

    def get(self,refresh=False):
        if (refresh is True and time.monotonic()>=self.next_manual_refresh or refresh is None and time.monotonic()>=self.next_refresh) and self.lock.acquire(blocking=False):
            try:
                self.next_manual_refresh=time.monotonic()+60
                try:
                    self.values=validated(self.fetch());self.source='opensubtitles';self.last_refresh_ok=True;self.next_refresh=time.monotonic()+86400
                except (ServiceError,ValueError,TypeError):
                    # Keep the last complete catalog. No provider errors or values go to logs.
                    self.last_refresh_ok=False;self.next_refresh=time.monotonic()+900
            finally:self.lock.release()
        return dict(self.values)

    def supported(self):
        # Keep older saved generic codes usable by the other subtitle providers.
        return {**LEGACY_LANGUAGES,**self.get()}


def subtitle_language(value):
    if not isinstance(value,str):return None
    value=value.strip().casefold().replace('_','-')
    value={'zh-hans':'zh-cn','zh-hant':'zh-tw'}.get(value,value)
    if value in BUNDLED or value in LEGACY_LANGUAGES:return value
    if value in ISO3:return ISO3[value]
    if value in LEGACY_ALIASES:return LEGACY_ALIASES[value]
    if '-' in value:
        base,region=value.split('-',1);base=ISO3.get(base,LEGACY_ALIASES.get(base,base));exact=base+'-'+region
        if exact in BUNDLED:return exact
        # A generic stream is never upgraded into an unproven regional variant.
        if base in BUNDLED or base in LEGACY_LANGUAGES:return base
    return None


def sidecar_codes(code):
    result={code,*[key for key,value in ISO3.items() if value==code],*[key for key,value in LEGACY_ALIASES.items() if value==code and len(key)==3]}
    if '-' in code:
        base,region=code.split('-',1)
        for prefix in {base,*[key for key,value in ISO3.items() if value==base]}:
            result.update((prefix+'-'+region,prefix+'-'+region.upper(),prefix+'_'+region,prefix+'_'+region.upper()))
    return sorted(result)
