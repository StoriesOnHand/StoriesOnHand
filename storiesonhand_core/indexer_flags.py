"""Exact common Prowlarr names translated into the selected profile's enum."""
COMMON={'freeleech':(1,1),'halfleech':(2,2),'doubleupload':(4,4),'internal':(32,8),'scene':(128,16)}


SUPPORTED_FLAGS={app:frozenset(pair[i] for pair in COMMON.values())
                 for i,app in enumerate(('radarr','sonarr'))}


def value(flags,application):
    if type(flags) is int and 0<=flags<2**32:return flags  # Legacy explicit native mask.
    if not isinstance(flags,list) or len(flags)>64:return None
    result=0
    for name in flags:
        if not isinstance(name,str) or not name.isascii():return None
        name=name.lower()
        if name not in COMMON:return None
        result|=COMMON[name][0 if application=='radarr' else 1]
    return result
