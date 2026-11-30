"""Native book discovery, resilient provider fallback, and conservative formats."""
import json
import re

from .catalog import CatalogUnavailable
from .collections import Collections
from .hardcover_queries import SEARCH_FIELD_OPTIONS_QUERY


FIELDS='''id title release_date description rating cached_image cached_tags
  editions(limit:24){isbn_10 isbn_13 title compilation language{code2 code3}}
  contributions(where:{contribution:{_eq:"Author"}}){author{name}}
  featured_book_series{position series{id name primary_books_count}}'''
QUERY='query($where:books_bool_exp!,$limit:Int!,$offset:Int!){books(where:$where,limit:$limit,offset:$offset,order_by:[{users_count:desc},{id:asc}]){'+FIELDS+'}}'


def genre_rows(value):
    if isinstance(value,str):
        try:value=json.loads(value)
        except ValueError:return []
    if isinstance(value,dict):value=value.get('Genre',[])
    if not isinstance(value,list):return []
    return [row if isinstance(row,dict) else {'tag':row,'count':1} for row in value if isinstance(row,(str,dict))]


def illustrated_format(value):
    rows=genre_rows(value);highest=max([int(row.get('count') or 0) for row in rows]+[0])
    # A stray community tag on a novel must not turn it into a comic.
    labels={str(row.get('tag','')).casefold() for row in rows if int(row.get('count') or 0)>=max(3,highest*.75)}
    if labels.intersection({'manga','manhwa','manhua'}):return 'manga'
    if labels.intersection({'comics','graphic novels','comics & graphic novels','graphic novel','comic books','comic strips'}):return 'comic'
    return None


class Books:
    def __init__(self,config,catalog):self.config=config;self.catalog=catalog;self.api=Collections(config,catalog)

    def search(self,query,kind):
        topic=re.fullmatch(r'subject:(?:"([^"]+)"|([^\s]+))',query)
        if topic:
            return self.browse(kind,topic.group(1) or topic.group(2))
        variables={'query':query,'queryType':'Book','limit':24,'page':1,
                   'fields':'title,alternative_titles,author_names,series_names,isbns','weights':'3,1,2,1,1'}
        result=self.api.hardcover(SEARCH_FIELD_OPTIONS_QUERY,variables).get('search') or {}
        raw=result.get('results')
        if raw is None:raise CatalogUnavailable()
        if isinstance(raw,str):
            try:raw=json.loads(raw)
            except ValueError:raise CatalogUnavailable() from None
        hits=raw.get('hits',[]) if isinstance(raw,dict) else raw if isinstance(raw,list) else []
        ids=list(dict.fromkeys(int(row.get('document',row)['id']) for row in hits if str(row.get('document',row).get('id','')).isdigit()))
        if not ids:return []
        rows=self.catalog.cached(('hardcover-records',tuple(ids)),lambda:self.records({'id':{'_in':ids}},24),ttl=900)
        positions={identity:i for i,identity in enumerate(ids)}
        return self.items(sorted(rows,key=lambda row:positions.get(row['id'],999)),kind)

    def browse(self,kind,topic='fiction',*,limit=24,page=1):
        where={'canonical_id':{'_is_null':True},'state':{'_eq':'normalized'}}
        if kind=='comic':
            where['_or']=[{'cached_tags':{'_contains':{'Genre':[{'tag':name}]}}} for name in ('Comics','Graphic Novels','Comics & Graphic Novels')]
        elif topic!='fiction':
            names={'science fiction':['Science Fiction','Sci-fi'],'sci-fi':['Science Fiction','Sci-fi']}.get(topic.casefold(),[topic.title()])
            where['_or']=[{'cached_tags':{'_contains':{'Genre':[{'tag':name}]}}} for name in names]
        batch=max(limit*3,72) if kind=='comic' else max(limit,32)
        key=('hardcover-browse-v2','comic' if kind=='comic' else 'book','comics' if kind=='comic' else topic,limit,page)
        rows=self.catalog.cached(key,lambda:self.records(where,batch,offset=(page-1)*batch),ttl=900)
        return self.items(rows,kind)[:limit]

    def records(self,where,limit,offset=0):
        rows=self.api.hardcover(QUERY,{'where':where,'limit':limit,'offset':offset}).get('books')
        if not isinstance(rows,list):raise CatalogUnavailable()
        return rows

    def items(self,rows,kind):
        result=[]
        for row in rows:
            form=illustrated_format(row.get('cached_tags'))
            if kind=='comic' and form!='comic':continue
            if kind!='comic' and form is not None:continue
            item=self.api.book(row,kind=kind)
            item['isbn']=list(dict.fromkeys(str(value) for edition in row.get('editions',[]) if not edition.get('compilation') for value in (edition.get('isbn_13'),edition.get('isbn_10')) if value))
            from storiesonhand_core.reading_identity import edition_metadata
            item['editions']=edition_metadata(row.get('editions',[]))
            item['workRef']='hardcover:work:'+str(row['id'])
            featured=row.get('featured_book_series') or {};series=featured.get('series') or {}
            if series.get('id'):item['seriesRef']='hardcover:series:'+str(series['id']);item['seriesTitle']=series.get('name')
            result.append(item)
        return result
