"""Per-account request language, snapshotted before jobs can be shared."""
import json
import re

LANGUAGES={'en':'English','es':'Spanish','fr':'French','de':'German','it':'Italian','pt':'Portuguese','nl':'Dutch',
 'pl':'Polish','ru':'Russian','uk':'Ukrainian','ja':'Japanese','ko':'Korean','zh':'Chinese','ar':'Arabic',
 'hi':'Hindi','tr':'Turkish','sv':'Swedish','no':'Norwegian','da':'Danish','fi':'Finnish','cs':'Czech',
 'ro':'Romanian','hu':'Hungarian','he':'Hebrew','th':'Thai','vi':'Vietnamese','id':'Indonesian','el':'Greek','fa':'Persian','bn':'Bengali','ta':'Tamil','is':'Icelandic','lt':'Lithuanian','bg':'Bulgarian','sk':'Slovak','lv':'Latvian','ml':'Malayalam'}
ALIASES={'eng':'en','spa':'es','fre':'fr','fra':'fr','ger':'de','deu':'de','ita':'it','por':'pt','dut':'nl','nld':'nl',
 'pol':'pl','rus':'ru','ukr':'uk','jpn':'ja','jap':'ja','kor':'ko','chi':'zh','zho':'zh','cmn':'zh','yue':'zh',
 'ara':'ar','hin':'hi','tur':'tr','swe':'sv','nor':'no','nob':'no','nb':'no','nno':'no','nn':'no','dan':'da',
 'fin':'fi','cze':'cs','ces':'cs','rum':'ro','ron':'ro','hun':'hu','heb':'he','tha':'th','vie':'vi','ind':'id',
 'gre':'el','ell':'el','per':'fa','fas':'fa','ben':'bn','tam':'ta','isl':'is','ice':'is','lit':'lt','bul':'bg','slk':'sk','slo':'sk','lav':'lv','mal':'ml'}
ALIASES.update({name.casefold():code for code,name in LANGUAGES.items()})
MODES={'dual','original','dubbed'}

def language(value):
 if not isinstance(value,str):return None
 value=value.strip().casefold().replace('_','-').split('-')[0]
 return value if value in LANGUAGES else ALIASES.get(value)

def browser_language(header):
 candidates=[]
 for index,part in enumerate(str(header or '')[:1000].split(',')):
  pieces=part.strip().split(';');code=language(pieces[0]);quality=1.0
  try:
   for p in pieces[1:]:
    if p.strip().startswith('q='):quality=float(p.strip()[2:])
  except ValueError:continue
  if code and 0<quality<=1:candidates.append((quality,-index,code))
 return max(candidates)[2] if candidates else None

class LanguagePreferences:
 def __init__(self,db):
  self.db=db
  db.execute('CREATE TABLE IF NOT EXISTS user_preferences(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL)')

 def settings(self,user_id):
  row=self.db.execute('SELECT settings FROM user_preferences WHERE user_id=?',(user_id,)).fetchone()
  return {'recommendationsEnabled':True,'hideRequested':True,'discoveryRegion':'US','discoveryLanguage':'',**(json.loads(row[0]) if row else {})}

 def detect(self,user_id,header):
  settings=self.settings(user_id);detected=browser_language(header)
  if detected and settings.get('preferredLanguage','auto')=='auto' and settings.get('detectedLanguage')!=detected:
   settings['detectedLanguage']=detected;self.save(user_id,settings)

 def save(self,user_id,settings):
  with self.db:self.db.execute('INSERT INTO user_preferences VALUES(?,?) ON CONFLICT(user_id) DO UPDATE SET settings=excluded.settings',(user_id,json.dumps(settings)))

 def policy(self,user_id):
  settings=self.settings(user_id)
  return {'language':language(settings.get('preferredLanguage')) or language(settings.get('detectedLanguage')) or 'en',
          'foreignAudio':settings.get('foreignAudio') if settings.get('foreignAudio') in MODES else 'dual'}

def policy_key(policy):
 return policy['language']+':'+policy['foreignAudio'] if policy else ''

_NAMES={**{k:k for k in LANGUAGES},**ALIASES}
_TOKEN='|'.join(map(re.escape,sorted(_NAMES,key=len,reverse=True)))
_SUB=r'(?:sub(?:title)?s?|srt|vtt)'
_TAG=re.compile(r'(?<![a-z])(?:('+_TOKEN+r')[ ._-]*'+_SUB+r'(?! *:)|'+_SUB+
                r'[ ._:-]+('+_TOKEN+r')|('+_TOKEN+r'))(?![a-z])')


