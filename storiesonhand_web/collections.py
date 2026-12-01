"""Native collection metadata; complete pagination, stable IDs and honest totals."""
import json
import hashlib
from datetime import datetime,timezone

import requests

from storiesonhand_core.acquisition import normalize
from storiesonhand_core.bibliographies import bibliography
from storiesonhand_core.series_identity import reconcile_series
from storiesonhand_core.series_identity import base_title,compatible,evidence
from storiesonhand_core.reading_identity import edition_metadata,identifiers
from .catalog import CatalogUnavailable,plain,ref,destination
from .hardcover_queries import SEARCH_FIELD_OPTIONS_QUERY,SERIES_BOOKS_BY_ID_QUERY,AUTHOR_BOOKS_BY_ID_QUERY

BOOK_QUERY='''query($id:Int!){books(where:{id:{_eq:$id}},limit:1){id title alternative_titles compilation users_count release_date description cached_image cached_tags
 editions(limit:24,order_by:[{users_count:desc},{id:asc}]){title isbn_10 isbn_13 compilation language{code2 code3}}
 contributions(where:{contribution:{_eq:"Author"}}){author{id name}}
 featured_book_series{position series{id name primary_books_count}}
 book_series(where:{compilation:{_eq:false}},limit:30){position series{id name primary_books_count}}}}'''


def hardcover_search_hits(data,limit):
    """Validate the provider page before using its IDs in a follow-up catalog request."""
    result=data.get('search')
    if not isinstance(result,dict) or result.get('error'):raise CatalogUnavailable()
    raw=result.get('results')
    if isinstance(raw,str):
        try:raw=json.loads(raw)
        except (ValueError,RecursionError):raise CatalogUnavailable() from None
    hits=raw.get('hits') if isinstance(raw,dict) else raw
    if not isinstance(hits,list) or len(hits)>limit:raise CatalogUnavailable()
    documents=[]
    for hit in hits:
        if not isinstance(hit,dict):raise CatalogUnavailable()
        document=hit.get('document',hit)
        if not isinstance(document,dict):raise CatalogUnavailable()
        identity=document.get('id')
        digits=str(identity)
        if not digits.isascii() or not digits.isdigit() or len(digits)>10:raise CatalogUnavailable()
        if not 0<int(digits)<=2147483647:raise CatalogUnavailable()
        documents.append(document)
    return documents


