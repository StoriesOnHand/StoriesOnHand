"""Exact scoped season/absolute packs; filenames never invent episode mappings."""
import re
from .episode_identity import RANGE as _RANGE


def episodes(unit):
    rows=unit.get('_pack')
    if not isinstance(rows,list) or not 2<=len(rows)<=300:raise ValueError('Use a bounded verified episode manifest.')
    result=[];seen=set();absolute=set()
    for row in rows:
        if not isinstance(row,dict):raise ValueError('Invalid episode manifest.')
        season=row.get('season',unit.get('season'));number=row.get('episode')
        if type(season) is not int or not 0<=season<=1000 or type(number) is not int or not 1<=number<=10000 or (season,number) in seen:raise ValueError('Invalid or duplicate episode identity.')
        seen.add((season,number));result.append(dict(row,season=season))
        if row.get('absolute') is not None:
            value=row['absolute']
            if type(value) is not int or not 1<=value<=10000 or value in absolute:raise ValueError('Invalid absolute episode mapping.')
            absolute.add(value)
    return result


def slot_key(episode,unit):
    seasons={e['season'] for e in episodes(unit)}
    return (episode['season'],episode['episode']) if len(seasons)>1 else episode['episode']


def release_pairs(rows):
    """Index by reviewed release numbers, never guess for unmapped alternate rows."""
    pairs={}
    for row in rows:
        scene=row.get('scene')
        if isinstance(scene,dict) and type(scene.get('season')) is int and type(scene.get('episode')) is int:
            pair=scene['season'],scene['episode']
        elif row.get('_numberingScheme')=='alternate' or scene:
            continue
        else:
            pair=row['season'],row['episode']
        pairs.setdefault(pair,[]).append(row)
    return pairs


def mapped_range(span,pairs):
    season,first,last=span
    rows=[]
    for episode in range(first,last+1):
        matches=pairs.get((season,episode),())
        if len(matches)!=1:return []
        rows.append(matches[0])
    return rows


_PACK_PART = re.compile(
    _RANGE.pattern + r'|(?<![a-z0-9])(?:s(\d{1,3})e(\d{1,4})|(\d{1,3})x(\d{2,4}))(?![a-z0-9])'
)


def explicit_season_ranges(title):
    """Recognize a bounded list of complete, distinct season ranges on a release."""
    from .episode_identity import combined, clear_range_context
    # Match ranges before singletons so a malformed range cannot be shortened
    # into a valid pair. Only explicit separators can join different seasons.
    parts=list(_PACK_PART.finditer(title))
    if not 2<=len(parts)<=5:return ()
    spans=[]
    for i,part in enumerate(parts):
        if i and not re.fullmatch(r'[ ._]*[+&,][ ._]*',title[parts[i-1].end():part.start()]):
            return ()
        if part['season'] or part['x_season']:
            span=combined(part.group())
        else:
            s,n,x,y=part.groups()[-4:]
            number=int(n or y)
            if number<1:return ()
            span=(int(s or x),number,number)
        if not span or span[0]<0 or (i and span[0]<=spans[-1][0]):return ()
        spans.append(span)
    if sum(last-first+1 for _,first,last in spans)>300:return ()
    # Apply single-range checks to all other text, including contradictory tags.
    rest=title[:parts[0].start()]+' '+title[parts[-1].end():]
    if re.search(r'(?i)\b(?:all seasons|complete series)\b|(?<!\d)\d{1,4}\s*[-~]\s*\d{1,4}(?![\dp])',rest):
        return ()
    if not clear_range_context(title,parts[0].start(),parts[-1].end()):return ()
    return tuple(spans)


_ABSOLUTE_TAG = re.compile(
    r'(?i)\[\s*(?:episodes?|eps?)[ ._]+(\d{1,4})\s*[-~–—]\s*(\d{1,4})\s*\]'
)


def dual_scope(title):
    """Return season ranges and a parallel, explicitly labeled absolute range."""
    from .episode_identity import combined
    tags=list(_ABSOLUTE_TAG.finditer(title))
    if len(tags)!=1:return None
    tag=tags[0]
    first,last=map(int,tag.groups())
    if not 0<first<last<=first+299:return None
    rest=title[:tag.start()]+' '+title[tag.end():]
    if re.search(r'(?i)\b(?:episodes?|eps?)\b|(?<!\d)\d{1,4}\s*[-~–—]\s*\d{1,4}(?![\dp])',rest):
        return None
    spans=explicit_season_ranges(rest)
    if not spans:
        span=combined(rest)
        if not span:return None
        spans=(span,)
    if sum(end-start+1 for _,start,end in spans)!=last-first+1:return None
    return spans,(first,last)


