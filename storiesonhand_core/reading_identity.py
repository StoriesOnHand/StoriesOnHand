"""Native work/edition evidence and reading profiles.

Original Stories on Hand implementation. Design reference: Chaptarr's separation of
works, editions and recordings; no Chaptarr implementation is copied here.
Unknown evidence never becomes a verified identifier or a complete recording.
"""
import json
from contextlib import nullcontext
import re
import unicodedata


def words(value):
    text=unicodedata.normalize('NFKD',str(value or '')).casefold()
    return ' '.join(re.findall(r'[^\W_]+',''.join(c for c in text if not unicodedata.combining(c))))


def isbn(value):
    value=re.sub(r'[^0-9X]','',str(value or '').upper().removeprefix('URN:ISBN:'))
    if len(value)==10 and value[:9].isdigit() and (value[-1].isdigit() or value[-1]=='X'):
        if sum((10-i)*(10 if c=='X' else int(c)) for i,c in enumerate(value))%11:return None
        base='978'+value[:9]
        return base+str((-sum(int(c)*(1 if i%2==0 else 3) for i,c in enumerate(base)))%10)
    if len(value)==13 and value.isdigit() and value.startswith(('978','979')):
        return value if sum(int(c)*(1 if i%2==0 else 3) for i,c in enumerate(value))%10==0 else None
    return None


def identifiers(value):
    if not isinstance(value,(list,tuple,set)):value=[value]
    return {code for v in value if (code:=isbn(v))}


def person_matches(expected,actual):
    """Full surname plus compatible given names/initials; surname alone is weak."""
    def parts(value):
        value=str(value or '')
        if value.count(',')==1:
            surname,given=value.split(',',1);value=given+' '+surname
        return words(value).split()
    a=parts(expected);b=parts(actual)
    if a and b and a[-1]!=b[-1] and a[-1]==b[0]:b=b[1:]+b[:1]
    if not a or not b or a[-1]!=b[-1]:return False
    if len(a)==1 or len(b)==1:return a==b
    if all(len(t)==1 for t in a[:-1]) and ''.join(a[:-1])==''.join(b[:-1]):return True
    return all(x==y or len(x)==1 and y.startswith(x) or len(y)==1 and x.startswith(y) for x,y in zip(a[:-1],b[:-1]))


def author_in_release(author,title):
    tokens=words(title).split();name=words(author).split()
    if not name:return False
    if len(name)==1:return name[0] in tokens
    for i,token in enumerate(tokens):
        if token!=name[-1]:continue
        # Normal order, reversed 'Surname, Given', and punctuated initials.
        candidates=[' '.join(tokens[max(0,i-length):i+1]) for length in range(1,len(name))]
        candidates+=[' '.join(tokens[i+1:i+len(name)]+[token])]
        if any(person_matches(author,candidate) for candidate in candidates):return True
    return False


def wanted(item):
    return item.get('wantedEdition') if isinstance(item.get('wantedEdition'),dict) else {}


class EditionRequests:
    """Request-scoped edition intent; never change another subscriber's job."""
    def __init__(self,db):
        self.db=db
        db.execute('CREATE TABLE IF NOT EXISTS request_reading_edition(request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,definition TEXT NOT NULL)')

    def get(self,request_id):
        row=self.db.execute('SELECT definition FROM request_reading_edition WHERE request_id=?',(request_id,)).fetchone()
        return json.loads(row[0]) if row else {}

    def save(self,request_id,body,*,commit=True):
        if not isinstance(body,dict) or set(body)-{'isbn','narrators','production','durationSeconds','trackCount'}:raise ValueError('Check the edition preferences.')
        definition={}
        for key in ('isbn','narrators'):
            values=body.get(key,[])
            if not isinstance(values,list) or len(values)>8 or any(not isinstance(v,str) or not v.strip() or len(v)>150 for v in values):raise ValueError('Check the edition identifiers or narrators.')
            if key=='isbn':
                if any(isbn(v) is None for v in values):raise ValueError('Enter a valid ISBN-10 or ISBN-13.')
                values=sorted(identifiers(values))
            else:values=list(dict.fromkeys(v.strip() for v in values))
            if values:definition[key]=values
        if body.get('production'):
            if body['production'] not in ('standard','dramatized','any'):raise ValueError('Choose a recording type.')
            definition['production']=body['production']
        for key,maximum in (('durationSeconds',7*86400),('trackCount',300)):
            if key in body:
                value=body[key]
                if type(value) is not int or not 1<=value<=maximum:raise ValueError('Check the recording duration or track count.')
                definition[key]=value
        with self.db if commit else nullcontext():self.db.execute('INSERT INTO request_reading_edition VALUES(?,?) ON CONFLICT(request_id) DO UPDATE SET definition=excluded.definition',(request_id,json.dumps(definition)))
        return definition

    def scope(self,request_id):
        import hashlib
        edition=self.get(request_id)
        return 'reading:'+hashlib.sha256(json.dumps(edition,sort_keys=True).encode()).hexdigest() if edition else ''


