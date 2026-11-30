"""Lazy bibliographic artwork recovery; never alter work identities or library files."""
import re
from storiesonhand_core.reading_identity import identifiers,person_matches,words
from storiesonhand_core.series_identity import base_title,compatible
from .catalog import CatalogUnavailable
from .public_imports import allowed_url

COVER_HOSTS=('assets.hardcover.app','images.hardcover.app','cdn.hardcover.app','covers.openlibrary.org')

def author_names(values):
    # Imported download history can store several credits in one string. Keep
    # the original too: "Surname, Given" must still match as one person's name.
    originals=[value.strip() for value in values if isinstance(value,str) and value.strip()][:32]
    parts=[part.strip() for value in originals for part in re.split(r';|,|\s+and\s+|\s+&\s+',value) if part.strip()]
    return list(dict.fromkeys(parts+originals))[:64]

def verified_authors(expected,actual):
    for credit in expected:
        for group in re.split(r';|\s+and\s+|\s+&\s+',credit):
            parts=[part.strip() for part in group.split(',') if part.strip()]
            if len(parts)<2:
                if any(person_matches(group,name) for name in actual):return True
                continue
            # Treat an intact comma form as one inverted name only when all
            # name tokens are present; loose prefix matching can combine two people.
            if any(len(words(group).split())==len(words(name).split()) and person_matches(group,name) for name in actual):return True
            if all(len(words(part).split())>=2 for part in parts) and compatible(parts,actual):return True
            # A mixed mononym/full-name credit is only verified when the
            # provider confirms every contributor, never just a surname fragment.
            used=set()
            for part in parts:
                found=next((i for i,name in enumerate(actual) if i not in used and person_matches(part,name)),None)
                if found is None:break
                used.add(found)
            else:return True
    return False

def book_cover(item,collections,catalog,*,authorize=lambda:True):
    def permitted():
        if not authorize():raise PermissionError()
    candidate=dict(item,authors=author_names(item.get('authors',[])))
    expected_credits=item.get('authors',[])
    direct=item.get('provider')=='hardcover' or item.get('metadataSource',{}).get('provider')=='hardcover'
    if not direct and not candidate['authors'] and not identifiers(item.get('isbn',[])):return None
    matched=None
    try:
        permitted()
        matched=collections.lookup_book(candidate)
        if matched is None and not direct:
            permitted();matched=collections.lookup_book(candidate,title_only=True)
    except CatalogUnavailable:pass
    if matched:
        book=collections.book(matched,kind=item['kind'])
        isbn_match=bool(identifiers(item.get('isbn',[])) & identifiers(book.get('isbn',[])))
        if not direct and not (isbn_match or verified_authors(item.get('authors',[]),book.get('authors',[]))):matched=None
    if matched:
        cover=book.get('cover')
        if cover:return cover if allowed_url(cover,COVER_HOSTS) else None
        candidate=book;expected_credits=book.get('authors',[])
    if not hasattr(catalog,'openlibrary_search'):return None
    permitted()
    try:rows=catalog.openlibrary_search(candidate['title'],item['kind'])
    except CatalogUnavailable:return None
    expected=identifiers(candidate.get('isbn',[]));matches={}
    titles={base_title(candidate['title']),*[base_title(title) for title in candidate.get('aliases',[])]}
    for row in rows:
        isbn_match=bool(expected & identifiers(row.get('isbn',[])))
        title_match=bool(titles & {base_title(row['title']),*[base_title(title) for title in row.get('aliases',[])]})
        if not (isbn_match or title_match and verified_authors(expected_credits,row.get('authors',[]))):continue
        cover=row.get('cover')
        if isinstance(cover,str) and allowed_url(cover,('covers.openlibrary.org',)):matches[row['ref']]=cover
    return next(iter(matches.values())) if len(matches)==1 else None