def strip_release_scope(title):
    from .episode_identity import combined
    if dual_scope(title):
        title=_ABSOLUTE_TAG.sub(' ', title)
    if explicit_season_ranges(title):
        parts=list(_PACK_PART.finditer(title))
        return title[:parts[0].start()]+' '+title[parts[-1].end():]
    return _RANGE.sub(' ',title) if combined(title) else title


def search_range(unit):
    """Prefer an explicit mapped range when a season label is insufficient."""
    try:rows=episodes(unit)
    except ValueError:return ''
    if not any(row['season']==0 or row.get('scene') or row.get('_numberingScheme')=='alternate' for row in rows):return ''
    pairs=release_pairs(rows)
    if len(pairs)!=len(rows):return ''
    groups={}
    for season,episode in sorted(pairs):
        groups.setdefault(season,[]).append(episode)
    if 2<=len(groups)<=5:
        if any(not 0<=s<=999 or not 1<=nums[0]<=nums[-1]<=9999 or nums[-1]-nums[0]+1!=len(nums) for s,nums in groups.items()):
            return ''
        return ' '+' + '.join(
            f'S{s:02}E{nums[0]:02}' + (f'-E{nums[-1]:02}' if len(nums)>1 else '')
            for s,nums in groups.items())
    first,last=min(pairs),max(pairs)
    if first[0]!=last[0] or last[1]-first[1]+1!=len(rows):return ''
    return f' S{first[0]:02}E{first[1]:02}-E{last[1]:02}'


def absolute_bounds(unit):
    """Only suggest a contiguous range supported by every episode in the manifest."""
    if not unit.get('_anime'):
        return None
    try:
        rows = episodes(unit)
    except ValueError:
        return None
    if any(row['season']==0 for row in rows):return None
    if any(row.get('absoluteVerified') is not True or type(row.get('absolute')) is not int for row in rows):
        return None
    numbers = sorted(row['absolute'] for row in rows)
    if numbers[-1] - numbers[0] + 1 != len(numbers):
        return None
    return numbers[0], numbers[-1]


def absolute_search_range(unit):
    span = absolute_bounds(unit)
    return f" {span[0]:02}-{span[1]:02}" if span else ''


# Keep release scoring and acquisition on the same season boundaries.
_SEASON = re.compile(
    r'\b(?:s|seasons?[ -]+)(\d{1,3})(?![a-z0-9])'
    r'(?: *(?:[-~]|\b(?:to|through)\b) *(?:s|seasons?[ -]+)?(\d{1,3})(?![a-z0-9]))?'
)


def season_scope(title):
    """Return the explicit season set and leftover text, or None for unsafe ranges."""
    name=re.sub(r'[._]+',' ',title.casefold()).replace('–','-').replace('—','-')
    found=set()
    for match in _SEASON.finditer(name):
        first=int(match[1]);last=int(match[2] or first)
        if last<first or last-first>100:return None,name
        found.update(range(first,last+1))
    return found,_SEASON.sub(' ',name)


# Specials have their own request scope. Only reject explicit additions
# so a show with "Specials" in its name can still be matched.
_ADDED_SPECIALS = re.compile(
    r'(?i)(?:[+&]|(?<![a-z0-9])(?:plus|including|includes|with|and)(?![a-z0-9]))[ ._-]*specials?(?![a-z0-9])'
)


