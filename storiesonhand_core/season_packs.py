"""Exact scoped season/absolute packs; filenames never invent episode mappings."""
import re


def episodes(unit):
    rows=unit.get('_pack')
    if not isinstance(rows,list) or not 2<=len(rows)<=300:raise ValueError('Use a bounded verified episode manifest.')
    result=[];seen=set();absolute=set()
    for row in rows:
        if not isinstance(row,dict):raise ValueError('Invalid episode manifest.')
        season=row.get('season',unit.get('season'));number=row.get('episode')
        if type(season) is not int or not 1<=season<=1000 or type(number) is not int or not 1<=number<=10000 or (season,number) in seen:raise ValueError('Invalid or duplicate episode identity.')
        seen.add((season,number));result.append(dict(row,season=season))
        if row.get('absolute') is not None:
            value=row['absolute']
            if type(value) is not int or not 1<=value<=10000 or value in absolute:raise ValueError('Invalid absolute episode mapping.')
            absolute.add(value)
    return result


def slot_key(episode,unit):
    seasons={e['season'] for e in episodes(unit)}
    return (episode['season'],episode['episode']) if len(seasons)>1 else episode['episode']


def pack_identity(title,unit):
    try:rows=episodes(unit)
    except ValueError:return False
    wanted={e['season'] for e in rows};name=re.sub(r'[._]+',' ',title.casefold())
    if re.search(r'\bs\d{1,3}e\d|\b\d{1,3}x\d{2}|\b(?:all seasons|complete series)\b',name):return False
    found=set()
    for match in re.finditer(r'\b(?:s|seasons?\s+)(\d{1,3})(?:\s*[-~]\s*(?:s|season\s*)?(\d{1,3}))?(?!\d)',name):
        first=int(match[1]);last=int(match[2] or first)
        if last<first or last-first>100:return False
        found.update(range(first,last+1))
    if found:return found==wanted
    if not unit.get('_anime') or any(type(e.get('absolute')) is not int for e in rows):return False
    absolute={e['absolute'] for e in rows}
    matches=re.findall(r'(?<!\d)(?:e|ep)?(\d{1,4})\s*[-~]\s*(?:e|ep)?(\d{1,4})(?!\d)',name)
    return len(matches)==1 and set(range(int(matches[0][0]),int(matches[0][1])+1))==absolute


def reconcile(files,unit):
    rows=episodes(unit);expected={(e['season'],e['episode']):e for e in rows};result={}
    absolute={e['absolute']:(e['season'],e['episode']) for e in rows if unit.get('_anime') and type(e.get('absolute')) is int}
    if len(absolute)!=len(rows):absolute={}
    for file in files:
        found=re.findall(r'(?i)(?<![a-z0-9])s(\d{1,3})e(\d{1,4})(?!\d)',file.stem)
        if re.search(r'(?i)s\d+e\d+(?:[ ._-]*e\d|[ ._-]+\d{2}\b)',file.stem):raise ValueError('Multi-episode files are ambiguous.')
        if len(found)==1:identity=tuple(map(int,found[0]))
        elif not found and absolute:
            values=re.findall(r'(?i)(?:\s-\s*|\b(?:ep?|episode)[ ._-]*)(\d{1,4})(?!\d|p\b)',file.stem)
            if not values and re.fullmatch(r'\d{1,4}',file.stem):values=[file.stem]
            if len(values)!=1 or int(values[0]) not in absolute:raise ValueError('The absolute filename lacks one verified episode identity.')
            identity=absolute[int(values[0])]
        else:raise ValueError('Every pack video must identify exactly one verified episode.')
        if identity not in expected:raise ValueError('The pack contains an unrequested episode.')
        key=slot_key(expected[identity],unit)
        if key in result:raise ValueError('The pack contains duplicate episodes.')
        result[key]=file
    if len(result)!=len(expected):raise ValueError('The pack is missing requested episodes.')
    return result
