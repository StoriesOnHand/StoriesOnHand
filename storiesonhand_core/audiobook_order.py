"""Conservative disc/track sequencing for audiobook files from one recording."""
import re

PART=re.compile(r'(?i)(?:(part|track|chapter)[ ._-]+)?([0-9]{1,3})(?:[ ._-]+.+)?$')
DISC=re.compile(r'(?i)(?:disc|disk|cd)[ ._-]*([0-9]{1,3})')
INLINE=re.compile(r'(?i)(?:disc|disk|cd)[ ._-]*([0-9]{1,3})[ ._-]+track[ ._-]*([0-9]{1,3})(?:[ ._-]+.+)?$')
NUMBER=re.compile(r'([0-9]{1,3})(?:/([0-9]{1,3}))?')


def consecutive(pairs):
    discs={}
    for disc,track in pairs:discs.setdefault(disc,[]).append(track)
    return (sorted(discs)==list(range(1,len(discs)+1)) and bool(discs) and
            all(sorted(tracks)==list(range(1,len(tracks)+1)) for tracks in discs.values()))


def tagged_order(records):
    """Return ordered identities in input order, or no ordering if not proven."""
    pairs=[];disc_totals=set();track_totals={}
    for record in records:
        tags={str(k).casefold():str(v) for k,v in record.get('format',{}).get('tags',{}).items()}
        disc=NUMBER.fullmatch(tags.get('disc','1'))
        track=NUMBER.fullmatch(tags.get('track',''))
        if not disc or not track:return ()
        number=int(disc[1])
        pairs.append((number,int(track[1])))
        if disc[2]:disc_totals.add(int(disc[2]))
        if track[2]:track_totals.setdefault(number,set()).add(int(track[2]))
    if not consecutive(pairs):return ()
    counts={}
    for disc,_ in pairs:counts[disc]=counts.get(disc,0)+1
    if disc_totals and disc_totals!={len(counts)}:return ()
    if any(values!={counts[disc]} for disc,values in track_totals.items()):return ()
    return tuple(pairs)


def path_sequence(group):
    """Interpret one consistent layout with no gaps and no mixed recordings."""
    scopes=set();pairs=[];folders={}
    for root,path in group:
        inline=INLINE.fullmatch(path.stem)
        folder=DISC.fullmatch(path.parent.name)
        part=PART.fullmatch(path.stem)
        if inline and not folder:
            scopes.add((root,path.parent,'inline'))
            pair=int(inline[1]),int(inline[2])
        elif part:
            family=(part[1] or '').casefold()
            scopes.add((root,path.parent.parent if folder else path.parent,'folders' if folder else 'flat',family))
            pair=int(folder[1]) if folder else 1,int(part[2])
            if folder and folders.setdefault(pair[0],path.parent)!=path.parent:return ()
        else:return ()
        pairs.append(pair)
    if len(scopes)!=1 or not consecutive(pairs):return ()
    return tuple(pairs)


def path_order(group):
    pairs=path_sequence(group)
    return tuple(sorted(range(len(pairs)),key=pairs.__getitem__))



def agrees_with_tags(pairs,records):
    """Folder names cannot override inconsistent explicit audio tags."""
    if not pairs or len(pairs)!=len(records):return False
    counts={}
    for disc,_ in pairs:counts[disc]=counts.get(disc,0)+1
    for (disc,track),record in zip(pairs,records):
        tags={str(k).casefold():str(v) for k,v in record.get('format',{}).get('tags',{}).items()}
        for key,number in (('disc',disc),('track',track)):
            if key not in tags:continue
            match=NUMBER.fullmatch(tags[key])
            total=len(counts) if key=='disc' else counts[disc]
            if match is None or int(match[1])!=number or (match[2] and int(match[2])!=total):return False
    return True
