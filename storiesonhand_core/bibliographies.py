"""Optional publisher provenance; never used to select series members.

These are public bibliographic facts, not download or availability records.
The generic resolver works independently of these records. Never synthesize
provider IDs, infer unlisted volumes, or apply provenance
to an unrelated author/series. New records require a primary-source review.
"""
from .reading_identity import words,person_matches

PUBLISHER_SERIES={
    'hardcover:series:2716':{
        'title':'House of Night',
        'authors':['P. C. Cast','Kristin Cast'],
        'titles':['Marked','Betrayed','Chosen','Untamed','Hunted','Tempted',
                  'Burned','Awakened','Destined','Hidden','Revealed','Redeemed'],
        'source':'https://us.macmillan.com/books/9781466882591/thehouseofnightseriesbooks112/',
        'verifiedAt':'2026-11-27',
    },
}


def bibliography(item,option):
    record=PUBLISHER_SERIES.get(option.get('ref'))
    if not record or words(option.get('title'))!=words(record['title']):return None
    if words(item.get('title')) not in {words(t) for t in record['titles']}:return None
    if not any(person_matches(a,b) for a in item.get('authors',[]) for b in record['authors']):return None
    return record