class Collections:
    def __init__(self,config,catalog):self.config=config;self.catalog=catalog

    def hardcover(self,query,variables):
        key=self.config.get('hardcover_key','').removeprefix('Bearer ').strip()
        if not key:raise CatalogUnavailable('Connect Hardcover in Settings to find complete book series and author collections.')
        from .metadata_cache import metadata_query
        cache_key=(hashlib.sha256(key.encode()).digest(),query,json.dumps(variables,sort_keys=True))
        try:return metadata_query(cache_key,lambda:self.fetch_hardcover(key,query,variables))
        except TimeoutError:raise CatalogUnavailable('Book metadata is busy. Try again shortly.') from None

    def fetch_hardcover(self,key,query,variables):
        try:
            from .instance_settings import transport
            with requests.post('https://api.hardcover.app/v1/graphql',
                               json={'query': query, 'variables': variables},
                               headers={'Authorization': 'Bearer ' + key}, stream=True,
                               allow_redirects=False, **transport(self.config)) as response:
                if response.status_code != 200:
                    raise CatalogUnavailable()
                from .provider_response import read_json
                data = read_json(response, 8_000_000)
            if not isinstance(data, dict):
                raise CatalogUnavailable()
            if data.get('errors') or not isinstance(data.get('data'),dict):raise CatalogUnavailable()
            return data['data']
        except (requests.RequestException,ValueError,RecursionError):raise CatalogUnavailable() from None

    def book(self,row,*,kind='book',position=None,series_ref=None):
        image=row.get('cached_image') or {}
        if isinstance(image,str):
            try:image=json.loads(image)
            except ValueError:image={}
        item={'kind':kind,'provider':'hardcover','providerId':str(row['id']),'title':row['title'].strip(),
              'authors':[part['author']['name'] for part in row.get('contributions') or [] if isinstance(part,dict) and isinstance(part.get('author'),dict) and part['author'].get('name')],
              'year':str(row.get('release_date') or '')[:4],'cover':image.get('url') if isinstance(image,dict) else None,
              'description':plain(row.get('description')),'language':'en','rating':float(row.get('rating') or 0)*2}
        from .books import genre_rows
        item['subjects']=[str(value['tag']) for value in genre_rows(row.get('cached_tags')) if value.get('tag')][:40]
        item['editions']=edition_metadata(row.get('editions',[]))
        item['isbn']=sorted({code for edition in item['editions'] for code in edition.get('isbn',[])})
        item['aliases']=[t for t in (row.get('alternative_titles') or []) if isinstance(t,str) and t.strip() and t!=item['title']][:24]
        if position is not None:item['seriesPosition']=position
        if series_ref:item['seriesRef']=series_ref
        return dict(item,ref=ref(item),destination=destination(item))

    def lookup_book(self,item,*,title_only=False):
        direct=item.get('provider')=='hardcover' or item.get('metadataSource',{}).get('provider')=='hardcover'
        expected_authors=item.get('authors',[])
        wanted_titles={base_title(item['title']),*[base_title(t) for t in item.get('aliases',[])]}
        expected_isbn=identifiers(item.get('isbn',[]))
        if direct:
            identity=int(item['metadataSource']['providerId']) if item.get('metadataSource',{}).get('provider')=='hardcover' else int(item['providerId'])
            rows=self.hardcover(BOOK_QUERY,{'id':identity}).get('books',[])
        else:
            query=item['title'] if title_only else item['title']+' '+(' '.join(expected_authors[:1]))
            data=self.hardcover(SEARCH_FIELD_OPTIONS_QUERY,{'query':query,'queryType':'Book','limit':10,'page':1,
                'fields':'title,alternative_titles,author_names,series_names,isbns','weights':'3,1,2,1,1'})
            candidates=[]
            for row in hardcover_search_hits(data,10):
                authors=row.get('author_names') or []
                names=[a for a in authors if isinstance(a,str)] if isinstance(authors,list) else []
                if expected_authors and not compatible(expected_authors,names):continue
                if str(row.get('id','')).isdigit():candidates.append(int(row['id']))
            candidates=list(dict.fromkeys(candidates))[:8]
            if not candidates:return None
            # Search documents may omit an alternate title or ISBN. Fetch a
            # bounded candidate batch and validate the actual edition metadata.
            query=BOOK_QUERY.replace('$id:Int!','$ids:[Int!]!').replace('{_eq:$id}','{_in:$ids}').replace('limit:1)','limit:10)')
            rows=self.hardcover(query,{'ids':candidates}).get('books',[])
        matches=[]
        for row in rows:
            if direct and str(row.get('id'))!=str(identity):continue
            if not direct and row.get('id') not in candidates:continue
            book=self.book(row,kind=item['kind']);confirmed=evidence(row)
            if expected_authors and not compatible(expected_authors,book['authors']):continue
            if direct:return row
            primary=base_title(row['title']) in wanted_titles
            isbn_match=bool(expected_isbn & confirmed['isbn'])
            if row.get('compilation') and not (primary or isbn_match):continue
            if wanted_titles & confirmed['titles'] or isbn_match:matches.append(row)
        if len(matches)==1:return matches[0]
        if matches:
            from storiesonhand_core.series_identity import reconcile_slot
            merged,info=reconcile_slot(matches,item,item.get('language','en'))
            if merged:return merged
        return None

    def options(self,item):
        if item['kind']=='movie':
            details=self.catalog.cached(('collection-film',item['ref']),lambda:self.catalog.tmdb('movie/'+item['providerId']))
            group=details.get('belongs_to_collection')
            return [{'ref':'tmdb:collection:'+str(group['id']),'title':group['name'],'type':'movie_collection'}] if group else []
        if item['kind'] not in ('book','audiobook'):return []
        def get():
            row=self.lookup_book(item)
            if not row:return []
            options=[];featured=row.get('featured_book_series') or {}
            if featured.get('series'):
                series=featured['series'];options.append({'ref':'hardcover:series:'+str(series['id']),'title':series['name'],'type':'book_series','expectedCount':series.get('primary_books_count'),'rootProviderId':str(row['id'])})
            # Other verified memberships are useful for nested or shared-author
            # series. Do not assume a book belongs only to its featured series.
            for membership in row.get('book_series',[]):
                series=membership.get('series') or {}
                reference='hardcover:series:'+str(series.get('id'))
                if series.get('id') and not any(o['ref']==reference for o in options):
                    options.append({'ref':reference,'title':series['name'],'type':'book_series','expectedCount':series.get('primary_books_count'),'rootProviderId':str(row['id'])})
            for part in row.get('contributions',[]):
                author=part.get('author') or {}
                if author.get('id') and author.get('name'):options.append({'ref':'hardcover:author:'+str(author['id']),'title':'Books by '+author['name'],'type':'author'})
            return options
        return self.catalog.cached(('collection-options',item['ref']),get,ttl=86400)

    def resolve(self,item,key,*,preferred_language='en'):
        options=self.options(item);option=next((option for option in options if option['ref']==key),None)
        if option is None:raise ValueError('Choose a collection belonging to this title.')
        def load():
            provider,scope,identity=key.split(':');identity=int(identity)
            if provider=='tmdb':
                data=self.catalog.tmdb('collection/'+str(identity))
                if 'id' in data and data['id']!=identity:raise CatalogUnavailable()
                parts=data.get('parts',[])
                if not isinstance(parts,list) or len(parts)>1000:raise CatalogUnavailable()
                members=[];seen=set()
                for row in sorted((r for r in parts if isinstance(r,dict) and type(r.get('id')) is int),
                                  key=lambda r:(str(r.get('release_date') or '9999'),r['id'])):
                    member=self.catalog.video(row,'movie')
                    if member and member['ref'] not in seen:members.append(member);seen.add(member['ref'])
                return dict(option,members=members,expectedCount=len(members),complete=bool(members),description=plain(data.get('overview')),reason='All titles currently listed in the movie collection.')
            members=[];seen=set();expected=None;raw_count=0;exhausted=False;counts=set();entries=[]
            page_signatures=set();pages_read=0;repeated_page=False;missing_total=False;metadata_bytes=0
            # Known API page size is 25. Never equate the first page with a full series.
            for offset in range(0,1025,25):
                query=SERIES_BOOKS_BY_ID_QUERY if scope=='series' else AUTHOR_BOOKS_BY_ID_QUERY
                variables={'seriesId' if scope=='series' else 'authorId':identity,'limit':25,'offset':offset}
                data=self.hardcover(query,variables)
                roots=data.get('series' if scope=='series' else 'authors',[])
                if not roots:break
                if not isinstance(roots,list) or len(roots)!=1 or not isinstance(roots[0],dict):raise CatalogUnavailable('The source returned an ambiguous collection identity.')
                root=roots[0]
                if root.get('id') is not None and str(root['id'])!=str(identity):raise CatalogUnavailable('The source returned a different collection identity.')
                if scope=='series':
                    expected=root.get('primary_books_count');rows=root.get('book_series',[])
                else:
                    expected=root.get('contributions_aggregate',{}).get('aggregate',{}).get('count')
                    rows=root.get('contributions',[])
                if not isinstance(rows,list) or len(rows)>25:raise CatalogUnavailable('The source returned an invalid collection page.')
                pages_read+=1
                encoded=json.dumps(rows,sort_keys=True).encode();metadata_bytes+=len(encoded)
                if metadata_bytes>16*1024**2:raise CatalogUnavailable('This collection exceeds the bounded metadata budget. Choose a smaller series or author collection.')
                signature=hashlib.sha256(encoded).digest()
                if rows and signature in page_signatures:repeated_page=True;break
                page_signatures.add(signature)
                if expected is None:missing_total=True
                if expected is not None:
                    try:
                        if type(expected) is bool or float(expected)!=int(expected) or int(expected)<0:raise ValueError()
                        expected=int(expected);counts.add(expected)
                    except (ValueError,TypeError,OverflowError):raise CatalogUnavailable('The source returned an invalid collection total.') from None
                if expected is not None and expected>1000:
                    raise CatalogUnavailable('This collection exceeds the 1,000-title request limit. Choose a smaller series instead.')
                raw_count+=len(rows)
                if scope=='series':entries.extend(rows)
                else:
                    for entry in rows:
                        if not isinstance(entry,dict):raise CatalogUnavailable('The source returned an invalid author entry.')
                        row=entry.get('book') or {}
                        if not isinstance(row,dict):raise CatalogUnavailable('The source returned an invalid author work.')
                        if not row.get('id') or row.get('compilation') or str(row['id']) in seen:continue
                        if entry.get('contribution') not in (None,'Author'):continue
                        seen.add(str(row['id']));members.append(self.book(row,kind=item['kind']))
                        if len(members)>1000:raise CatalogUnavailable('This collection exceeds the 1,000-title request limit.')
                if len(rows)<25:exhausted=True;break
            reconciliation=None
            root_outside_main=False
            if scope=='series':
                reconciliation=reconcile_series(entries,item,expected,preferred_language)
                confirmation=None
                if reconciliation['conflicts'] or reconciliation['missing'] or reconciliation['unpositionedCount']:
                    confirmation=self.corroborate(option,item,preferred_language)
                    if confirmation:
                        reconciliation=reconcile_series(entries,item,expected,preferred_language,confirmation['slots'])
                for position,row in reconciliation['selected']:
                    member=self.book(row,kind=item['kind'],position=position,series_ref=key)
                    # Preserve an existing canonical root under either metadata provider.
                    if str(row['id'])==option.get('rootProviderId') or normalize(member['title'])==normalize(item['title']) and set(map(normalize,member['authors']))==set(map(normalize,item.get('authors',[]))):
                        aliases=list(dict.fromkeys([*item.get('aliases',[]),member['title'],*member['aliases']]))
                        member=dict(item,seriesPosition=position,seriesRef=key,editions=member['editions'],isbn=sorted(identifiers(item.get('isbn',[]))|identifiers(member.get('isbn',[]))),aliases=[t for t in aliases if t!=item['title']])
                    members.append(member)
                complete=exhausted and not missing_total and len(counts)==1 and not reconciliation['conflicts'] and reconciliation['countMatches']
                source_id=option.get('rootProviderId') or (item.get('metadataSource',{}).get('providerId') if item.get('metadataSource',{}).get('provider')=='hardcover' else item.get('providerId') if item.get('provider')=='hardcover' else None)
                root_positions=[]
                for entry in entries:
                    if str((entry.get('book') or {}).get('id'))!=str(source_id):continue
                    try:
                        p=float(entry.get('position'))
                        if type(entry.get('position')) is not bool and 0<=p<=1000:root_positions.append(p>=1 and p.is_integer())
                    except (ValueError,TypeError,OverflowError):pass
                root_selected=any(str(row['id'])==str(source_id) for _,row in reconciliation['selected'])
                root_outside_main=bool(root_positions) and not any(root_positions) and not root_selected
                if root_outside_main:complete=False
            else:
                members.sort(key=lambda member:(member.get('year') or '9999',member['title']))
                complete=exhausted and not missing_total and len(counts)==1 and expected is not None and raw_count==expected
                expected=len(members) if complete else None
            diagnostics=[]
            def diagnose(code,message,*,positions=None,count=None,level='warning'):
                entry={'code':code,'message':message,'level':level}
                if positions:entry['positions']=positions
                if count is not None:entry['count']=count
                diagnostics.append(entry)
            if not exhausted:diagnose('pagination-repeated' if repeated_page else 'pagination-incomplete','The source repeated a catalog page; later titles could not be verified.' if repeated_page else 'Not every catalog page was verified. Known titles are shown without a completion claim.')
            if missing_total or not counts:diagnose('unknown-total','The source does not report a consistent known total. Interior gaps can be identified, but an unknown final volume is not invented.')
            if len(counts)>1:diagnose('conflicting-totals','The source reported different totals across its pages: '+', '.join(map(str,sorted(counts)))+'.')
            if reconciliation:
                missing=reconciliation['missing'];conflicts=reconciliation['conflicts'];placeholders=reconciliation['placeholderPositions']
                unresolved=[{'position':p,'state':'conflicting' if p in conflicts else 'placeholder' if p in placeholders else 'missing'} for p in sorted(set(missing)|set(conflicts))]
                if missing:diagnose('missing-volumes','No unique published work was verified for the listed volume positions.',positions=missing)
                if conflicts:diagnose('conflicting-volumes','Different works or repeated work identities compete for the listed positions; popularity never selects a winner.',positions=conflicts)
                if placeholders or reconciliation['unpositionedPlaceholders']:diagnose('unpublished-placeholders','Untitled or forthcoming placeholders are not acquired as published volumes.',positions=placeholders,count=len(placeholders)+reconciliation['unpositionedPlaceholders'])
                if reconciliation['unpositionedCount']:diagnose('unpositioned-works','Some works have no verified main-sequence position and could not be matched uniquely to a known volume.',count=reconciliation['unpositionedCount'])
                if reconciliation['unexpectedPositions']:diagnose('positions-outside-total','Numbered source records extend beyond its declared total.',positions=reconciliation['unexpectedPositions'])
                if reconciliation['invalidEntries']:diagnose('invalid-source-records','Some source records lack a usable work identity or title.',count=reconciliation['invalidEntries'])
                if reconciliation['limitedPositions']:diagnose('ambiguous-candidate-limit','Too many competing editions occupy one source volume position; no exhaustive fuzzy scan or popularity guess was attempted.',positions=reconciliation['limitedPositions'])
                if reconciliation['correctedPositions']:diagnose('corroborated-positions','Title and author evidence from the corroborating source repaired missing or inconsistent volume positions.',count=reconciliation['correctedPositions'],level='info')
                if root_outside_main:diagnose('outside-main-sequence','This title is a prequel or companion outside the main numbered sequence; the main novels do not establish a complete collection for it.')
            else:unresolved=[]
            result=dict(option,members=members,expectedCount=int(expected) if expected else None,complete=complete and bool(members),
                missingPositions=reconciliation['missing'] if reconciliation else [],
                conflictingPositions=reconciliation['conflicts'] if reconciliation else [],catalogSource=key,
                reconciliation={k:v for k,v in (reconciliation or {}).items() if k not in ('selected','missing','conflicts')},
                rootOutsideMainSequence=root_outside_main,
                diagnostics=diagnostics,unresolvedVolumes=unresolved,
                sourceEvidence={'provider':'hardcover','declaredCounts':sorted(counts),'pagesRead':pages_read,'paginationComplete':exhausted,
                                'reportedEntries':raw_count,'mainPositions':[p for p,_ in reconciliation['selected']] if reconciliation else [],
                                'totalVerified':bool(complete and members)},
                checkedAt=datetime.now(timezone.utc).isoformat(),
                reason='The source’s main numbered volumes are resolved; companion stories are separate.' if complete else 'This title is outside the source’s main numbered sequence. Main novels are shown, but a full collection is not verified.' if root_outside_main else 'The source does not verify a complete collection. Known titles are shown; no full-series completion is claimed.')
            if scope=='series' and confirmation:result['confirmationSource']=confirmation['source']
            # Optional provenance only: this must never choose members, override
            # a count, or turn an incomplete generic result into a complete one.
            audit=bibliography(item,option) if scope=='series' else None
            if audit and complete and [normalize(m['title']) for m in members]==[normalize(t) for t in audit['titles']]:
                result.update(bibliographySource=audit['source'],bibliographyVerifiedAt=audit['verifiedAt'])
            return result
        return self.catalog.cached(('collection-plan-v3',item['ref'],key,preferred_language),load,ttl=1800)

    def corroborate(self,option,item,language):
        if not self.config.get('hardcover_key'):return None
        def load():
            from .series_confirmation import SeriesConfirmation
            try:return SeriesConfirmation().resolve(option['title'],item,language)
            except (requests.RequestException,ValueError,TypeError,KeyError):return None
        return self.catalog.cached(('series-confirmation',option['ref'],item['ref'],language),load,ttl=300)
