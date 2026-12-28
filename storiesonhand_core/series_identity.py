"""Series-wide work reconciliation without title/author-specific exceptions."""
import re
from .reading_identity import words,person_matches,identifiers


def base_title(title):
    # A labelled reprint is an edition; arbitrary subtitles are not stripped.
    title=re.sub(r'\s*[:(\[]?\s*(?:(?:\d+\w*\s+)?anniversary|deluxe|special|illustrated|collector.?s|revised)\s+edition\s*[)\]]?\s*$','',str(title),flags=re.I)
    title=re.sub(r'\s+\d+(?:st|nd|rd|th)\s+edition(?:\s+\d+(?:st|nd|rd|th)\s+print(?:ing)?)?\s*[!.,]*$','',title,flags=re.I)
    return words(title)


def authors(row):
    return [p['author']['name'] for p in row.get('contributions',[]) if isinstance(p,dict) and p.get('author',{}).get('name')]


def compatible(a,b):
    return bool(a and b and any(person_matches(x,y) for x in a for y in b))


def evidence(row):
    titles={base_title(row.get('title',''))};codes=set();languages=set();originals=set()
    for title in row.get('alternative_titles') or []:
        if isinstance(title,str):titles.add(base_title(title))
    for edition in row.get('editions') or []:
        if edition.get('compilation'):continue
        codes.update(identifiers([edition.get('isbn_10'),edition.get('isbn_13')]))
        if edition.get('title'):titles.add(base_title(edition['title']))
        language=edition.get('language') or {}
        if isinstance(language,dict) and language.get('code2'):languages.add(language['code2'])
        if edition.get('original_book_id'):originals.add(str(edition['original_book_id']))
    return {'titles':titles-{''},'isbn':codes,'languages':languages,'originals':originals,'authors':authors(row)}


def placeholder(title):
    value=str(title or '').strip()
    if re.fullmatch(r'(?:untitled|tba|tbd|upcoming)',value,re.I):return True
    return bool(re.search(r'^(?:untitled|tba|tbd|upcoming)\b.*(?:#\s*\d|\bbook\s*\d|\bseries\b)',value,re.I)
                or re.search(r'(?:#\s*\d|\bbook\s*\d).*(?:\buntitled\b|\btba\b|\btbd\b)',value,re.I))


def compilation(entry):
    row=entry.get('book') or {}
    if entry.get('compilation') is True:return True
    # Some legitimate volumes contain multiple internal "books". The explicit
    # series-entry flag distinguishes that from an omnibus of series volumes.
    if row.get('compilation') and entry.get('compilation') is not False:return True
    title=str(row.get('title') or '')
    if row.get('compilation') and ('/' in title or re.search(r'\b(?:paket|bundle|box|pack|collection|omnibus)\b',title,re.I)):return True
    return bool(re.search(r'\bbox[ -]?set\b|\b(?:books|volumes)\s+\d+\s*[-–]\s*\d+|\b\d+\s+books?\s+(?:set|collection)\b',title,re.I))


def same_work(a,b,ea,eb):
    aid=str(a['id']);bid=str(b['id'])
    # Explicit provider links have stronger identity than spelling differences.
    if str(a.get('canonical_id') or '')==bid or str(b.get('canonical_id') or '')==aid:return True
    if aid in eb['originals'] or bid in ea['originals']:return True
    if not compatible(ea['authors'],eb['authors']):return False
    return bool(ea['isbn'] & eb['isbn'] or base_title(a['title']) in eb['titles'] or base_title(b['title']) in ea['titles'])