def _codes(value):
 values=value if isinstance(value,list) else [value] if value else []
 known=set()
 unknown=False
 for v in values:
  code=language(v.get('iso6391') or v.get('code') or v.get('name')) if isinstance(v,dict) else language(v)
  if code:known.add(code)
  else:unknown=True
 return known,unknown


def language_evidence(release,titles=()):
 # Provider track lists take precedence independently for sound and captions.
 listed=release.get('languages') or release.get('language')
 captions=release.get('subtitleLanguages')
 audio,unknown=_codes(listed)
 subs,_=_codes(captions)
 if listed and captions:return audio,subs,unknown
 title=str(release.get('title','')).casefold()
 for known in titles:
  words=re.findall(r'[^\W_]+',str(known).casefold())
  if words:title=re.sub(r'(?<![^\W_])'+r'[\W_]+'.join(map(re.escape,words))+r'(?![^\W_])',' ',title)
 for match in _TAG.finditer(title):
  suffix,prefix,token=match.groups()
  if suffix or prefix:
   if not captions:subs.add(_NAMES[suffix or prefix])
  elif not listed and len(token)>2:
   audio.add(_NAMES[token])
 return audio,subs,unknown


def release_languages(release,titles=()):
 audio,subs,_=language_evidence(release,titles)
 return audio,subs


def assess_language(release,item,unit):
 policy=unit.get('_language') or item.get('_language')
 if not policy:return [],0,None
 preferred=policy['language'];original=language(item.get('language'));foreign=bool(original and original!=preferred)
 audio,subs=release_languages(release,[item['title'],*item.get('aliases',[])]);reasons=[];score=0
 if item['kind'] in ('movie','tv','anime'):
  mode=policy['foreignAudio'];required=original if foreign and mode!='dubbed' else preferred
  if audio and required not in audio:reasons.append('Audio does not match the request language preference')
  if foreign:
   if subs and preferred not in subs:reasons.append('Subtitles do not match the request language')
   if preferred in subs:score+=35
   if original in audio:score+=20
   if mode=='dual' and original in audio and preferred in audio and preferred in subs:score+=70
   if mode=='dubbed' and preferred in audio:score+=70
  elif preferred in audio:score+=40
 else:
  if audio and preferred not in audio:reasons.append('Reading or audio edition is in a different language')
  if not audio and preferred!=language(item.get('language')):reasons.append('The requested edition language is not confirmed')
  if preferred in audio:score+=60
 return reasons,score,{'preferred':preferred,'foreignAudio':policy['foreignAudio'],'audio':sorted(audio),'subtitles':sorted(subs),'verified':False}

def caption_traits(stream, resolve=language):
 # Track names supplement dispositions. Do not expose arbitrary titles to the UI.
 tags=stream.get('tags') or {}
 flags=stream.get('disposition') or {}
 title=str(tags.get('title',''))[:256].strip().casefold()
 forced=bool(flags.get('forced') or re.search(r'\b(?:forced|signs(?:\s*(?:&|and|/)\s*songs)?|songs only)\b',title))
 commentary=bool(flags.get('comment') or re.search(r'\bcommentary\b',title))
 hearing=bool(flags.get('hearing_impaired') or re.search(r'\b(?:sdh|cc|hearing[ -]impaired)\b',title))
 raw=tags.get('language')
 code=resolve(raw)
 if not code and str(raw or '').strip().casefold() in ('','und'):
  # A specific tag takes precedence over the free-form display label.
  label=re.sub(r'[\s\[(]+(?:full|sdh|cc|dialogue|subtitles|forced|commentary)[\])]?$','',title)
  if label in {v.casefold() for v in LANGUAGES.values()}:code=resolve(label)
 return dict(language=code,forced=forced,commentary=commentary,hearingImpaired=hearing)


def dialogue_language(stream):
 track=caption_traits(stream)
 return None if track['forced'] or track['commentary'] else track['language']


def verify_streams(streams,item):
 policy=item.get('_language')
 if not policy:return
 preferred=policy['language'];original=language(item.get('language'));foreign=bool(original and original!=preferred)
 audio={language(s.get('tags',{}).get('language')) for s in streams if s.get('codec_type')=='audio'}-{None}
 subs={dialogue_language(s) for s in streams if s.get('codec_type')=='subtitle'}-{None}
 required=original if foreign and policy['foreignAudio']!='dubbed' and item['kind'] in ('movie','tv','anime') else preferred
 if audio and required not in audio:raise ValueError('Downloaded audio is in a different language')
 subs.update(item.get('_externalSubtitles',[]))
 if foreign and item['kind'] in ('movie','tv','anime') and preferred not in subs:raise ValueError('Subtitles in the request language could not be verified')
 # Unknown stream tags cannot verify a non-original translation. Do not guess it.
 if not audio and required!=original:raise ValueError('The requested audio language could not be verified')
