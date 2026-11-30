"""Personal taste signals: every supplied history item counts, not only the latest."""
from collections import Counter
import re

SUBJECT_GENRES=(('science fiction',878),('fantasy',14),('romance',10749),('mystery',9648),('action',28),('drama',18),
                ('thriller',53),('horror',27),('comedy',35),('adventure',12),('crime',80))


GENRE_NAMES={28:'Action',12:'Adventure',16:'Animation',35:'Comedy',80:'Crime',99:'Documentary',18:'Drama',
             10751:'Family',14:'Fantasy',36:'History',27:'Horror',10402:'Music',9648:'Mystery',10749:'Romance',
             878:'Sci-Fi',53:'Thriller',10752:'War',37:'Western',10759:'Action & Adventure',10762:'Kids',
             10764:'Reality',10765:'Sci-Fi & Fantasy',10768:'War & Politics'}
ALIASES={10759:(10759,28,12),10765:(10765,878,14),28:(28,10759),12:(12,10759),878:(878,10765),14:(14,10765)}


def identity(item):
    if item.get('provider')=='anilist':return ('anilist',item.get('providerId'))
    return item.get('ref') or (item.get('provider'),item.get('providerId'),item.get('kind'))


def profile(history):
    genres=Counter()
    seen=set()
    for item in history:
        key=identity(item)
        if key in seen:continue
        seen.add(key)
        weight=item.get('feedback',1)
        if weight not in (-1,1):weight=1
        for genre in set(item.get('genreIds',[])):
            if type(genre) is int:genres[genre]+=weight
        subjects=' '.join(str(value).casefold() for value in item.get('subjects',[]))
        for word,genre in SUBJECT_GENRES:
            if re.search(r'\b'+re.escape(word)+r'\b',subjects):genres[genre]+=weight
    return {genre:weight for genre,weight in genres.items() if weight>0}


def rank(candidates,history,*,hide_requested=True):
    weights=profile(history)
    requested={identity(item) for item in history if item.get('feedback',1)>0}
    rejected={identity(item) for item in history if item.get('feedback')==-1}
    result=[]
    seen=set()
    for item in candidates:
        key=identity(item)
        if key in seen or key in rejected or (hide_requested and key in requested):continue
        seen.add(key)
        score=sum(weights.get(genre,0) for genre in matched_genres(item))
        result.append((score,float(item.get('rating') or 0),item))
    result.sort(key=lambda entry:(entry[0],entry[1]),reverse=True)
    return [item for _,_,item in result]


def matched_genres(item):
    matched=set()
    for genre in set(item.get('genreIds',[])):matched.update(ALIASES.get(genre,(genre,)))
    subjects=' '.join(str(value).casefold() for value in item.get('subjects',[]))
    for word,genre in SUBJECT_GENRES:
        if re.search(r'\b'+re.escape(word)+r'\b',subjects):matched.add(genre)
    return matched


def explain(items,history):
    """Per-request explanation of personal picks; never stored in shared metadata.

    ``score`` is the share of the member's three strongest genre signals that a
    title covers (100 = it matches all three). ``genres`` names the strongest
    matching interests, strongest first.
    """
    weights=profile(history)
    if not weights:return {}
    ceiling=sum(sorted(weights.values(),reverse=True)[:3])
    result={}
    for item in items:
        hits=sorted((genre for genre in matched_genres(item) if weights.get(genre,0)>0),key=lambda genre:weights[genre],reverse=True)
        score=sum(weights[genre] for genre in hits)
        if not score:continue
        names=list(dict.fromkeys(GENRE_NAMES[genre] for genre in hits if genre in GENRE_NAMES))[:2]
        result[identity(item)]={'score':min(100,round(100*score/ceiling)),'genres':names}
    return result
