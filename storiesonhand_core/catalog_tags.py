"""Typed routing tags derived from official catalog fields, never cast or titles."""
import re
import time

FIELDS={'genre':'genreIds','origin':'originCountries','production':'productionCountries',
        'keyword':'keywordIds'}
VIDEO={'movie','tv','anime'}


def video_destination(item):
    kind=item['kind']
    if kind=='anime':return 'Anime'
    origins=set(item.get('originCountries') or [])
    by_language={'ko':{'KR','KP'},'zh':{'CN','HK','TW','MO'},'cn':{'CN','HK','TW','MO'},'ja':{'JP'}}
    regional=bool(origins and origins<=by_language.get(item.get('language'),set()))
    if kind=='tv':return 'Asian TV' if regional else 'TV Shows'
    # Without corroboration, a catalog's original-language field doesn't tell
    # us the primary dialogue of an international or multilingual movie.
    spoken=set(item.get('spokenLanguages') or [])
    if regional and spoken=={item.get('language')}:return 'Asian Movies'
    if 10751 in item.get('genreIds',[]) and item.get('certification') in ('G','PG'):return 'Kids Movies'
    return 'Movies'


def validate(value,kind):
    if not isinstance(value,list) or len(value)>8 or (value and kind not in VIDEO):
        raise ValueError('Choose up to eight catalog tags for a video folder.')
    tags=[]
    for entry in value:
        if not isinstance(entry,str) or not re.fullmatch(r'(?:genre|keyword):[1-9][0-9]{0,8}|(?:origin|production):[A-Z]{2}|(?:language|spoken):[a-z]{2,3}',entry):
            raise ValueError('Choose catalog tags such as genre:878, origin:US or language:en.')
        if entry not in tags:tags.append(entry)
    return tags


def tags(item):
    if item.get('provider')!='tmdb' or item.get('kind') not in VIDEO:return set()
    values=set()
    for key,field in FIELDS.items():
        for value in item.get(field) or []:
            if key in ('genre','keyword') and type(value) is int and 0<value<10**9:values.add(f'{key}:{value}')
            if key in ('origin','production') and isinstance(value,str) and re.fullmatch('[A-Z]{2}',value):values.add(f'{key}:{value}')
    language=item.get('language')
    if isinstance(language,str) and re.fullmatch('[a-z]{2,3}',language):values.add(f'language:{language}')
    for code in item.get('spokenLanguages') or []:
        if isinstance(code,str) and re.fullmatch('[a-z]{2,3}',code):values.add(f'spoken:{code}')
    return values


def tmdb_fields(item,row,*,detailed=False):
    fields={}
    def countries(values):
        return sorted({v for v in values if isinstance(v,str) and re.fullmatch('[A-Z]{2}',v)})
    if 'origin_country' in row:fields['originCountries']=countries(row['origin_country'] or [])
    if detailed:
        fields.setdefault('originCountries',[])
        fields['productionCountries']=countries(c.get('iso_3166_1') for c in row.get('production_countries',[]) if isinstance(c,dict))
        fields['spokenLanguages']=sorted({c['iso_639_1'] for c in row.get('spoken_languages',[]) if isinstance(c,dict)
                                         and isinstance(c.get('iso_639_1'),str) and re.fullmatch('[a-z]{2,3}',c['iso_639_1'])})
        keywords=row.get('keywords') or {}
        pairs=[(v.get('id'),v.get('name')) for v in (keywords.get('keywords') or keywords.get('results') or [])[:100] if isinstance(v,dict)]
        fields['keywordIds']=[k for k,_ in pairs if type(k) is int and k>0]
        fields['keywordNames']={str(k):n[:80] for k,n in pairs if type(k) is int and isinstance(n,str)}
        fields['routingMetadataVerified']=True
        fields['routingCheckedAt']=time.time()
    if isinstance(row.get('original_language'),str):fields['language']=row['original_language']
    return dict(item,**fields)