def requested_isbns(item):
    edition=wanted(item)
    return identifiers(edition.get('isbn',[])) if edition else identifiers(item.get('isbn',[]))


def formats(title):
    return [fmt for fmt in ('epub','pdf','cbz','m4b','mp3','flac') if re.search(r'(?<!\w)'+fmt+r'(?!\w)',str(title).casefold())]


DEFAULTS={'book':{'formats':['epub','pdf'],'maximumGB':2},
          'audiobook':{'formats':['m4b','mp3','flac'],'maximumGB':8,'allowAbridged':False,'production':'standard','convertM4b':False}}


class ReadingProfiles:
    def __init__(self,db):
        self.db=db
        db.execute('CREATE TABLE IF NOT EXISTS reading_profile(kind TEXT PRIMARY KEY,definition TEXT NOT NULL)')

    def all(self):
        stored={row[0]:json.loads(row[1]) for row in self.db.execute('SELECT kind,definition FROM reading_profile')}
        return {kind:{**definition,**stored.get(kind,{})} for kind,definition in DEFAULTS.items()}

    def save(self,kind,definition):
        if kind not in DEFAULTS or not isinstance(definition,dict):raise ValueError('Choose books or audiobooks.')
        keys=set(DEFAULTS[kind])
        if kind=='audiobook' and set(definition)==keys-{'convertM4b'}:
            definition=dict(definition,convertM4b=self.all()[kind]['convertM4b'])
        if set(definition)!=keys:raise ValueError('Check the reading profile settings.')
        allowed=DEFAULTS[kind]['formats'];ordered=definition['formats']
        if not isinstance(ordered,list) or not ordered or any(not isinstance(f,str) or f not in allowed for f in ordered) or len(set(ordered))!=len(ordered):raise ValueError('Choose supported formats in preference order.')
        maximum=definition['maximumGB']
        if type(maximum) not in (float,int) or not .01<=maximum<=32:raise ValueError('Set a size limit between 0.01 and 32 GB.')
        if kind=='audiobook' and (type(definition['allowAbridged']) is not bool or definition['production'] not in ('standard','dramatized','any')):raise ValueError('Choose the audiobook recording preference.')
        if kind=='audiobook' and (type(definition['convertM4b']) is not bool or definition['convertM4b'] and ordered[0]!='m4b'):
            raise ValueError('Choose M4B as the preferred format before enabling conversion.')
        with self.db:self.db.execute('INSERT INTO reading_profile VALUES(?,?) ON CONFLICT(kind) DO UPDATE SET definition=excluded.definition',(kind,json.dumps(definition)))


def assess_reading(release,item):
    kind=item['kind'];profile={**DEFAULTS[kind],**item.get('_readingProfile',{})};edition=wanted(item)
    text=words(release.get('title'));reasons=[];identity=True;safe=True;score=0
    actual=identifiers(release.get('isbn',[]));expected=requested_isbns(item)
    # Only explicit ISBN markers or provider fields are identity evidence.
    for code in re.findall(r'\bisbn(?:-1[03])?\s*[:= -]?\s*([0-9][0-9Xx -]{8,23}[0-9Xx])',str(release.get('title','')),re.I):
        actual.update(identifiers(code))
    if actual and expected:
        if actual.isdisjoint(expected) and edition:reasons.append('ISBN identifies a different edition');identity=False;safe=False
        elif actual & expected:score+=100
    authors=item.get('authors') or []
    if authors and not any(author_in_release(author,release.get('title','')) for author in authors) and not (actual & expected):
        reasons.append('Author is not confirmed');identity=False
    present=formats(release.get('title',''));matching=[f for f in present if f in profile['formats']]
    if present and not matching:reasons.append('Format is outside the reading profile')
    if matching:score+=60-10*min(profile['formats'].index(f) for f in matching)
    if re.search(r'\b(?:mobi|azw3?|cbr)\b',text) and not matching:
        reasons.append('This reading format is not supported yet');safe=False
    if not 0<int(release.get('size') or 0)<=profile['maximumGB']*1024**3:reasons.append('Outside the reading profile size limit')
    if kind=='audiobook':
        abridged=bool(re.search(r'\babridged\b',text))
        production='dramatized' if re.search(r'\b(?:dramatized|dramatised|graphic audio|graphicaudio|full cast|radio drama)\b',text) else 'standard'
        desired=edition.get('production',profile['production'])
        if abridged and not profile['allowAbridged']:reasons.append('Abridged recording is outside the audiobook profile');safe=False
        if desired!='any' and production!=desired:reasons.append('Recording type does not match the audiobook preference');safe=False
        narrators=edition.get('narrators',[])
        if narrators and not all(author_in_release(n,release.get('title','')) for n in narrators):reasons.append('Requested narrator is not confirmed');safe=False
        if narrators and not reasons:score+=40
        if 'unabridged' in text:score+=15
    return {'reasons':reasons,'identity':identity,'safe':safe,'score':score,'evidence':{'isbnMatched':bool(actual & expected),'formats':present,'editionPinned':bool(edition)}}