def reconcile_slot(rows,origin,preferred_language='en',confirmation=None):
    """Return one justified work, or a conflict. Never pick the most popular rival."""
    rows=list({str(r['id']):r for r in rows}.values())
    if not rows:return None,{'conflict':False,'merged':0,'languageAlternatives':0}
    if len(rows)>64:return None,{'conflict':True,'merged':0,'languageAlternatives':0,'limitExceeded':True}
    ev=[evidence(r) for r in rows]
    corroborated=0
    if confirmation:
        expected={base_title(t) for t in confirmation.get('titles',[])}
        accepted=[i for i,e in enumerate(ev) if e['titles'] & expected and compatible(e['authors'],confirmation.get('authors',[]))]
        if accepted:
            corroborated=len(rows)-len(accepted);rows=[rows[i] for i in accepted];ev=[ev[i] for i in accepted]
    # Language is a selection preference, not an assertion that two stories are
    # identical. Keep unknown-language records in consideration, and never
    # discard a competing same-language title to manufacture completeness.
    preferred=[i for i,e in enumerate(ev) if preferred_language in e['languages']]
    alternatives=0
    if preferred:
        keep=[i for i,e in enumerate(ev) if not e['languages'] or preferred_language in e['languages']]
        alternatives=len(rows)-len(keep);rows=[rows[i] for i in keep];ev=[ev[i] for i in keep]
    parents=list(range(len(rows)))
    def find(i):
        while parents[i]!=i:parents[i]=parents[parents[i]];i=parents[i]
        return i
    for i,a in enumerate(rows):
        for j in range(i):
            if same_work(a,rows[j],ev[i],ev[j]):parents[find(i)]=find(j)
    groups={}
    for i in range(len(rows)):groups.setdefault(find(i),[]).append(i)
    # An authorless duplicate can attach only to a single established identity
    # with an identical primary title, not through a generic translated alias.
    strong=[g for g in groups.values() if any(ev[i]['authors'] for i in g)]
    weak=[g for g in groups.values() if not any(ev[i]['authors'] for i in g)]
    for group in weak:
        matches=[g for g in strong if any(base_title(rows[i]['title'])==base_title(rows[j]['title']) for i in group for j in g)]
        if len(matches)==1:
            matches[0].extend(group);groups.pop(find(group[0]),None)
    if len(groups)!=1:return None,{'conflict':True,'merged':0,'languageAlternatives':alternatives,'corroboratedAlternatives':corroborated}
    indices=next(iter(groups.values()))
    def rank(i):
        row=rows[i]
        # Tie-break only within an identity already supported by metadata.
        original=origin.get('provider')=='hardcover' and str(origin.get('providerId'))==str(row['id'])
        labelled=base_title(row['title'])!=words(row['title'])
        return (not original,labelled,not bool(ev[i]['authors']),-int(row.get('users_count') or 0),int(row['id']))
    selected=min(indices,key=rank);row=dict(rows[selected]);original_authors=origin.get('authors') or []
    if not ev[selected]['authors']:return None,{'conflict':True,'merged':0,'languageAlternatives':alternatives,'corroboratedAlternatives':corroborated}
    if origin.get('provider')=='hardcover' and str(origin.get('providerId'))==str(row['id']) and original_authors and ev[selected]['authors'] and not compatible(original_authors,ev[selected]['authors']):
        return None,{'conflict':True,'merged':0,'languageAlternatives':alternatives}
    # Carry useful aliases/editions into release matching, without changing the
    # catalog's work ID or claiming all possible editions have been enumerated.
    row['alternative_titles']=sorted({title for i in indices for title in [*(rows[i].get('alternative_titles') or []),*([str(rows[i]['title'])] if i!=selected else [])]
                                      if isinstance(title,str) and title.strip() and title!=row['title']})[:100]
    row['editions']=[e for i in indices for e in rows[i].get('editions',[])][:100]
    return row,{'conflict':False,'merged':len(indices)-1,'languageAlternatives':alternatives,'corroboratedAlternatives':corroborated}