def pack_identity(title,unit):
    try:rows=episodes(unit)
    except ValueError:return False
    from .episode_identity import combined
    name=re.sub(r'[._]+',' ',title.casefold())
    if re.search(r'\b(?:all seasons|complete series)\b',name):return False
    if _ADDED_SPECIALS.search(title):return False
    if _ABSOLUTE_TAG.search(title) and _PACK_PART.search(title):
        dual=dual_scope(title)
        if not dual or absolute_bounds(unit)!=dual[1]:return False
        spans,(first,_)=dual
        pairs=release_pairs(rows)
        if len(pairs)!=len(rows):return False
        ordered=[pairs.get((s,n)) for s,start,end in spans for n in range(start,end+1)]
        return all(group and len(group)==1 and group[0]['absolute']==first+i
                   for i,group in enumerate(ordered))
    spans=explicit_season_ranges(title)
    if spans:
        pairs=release_pairs(rows)
        requested={(s,n) for s,first,last in spans for n in range(first,last+1)}
        return len(pairs)==len(rows) and requested==set(pairs)
    span=combined(title)
    if span:
        return len(mapped_range(span,release_pairs(rows)))==len(rows)
    # Specials require exact episode evidence, even when a season is complete.
    if any(row['season']==0 for row in rows):return False
    # A season label gives no end point in alternate numbering. The requested
    # canonical scope can cover only part of the named release season.
    alternate=any(e.get('scene') or e.get('_numberingScheme')=='alternate' for e in rows)
    wanted={e['season'] for e in rows}
    if re.search(r'\bs\d{1,3}e\d|\b\d{1,3}x\d{2}',name):return False
    found,remainder=season_scope(title)
    if found is None or (found and (alternate or found != wanted)):
        return False
    absolute = re.compile(r'(?<![a-z0-9])(?:(?:episodes?|ep|e) *)?(\d{1,4})\s*[-~]\s*(?:(?:episodes?|ep|e) *)?(\d{1,4})(?![a-z0-9])')
    matches = absolute.findall(remainder)
    if re.search(r'\b(?:episodes?|ep|e)[ -]*\d',absolute.sub(' ',remainder)):
        return False
    if found and not matches:
        return True
    expected = absolute_bounds(unit)
    if not expected or len(matches) != 1:
        return False
    first, last = map(int, matches[0])
    return expected == (first, last)


def reconcile(files,unit):
    rows=episodes(unit);expected={(e['season'],e['episode']):e for e in rows};result={}
    from .episode_identity import combined,evidence,matches
    multiple_seasons=len({row['season'] for row in rows})>1
    by_pair=release_pairs(rows)
    if any(row['season']==0 for row in rows) and len(by_pair)!=len(rows):
        raise ValueError('Specials need unique season and episode mappings.')
    for file in files:
        if _ADDED_SPECIALS.search(file.stem):
            raise ValueError('Regular season packs cannot include added specials.')
        if _ABSOLUTE_TAG.search(file.stem):
            raise ValueError('Use separately labeled files for absolute episode ranges.')
        if explicit_season_ranges(file.stem):
            raise ValueError('A multi-season release needs separately identifiable files.')
        span=combined(file.stem)
        if span:
            matching=mapped_range(span,by_pair)
            # Delivery writes one canonical SxxEyy-Ezz name. Do not mislabel
            # a range that crosses seasons, skips episodes or changes order.
            if not matching or any(
                row['season']!=matching[0]['season'] or row['episode']!=matching[0]['episode']+i
                for i,row in enumerate(matching)
            ):
                raise ValueError('A combined file must map to consecutive episodes in one library season, in order.')
        else:
            info=evidence(file.stem)
            if not info['pairs'] and any(row['season']==0 for row in rows):
                raise ValueError('Files in a specials pack must specify season and episode.')
            if info['pairs']:
                matching=by_pair.get(next(iter(info['pairs'])),[]) if len(info['pairs'])==1 and not info['multi'] else []
            else:
                matching=[row for row in rows if matches(file.stem,row,anime=bool(unit.get('_anime')),_evidence=info)]
            if len(matching)!=1:raise ValueError('Every video must identify a verified episode or an exact requested range.')
            if info['pairs'] and not unit.get('_anime'):
                from .episode_identity import PAIR
                season,number=next(iter(info['pairs']))
                remainder=PAIR.sub(' ',file.stem)
                seasons,_=season_scope(remainder)
                labels={int(n) for n in re.findall(r'(?i)(?<![a-z0-9])(?:episode|ep|e)[ ._-]*(\d{1,4})(?![a-z0-9])',remainder)}
                if seasons is None or seasons-{season} or labels-{number}:
                    raise ValueError('Extra season or episode labels conflict with the TV episode number.')
            if unit.get('_anime') and info['pairs']:
                if not matches(file.stem,matching[0],anime=True,_evidence=info):
                    raise ValueError('Season and absolute episode labels must agree with the verified mapping.')
        for row in matching:
            key=(row['season'],row['episode']) if multiple_seasons else row['episode']
            if key in result:raise ValueError('The pack contains overlapping episodes.')
            result[key]=file
    if len(result)!=len(expected):raise ValueError('The pack is missing requested episodes.')
    return result