def validate_package(metadata,item):
    """Verify internal metadata, not just the release/file name."""
    from .languages import language
    preferred=item.get('_language',{}).get('language') or language(item.get('language')) or 'en'
    edition_titles=[e['title'] for e in item.get('editions',[]) if e.get('title') and e.get('language')==preferred]
    actual=words(metadata.get('title'));titles=[item.get('title'),*item.get('aliases',[]),*edition_titles]
    allowed={words(t) for t in titles if t}
    if item.get('subtitle'):allowed.update(words(str(t)+' '+item['subtitle']) for t in titles if t)
    # A small explicit suffix is harmless; a sequel title is not.
    if actual not in allowed and re.sub(r'\s+(?:a novel|a novella|an? ebook)$','',actual) not in allowed:raise ValueError('Book metadata title does not match the requested work.')
    expected=item.get('authors') or [];creators=metadata.get('authors') or []
    if expected and creators and not any(person_matches(a,b) for a in expected for b in creators):raise ValueError('Book metadata author does not match the requested work.')
    expected=requested_isbns(item);actual=identifiers(metadata.get('isbn',[]))
    # Work-level ISBN lists are partial provider samples. Only an explicit
    # wanted edition can require membership in that particular ISBN set.
    if wanted(item) and expected and not expected.intersection(actual):raise ValueError('Book metadata ISBN does not match the requested edition or is missing.')


def validate_audio_set(records,item):
    """Check the whole recording together, allowing legitimate multi-file books."""
    edition=wanted(item);expected_duration=edition.get('durationSeconds')
    if sum(float(data.get('format',{}).get('duration') or 0) for data in records)<30:raise ValueError('Audiobook recording is too short.')
    if isinstance(expected_duration,(int,float)) and expected_duration>0:
        duration=sum(float(data.get('format',{}).get('duration') or 0) for data in records)
        if not .85*expected_duration<=duration<=1.15*expected_duration:raise ValueError('Audiobook duration indicates a partial or different recording.')
    total=edition.get('trackCount')
    if type(total) is int and total>0 and len(records)!=total:raise ValueError('Audiobook tracks are incomplete.')
    discs={};disc_totals=set();disc_numbers=set()
    for data in records:
        tags={str(k).casefold():v for k,v in data.get('format',{}).get('tags',{}).items()}
        # Audiobook artist tags often name the narrator rather than the author.
        if tags.get('album'):validate_package({'title':tags['album']},item)
        track=re.fullmatch(r'([0-9]{1,3})/([0-9]{1,3})',str(tags.get('track','')))
        disc=re.fullmatch(r'([0-9]{1,3})(?:/([0-9]{1,3}))?',str(tags.get('disc') or '1'))
        if disc:
            number=int(disc[1]);disc_numbers.add(number)
            if disc[2]:disc_totals.add(int(disc[2]))
        else:number=1
        discs.setdefault(number,[]).append((int(track[1]),int(track[2])) if track else None)
    if disc_totals and (len(disc_totals)!=1 or disc_numbers!=set(range(1,next(iter(disc_totals))+1))):raise ValueError('Audiobook discs are incomplete.')
    for tracks in discs.values():
        if tracks and all(t is not None for t in tracks):
            totals={t[1] for t in tracks}
            if len(totals)!=1 or next(iter(totals))!=len(tracks) or {t[0] for t in tracks}!=set(range(1,len(tracks)+1)):
                raise ValueError('Audiobook track metadata is missing or duplicates a part.')


def edition_metadata(rows):
    """Retain bounded provider evidence without inventing format or language."""
    from .languages import language
    result=[];seen=set()
    for row in rows[:100]:
        if not isinstance(row,dict):continue
        if row.get('compilation'):continue
        codes=identifiers([row.get('isbn_10'),row.get('isbn_13')])
        title=str(row.get('title') or '')[:500]
        lang=row.get('language') or {}
        code=language(lang.get('code2') or lang.get('code3')) if isinstance(lang,dict) else language(lang)
        key=(tuple(sorted(codes)),title,code)
        if key in seen or not any(key):continue
        seen.add(key);result.append({'isbn':sorted(codes),'title':title,'language':code})
    return result
