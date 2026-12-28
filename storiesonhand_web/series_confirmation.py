"""Bounded public Wikidata corroboration for ambiguous series slots.

No private accounts, paths, credentials or library history are transmitted.
Missing/outage data never selects a rival or manufactures a missing volume.
"""
import re
import requests
from storiesonhand_core.series_identity import base_title,evidence,compatible

API='https://www.wikidata.org/w/api.php'


def values(entity,property):
    for claim in entity.get('claims',{}).get(property,[]):
        if claim.get('rank')=='deprecated':continue
        value=claim.get('mainsnak',{}).get('datavalue',{}).get('value')
        yield claim,value


def titles(entity):
    result=[v['value'] for v in entity.get('labels',{}).values() if isinstance(v,dict) and v.get('value')]
    result.extend(v['value'] for entries in entity.get('aliases',{}).values() for v in entries if v.get('value'))
    return list(dict.fromkeys(result))[:80]


def entity_ids(entity,property):
    return [v['id'] for claim,v in values(entity,property) if isinstance(v,dict) and re.fullmatch(r'Q\d+',v.get('id',''))]


class SeriesConfirmation:
    def __init__(self):self.calls=0

    def request(self,**params):
        self.calls+=1
        if self.calls>3:raise ValueError('Corroboration request budget exceeded')
        response=requests.get(API,params={'format':'json','maxlag':5,**params},
            headers={'User-Agent':'Stories on Hand/0.1 (self-hosted bibliographic series reconciliation)','Accept-Encoding':'gzip,deflate'},
            timeout=(2,5),allow_redirects=False)
        if response.status_code!=200 or len(response.content)>4_000_000:raise ValueError('Corroboration unavailable')
        data=response.json()
        if data.get('error'):raise ValueError('Corroboration unavailable')
        return data

    def entities(self,ids,language):
        ids=list(dict.fromkeys(v for v in ids if re.fullmatch(r'Q\d+',v)))
        if not ids or len(ids)>50:raise ValueError('Entity request limit exceeded')
        return self.request(action='wbgetentities',ids='|'.join(ids),props='labels|aliases|claims',languages='|'.join(dict.fromkeys([language,'en','mul'])),languagefallback=1).get('entities',{})

    def resolve(self,title,origin,language='en'):
        search=self.request(action='wbsearchentities',search=str(title)[:200],language='en',type='item',limit=5).get('search',[])
        candidates=[r['id'] for r in search if base_title(r.get('label',''))==base_title(title) and re.fullmatch(r'Q\d+',r.get('id',''))]
        if not candidates:return None
        roots=self.entities(candidates,language);ids=[];usable={}
        for key,root in roots.items():
            author_ids=entity_ids(root,'P50');parts=entity_ids(root,'P527')
            if not author_ids or not parts:continue
            usable[key]=(root,author_ids,parts);ids.extend(author_ids+parts)
        if not usable:return None
        entities=self.entities(ids,language);matches=[]
        origin_titles=evidence({'title':origin['title'],'alternative_titles':origin.get('aliases',[]),'editions':origin.get('editions',[])})['titles']
        for series_id,(root,author_ids,parts) in usable.items():
            author_names=[name for identity in author_ids for name in titles(entities.get(identity,{}))]
            if not compatible(origin.get('authors',[]),author_names):continue
            slots={};ambiguous=set();root_found=False
            for claim,value in values(root,'P527'):
                if not isinstance(value,dict):continue
                identity=value.get('id');book=entities.get(identity,{})
                names=titles(book)
                if not names:continue
                book_author_ids=entity_ids(book,'P50')
                if book_author_ids and not set(book_author_ids).intersection(author_ids):continue
                book_authors=[name for author in book_author_ids for name in titles(entities.get(author,{}))] or author_names
                ordinals=[v.get('datavalue',{}).get('value') for v in claim.get('qualifiers',{}).get('P1545',[])]
                for statement,parent in values(book,'P179'):
                    if isinstance(parent,dict) and parent.get('id')==series_id:
                        ordinals.extend(v.get('datavalue',{}).get('value') for v in statement.get('qualifiers',{}).get('P1545',[]))
                positions={int(str(v)) for v in ordinals if re.fullmatch(r'[1-9]\d{0,2}',str(v))}
                if len(positions)!=1:continue
                position=positions.pop()
                if position in slots and slots[position]['id']!=identity:ambiguous.add(position);continue
                slots[position]={'id':identity,'titles':names,'authors':book_authors}
                if origin_titles & {base_title(t) for t in names}:root_found=True
            for position in ambiguous:slots.pop(position,None)
            if root_found and slots:matches.append({'slots':slots,'source':'https://www.wikidata.org/wiki/'+series_id})
        return matches[0] if len(matches)==1 else None
