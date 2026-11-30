"""Bounded native movie-cut evidence; an unlabelled copy is not theatrical proof."""
import re
from .acquisition import normalize

EDITIONS={'any':'Any edition','theatrical':'Theatrical','extended':'Extended Edition',
          'directors':'Director\'s Cut','unrated':'Unrated','uncut':'Uncut','imax':'IMAX',
          'ultimate':'Ultimate Edition','final':'Final Cut','redux':'Redux','special':'Special Edition'}
PATTERNS={'theatrical':r'\btheatrical(?: cut| edition)?\b','extended':r'\bextended(?: cut| edition)?\b',
          'directors':r'\bdirector(?: s|s)? cut\b','unrated':r'\bunrated\b','uncut':r'\buncut\b',
          'imax':r'\bimax\b','ultimate':r'\bultimate(?: cut| edition)?\b','final':r'\bfinal cut\b',
          'redux':r'\bredux\b','special':r'\bspecial edition\b'}


def info(name,item=None,declared=None):
    text=normalize(str(name)[:2000]);item=item or {}
    titles=sorted({normalize(t) for t in [item.get('title',''),*item.get('aliases',[])] if isinstance(t,str)},key=len,reverse=True)
    for title in titles:
        if title:text=re.sub(r'(?<!\w)'+re.escape(title)+r'(?!\w)',' ',text,count=1)
    marker=re.findall(r'(?i)\{edition-([^{}\r\n]{1,100})\}',str(name)[:2000])
    extra=normalize(declared) if isinstance(declared,str) and len(declared)<=160 else ''
    text=' '.join([text,extra,*map(normalize,marker)])
    cuts=[key for key,pattern in PATTERNS.items() if re.search(pattern,text)]
    labels=[EDITIONS[key] for key in cuts]
    for word in ('remastered','restored','criterion'):
        if re.search(r'\b'+word+r'\b',text):labels.append(word.title())
    return {'cuts':cuts,'text':' '.join(dict.fromkeys([*labels,*marker,*([declared] if extra else [])]))[:500]}


def wanted(item):return (item.get('_requestOptions') or {}).get('edition','any')


def matches(name,item,*,declared=None):
    choice=wanted(item)
    if choice=='any':return True
    found=info(name,item,declared)['cuts']
    return choice in found and not ('theatrical' in found and any(c!='theatrical' for c in found))


def marker(item):
    choice=wanted(item)
    return ' {edition-'+EDITIONS[choice]+'}' if choice in EDITIONS and choice!='any' else ''
