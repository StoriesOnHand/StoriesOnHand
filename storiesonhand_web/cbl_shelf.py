"""Read a bounded CBL list for a reviewed, series-level shelf transfer."""
import json
import re

from defusedxml.ElementTree import fromstring
from defusedxml.common import DefusedXmlException
from xml.etree.ElementTree import ParseError


MAX_UPLOAD=32*1024
MAX_ENTRIES=200
MAX_LISTS=4
MAX_BATCH_BYTES=256 * 1024
MAX_PROOF=64 * 1024


def label(value,limit):
    return value.strip()[:limit] if isinstance(value,str) and value.isprintable() else ''


def start_year(value):
    text=str(value).strip() if type(value) in (str,int) else ''
    return text if re.fullmatch(r'[12][0-9]{3}',text) else ''


def parse(value):
    if not isinstance(value,str) or not value.strip() or len(value.encode('utf-8'))>MAX_UPLOAD:
        raise ValueError('Choose a CBL reading list under 32 KB.')
    try:
        if value.lstrip('\ufeff \r\n\t').startswith('{'):
            data=json.loads(value.lstrip('\ufeff'))
            if not isinstance(data,dict) or not isinstance(data.get('issueList'),list) or not isinstance(data.get('listDetails'),dict):
                raise ValueError('Choose a CBL reading list JSON file.')
            name=data['listDetails'].get('name')
            rows=[(r.get('seriesName'),r.get('issueNumber'),None,start_year(r.get('seriesStartYear')))
                  if isinstance(r,dict) else (None,None,None,'')
                  for r in data['issueList'][:MAX_ENTRIES+1]]
        else:
            root=fromstring(value,forbid_dtd=True)
            if root.tag!='ReadingList' or root.find('Books') is None:
                raise ValueError('Choose a CBL ReadingList file.')
            name=root.findtext('Name')
            rows=[(r.get('Series'),r.get('Number'),r.get('Volume'),'') for r in root.findall('./Books/Book')[:MAX_ENTRIES+1]]
    except (DefusedXmlException,ParseError,json.JSONDecodeError,RecursionError):
        raise ValueError('This CBL is not readable or contains unsupported markup.') from None
    if not 1<=len(rows)<=MAX_ENTRIES:
        raise ValueError('Choose a CBL list with 1 to 200 issue entries.')
    return label(name,100) or 'Imported reading list',[
        {'series':label(series,200) if isinstance(series,str) and len(series.strip())<=200 else '',
         'issue':label(issue,32),'volume':label(str(volume),16) if type(volume) in (int,str) else '',
         'startYear':year} for series,issue,volume,year in rows]