def reconcile_series(entries,origin,expected,preferred_language='en',confirmation=None):
    slots={};excluded=0;extras=0;unpositioned=[];placeholders=[];observed=set();corrected=0;invalid=0
    def main_position(value):
        try:
            if type(value) is bool:return None
            number=float(value)
            return int(number) if number.is_integer() and 1<=number<=1000 else None
        except (ValueError,TypeError,OverflowError):return None
    def confirmed_position(row):
        ev=evidence(row);matches=set()
        for value,hint in (confirmation or {}).items():
            position=main_position(value)
            if not position or not isinstance(hint,dict):continue
            titles={base_title(t) for t in hint.get('titles',[]) if isinstance(t,str)}
            if ev['titles'] & titles and compatible(ev['authors'],hint.get('authors',[])):matches.add(position)
        return next(iter(matches)) if len(matches)==1 else None
    for entry in entries:
        if not isinstance(entry,dict):invalid+=1;continue
        row=entry.get('book') or {}
        if not isinstance(row,dict) or not row.get('id') or not row.get('title'):invalid+=1;continue
        position=main_position(entry.get('position'))
        if placeholder(row['title']):
            if position:observed.add(position)
            placeholders.append(position);continue
        if compilation(entry):excluded+=1;continue
        corroborated_position=confirmed_position(row)
        if corroborated_position is not None and corroborated_position!=position:
            position=corroborated_position;observed.add(position);corrected+=1
        if position:
            observed.add(position);slots.setdefault(position,[]).append(row);continue
        try:
            number=float(entry.get('position'))
            # Explicit prequels and fractional companion stories are outside the
            # main numbered sequence, rather than invented missing main volumes.
            if type(entry.get('position')) is not bool and 0<=number<=1000 and (number<1 or not number.is_integer()):extras+=1;continue
        except (ValueError,TypeError,OverflowError):pass
        unpositioned.append(row)
    # Only exact identifier/title candidates are compared. Never scan a full
    # bibliography fuzzily for every unpositioned edition.
    lookup={};known=[]
    def keys(row,ev):
        return {('id',value) for value in {str(row['id']),str(row.get('canonical_id') or ''),*ev['originals']}-{''}} | {('isbn',value) for value in ev['isbn']} | {('title',value) for value in ev['titles']}
    for p,rows in slots.items():
        for other in rows:
            ev=evidence(other);index=len(known);known.append((p,other,ev))
            for key in keys(other,ev):lookup.setdefault(key,set()).add(index)
    unresolved=[]
    for row in unpositioned:
        ev=evidence(row)
        candidates=set().union(*(lookup.get(key,set()) for key in keys(row,ev)))
        if len(candidates)>64:unresolved.append(row);continue
        matches={known[i][0] for i in candidates if same_work(row,known[i][1],ev,known[i][2])}
        if len(matches)==1:slots[next(iter(matches))].append(row)
        else:unresolved.append(row)
    selected=[];conflicts=[];merged=0;alternatives=0;corroborated=0;limited=[]
    for position,rows in sorted(slots.items()):
        row,info=reconcile_slot(rows,origin,preferred_language,(confirmation or {}).get(position) or (confirmation or {}).get(str(position)))
        merged+=info['merged'];alternatives+=info['languageAlternatives']
        corroborated+=info.get('corroboratedAlternatives',0)
        if info.get('limitExceeded'):limited.append(position)
        if info['conflict']:conflicts.append(position)
        if row:selected.append((position,row))
    # One provider work cannot supply two different main volumes.
    work_positions={}
    for position,row in selected:work_positions.setdefault(str(row['id']),[]).append(position)
    for positions in work_positions.values():
        if len(positions)>1:conflicts.extend(positions)
    primary={};ids={};isbns={};evidences=[evidence(r) for p,r in selected]
    for i,(position,row) in enumerate(selected):
        primary.setdefault(base_title(row['title']),set()).add(i)
        for identity in {str(row['id']),str(row.get('canonical_id') or ''),*evidences[i]['originals']}-{''}:ids.setdefault(identity,set()).add(i)
        for code in evidences[i]['isbn']:isbns.setdefault(code,set()).add(i)
    for i,(position,row) in enumerate(selected):
        candidates=set()
        for title in evidences[i]['titles']:candidates.update(primary.get(title,set()))
        for identity in {str(row['id']),*evidences[i]['originals']}:candidates.update(ids.get(identity,set()))
        for code in evidences[i]['isbn']:candidates.update(isbns.get(code,set()))
        for j in candidates:
            if j<=i:continue
            other_position,other=selected[j]
            a=evidences[i];b=evidences[j]
            linked=str(row['id']) in b['originals'] or str(other['id']) in a['originals'] or str(row.get('canonical_id') or '')==str(other['id']) or str(other.get('canonical_id') or '')==str(row['id'])
            same=compatible(a['authors'],b['authors']) and (bool(a['isbn']&b['isbn']) or base_title(row['title'])==base_title(other['title']))
            # A stray edition title is weaker than two separately numbered main
            # works. Cross-slot duplication needs an ID/ISBN or primary title.
            if linked or same:conflicts.extend([position,other_position])
    selected=[(p,r) for p,r in selected if p not in conflicts]
    positions={p for p,r in selected}
    valid_total=type(expected) is int and 1<=expected<=1000
    extent=expected if valid_total else max(observed,default=0)
    missing=[p for p in range(1,extent+1) if p not in positions]
    unexpected=sorted(p for p in observed if valid_total and p>expected)
    return {'selected':selected,'missing':missing,'conflicts':sorted(set(conflicts)),
        # The provider's declared total concerns the main numbered sequence.
        # Unnumbered companions remain explicit diagnostics, not invented main
        # volumes, when every declared main position is independently resolved.
        'countMatches':valid_total and positions==set(range(1,expected+1)),
        'mergedEditions':merged,'languageAlternatives':alternatives,'excludedCompilations':excluded,'corroboratedAlternatives':corroborated,
        'correctedPositions':corrected,'unpositionedCount':len(unresolved),
        'placeholderPositions':sorted({p for p in placeholders if p is not None}),
        'unpositionedPlaceholders':sum(p is None for p in placeholders),'excludedCompanions':extras,
        'unexpectedPositions':unexpected,'invalidEntries':invalid,'observedPositions':sorted(observed),'limitedPositions':limited}
