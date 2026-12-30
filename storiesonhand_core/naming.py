"""Bounded media naming templates; formatting never performs filesystem work."""
from copy import deepcopy
from datetime import date
from pathlib import Path
import json
import re
import unicodedata

DEFAULTS={
    'renameMovies':True,'renameEpisodes':True,'renameBooks':True,'replaceIllegalCharacters':True,
    'colonReplacement':'smart','createMissingFolders':True,'multiEpisodeStyle':'prefixed-range','tvFormat':'standard',
    'movieFolder':'{Movie Title} ({Release Year})',
    'movieFile':'{Movie Title} ({Release Year})',
    'seriesFolder':'{Series TitleYear}',
    'seasonFolder':'Season {season:00}','specialsFolder':'Season {season:00}',
    'episodeFile':'{Series TitleYear} - S{season:00}E{episode:00} - {Episode Title}',
    'dailyFile':'{Series TitleYear} - {Air-Date} - S{season:00}E{episode:00} - {Episode Title}',
    'animeFile':'{Series TitleYear} - S{season:00}E{episode:00} - {Episode Title}',
}
def video_presets():
    base={k:v for k,v in DEFAULTS.items() if k!='renameBooks'}
    tags=' {[Quality Full]}{[MediaInfo VideoDynamicRangeType]}{[MediaInfo VideoCodec]}{[MediaInfo AudioCodec}{ MediaInfo AudioChannels]}{-Release Group}'
    result={'Portable':base}
    for label,identifier in [('Plex',' {tmdb-{TmdbId}}'),('Jellyfin / Emby',' [tmdbid-{TmdbId}]')]:
        result[label]=dict(base,movieFolder=base['movieFolder']+identifier,
            seriesFolder=base['seriesFolder']+identifier,
            movieFile=base['movieFile']+identifier+tags,
            episodeFile=base['episodeFile']+tags,dailyFile=base['dailyFile']+tags,
            animeFile='{Series TitleYear} - S{season:00}E{episode:00}{ - Absolute:000} - {Episode Title}'+tags)
    return result


FORMATS={'movieFolder':'Movie folder','movieFile':'Movie filename','seriesFolder':'Series folder',
         'seasonFolder':'Season folder','specialsFolder':'Specials folder','episodeFile':'Standard episode',
         'dailyFile':'Daily episode','animeFile':'Anime episode'}
TOKENS={
 'Movie Title':'Catalog movie title','Movie CleanTitle':'Movie title with punctuation removed',
 'Release Year':'Movie release year','Series Title':'Catalog series title',
 'Series CleanTitle':'Series title with punctuation removed','Series TitleYear':'Series title and first-release year',
 'Series Year':'Series first-release year','season':'Verified season number; :00 pads to two digits',
 'episode':'Verified episode number; :00 pads to two digits','absolute':'Verified anime absolute number; :000 pads to three digits',
 'Episode Title':'Catalog episode name','Air-Date':'Verified air date, YYYY-MM-DD',
 'ImdbId':'Verified IMDb identifier','TmdbId':'Verified TMDB identifier','TvdbId':'Verified TVDB identifier',
 'Edition Tags':'Known edition tags','Custom Formats':'Evaluated custom-format names, when provided',
 'Quality Full':'Known quality label or measured video resolution','Quality Title':'Known quality label',
 'MediaInfo VideoCodec':'Measured video codec','MediaInfo VideoBitDepth':'Measured video bit depth',
 'MediaInfo AudioCodec':'Measured audio codec','MediaInfo AudioChannels':'Measured channel count',
 'MediaInfo AudioLanguages':'Declared audio languages','MediaInfo SubtitleLanguages':'Declared subtitle languages',
 'Series CleanTitleWithoutYear':'Series title without its trailing year',
 'Episode CleanTitle':'Episode name with punctuation removed',
 'MediaInfo VideoDynamicRangeType':'Measured HDR or HLG signal',
 'MediaInfo AudioSummary':'Audio codec and channel layout',
 'MediaInfo DepthLabel':'Video bit depth with unit',
 'MediaInfo AudioLanguagesAll':'Declared audio languages in brackets',
 'MediaInfo SubtitleLanguagesAll':'Declared subtitle languages in brackets',
 'MediaInfo Full':'Measured codec/audio/language summary','MediaInfo 3D':'Known 3D format, when provided',
 'Release Group':'Known release group','Original Title':'Original release filename',
 'Original Filename':'Original release filename',
}


def key(value):return re.sub(r'[^a-z0-9]','',value.casefold())
KNOWN={key(name):name for name in TOKENS}
NUMBERS={'season','episode','absolute'}


def clean(value,options=None,limit=200):
    options=options or DEFAULTS
    text=unicodedata.normalize('NFC',str(value))
    colon=options['colonReplacement']
    text=text.replace(':','' if colon=='delete' else ' - ' if colon=='smart' else '-')
    text=re.sub(r'[<>"/\\|?*\x00-\x1f\x7f]','_' if options['replaceIllegalCharacters'] else '',text)
    text=re.sub(r'\s+',' ',text).strip('. ')
    if re.fullmatch(r'(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\..*)?',text,re.I):text='_'+text
    raw=text.encode('utf-8')[:limit];text=raw.decode('utf-8',errors='ignore').rstrip('. ')
    return text or 'Untitled'


def _token(raw):
    prefix=suffix='';body=raw.strip()
    if len(body)>2 and (body[0],body[-1]) in (('[',']'),('(',')')):prefix,suffix=body[0],body[-1];body=body[1:-1]
    if body.casefold()=='-release group':prefix='-'
    if body.casefold()=='- absolute:000':prefix=' - '
    if body.casefold()=='custom formats' and raw.endswith(' '):suffix=' '
    name,sep,fmt=body.partition(':');normal=key(name)
    if normal in ('episodecleantitle','episodetitle') and sep and re.fullmatch(r'[1-9]\d{0,2}',fmt):
        return normal,fmt,prefix,suffix
    if normal not in KNOWN:raise ValueError('Unsupported naming token: '+name[:70])
    if sep and (normal not in NUMBERS or not re.fullmatch(r'0{1,3}',fmt)):raise ValueError('Number tokens support :0, :00 or :000.')
    return normal,fmt,prefix,suffix


def _walk(template,values,options,used,missing):
    # Fold optional Arr delimiters into the token so absent data leaves no debris.
    template=re.sub(r'\[((?:tvdbid-|tmdbid-|imdbid-))\{(TvdbId|TmdbId|ImdbId)\}\]',r'{\1{\2}}',template,flags=re.I)
    template=re.sub(r'\{\[MediaInfo AudioCodec\}\{\s*MediaInfo AudioChannels(?:\]\}|\}\])',r'{[MediaInfo AudioSummary]}',template,flags=re.I)
    template=re.sub(r'\[\{MediaInfo VideoBitDepth\}bit\]',r'{[MediaInfo DepthLabel]}',template,flags=re.I)
    result=[];has_value=False;position=0
    while position<len(template):
        char=template[position]
        if char=='}':raise ValueError('A naming template has an unmatched closing brace.')
        if char!='{':result.append(char);position+=1;continue
        end=position+1;depth=1
        while end<len(template) and depth:
            depth+=int(template[end]=='{')-int(template[end]=='}');end+=1
        if depth:raise ValueError('A naming template has an unmatched opening brace.')
        raw=template[position+1:end-1]
        if '{' in raw:
            rendered,present=_walk(raw,values,options,used,missing)
            if present and raw.lower().startswith(('imdbid-','tmdbid-','tvdbid-')):
                result.append('['+rendered+']');has_value=True
            elif present:result.append('{'+rendered+'}');has_value=True
        else:
            normal,fmt,prefix,suffix=_token(raw);used.add(normal);value=values.get(normal,'')
            if value is None or value=='':missing.add(KNOWN[normal])
            else:
                if normal in NUMBERS:
                    if type(value) is not int or value<0:raise ValueError('A verified number is required for '+normal+'.')
                    width=len(fmt) if fmt else 0;rendered=str(value).zfill(width)
                    last=values.get(normal+'end')
                    if type(last) is int and last>value:
                        rendered+=('-E' if normal=='episode' and options['multiEpisodeStyle']=='prefixed-range' else '-')+str(last).zfill(width)
                elif fmt and normal in ('episodecleantitle','episodetitle'):rendered=str(value)[:int(fmt)].rstrip()
                else:rendered=str(value)
                result.append(prefix+rendered+suffix);has_value=True
        position=end
    return ''.join(result),has_value


def render(template,values,options=None):
    options=options or DEFAULTS;used=set();missing=set()
    rendered,_=_walk(template,values,options,used,missing)
    # Versioned movie files must begin with the exact folder name. Drop
    # optional technical tags before shortening the movie title differently.
    folder=options['movieFolder']
    if (template==options['movieFile'] and template.startswith(folder+' {[')
            and len(clean(rendered,options,limit=10000).encode('utf8'))>200):
        return render(folder,values,options)[0],sorted(missing)
    if len(rendered.encode('utf8'))>200:
        # Trim descriptive text first. A long title must never swallow SxxExx or the year.
        compact=dict(values)
        for field in ('episodetitle','episodecleantitle','customformats','seriestitleyear','seriestitle','seriescleantitle','seriescleantitlewithoutyear','movietitle','moviecleantitle'):
            if field not in used or not values.get(field):continue
            text=str(values[field])
            suffix=''
            if field=='seriestitleyear' and values.get('seriesyear'):
                suffix=' ('+values['seriesyear']+')'
                text=text.removesuffix(suffix)
            budget=max(32,len(text.encode('utf8'))-(len(rendered.encode('utf8'))-200))
            compact[field]=text.encode('utf8')[:budget].decode('utf8','ignore').rstrip()+suffix
            rendered,_=_walk(template,compact,options,used,missing)
            if len(rendered.encode('utf8'))<=200:break
    rendered=re.sub(r'\(\s*\)|\[\s*\]|\{\s*\}','',rendered)
    rendered=re.sub(r'(?:\s+-\s*)+$','',rendered.strip())
    return clean(rendered,options),sorted(missing)


def validate(body):
    if not isinstance(body,dict) or set(body)-set(DEFAULTS):raise ValueError('Check the naming settings fields.')
    settings=dict(DEFAULTS,**body)
    for name in ('renameMovies','renameEpisodes','renameBooks','replaceIllegalCharacters','createMissingFolders'):
        if type(settings[name]) is not bool:raise ValueError('Choose on or off for '+name+'.')
    if settings['colonReplacement'] not in ('delete','dash','smart'):raise ValueError('Choose a colon replacement.')
    if settings['multiEpisodeStyle'] not in ('prefixed-range','range'):raise ValueError('Choose a supported multi-episode style.')
    if settings['tvFormat'] not in ('standard','daily'):raise ValueError('Choose standard or daily television naming.')
    for name in FORMATS:
        template=settings[name]
        if not isinstance(template,str) or not 1<=len(template)<=500 or re.search(r'[/\\\x00-\x1f\x7f]',template):
            raise ValueError(FORMATS[name]+' must be a single filename component, under 500 characters.')
        used=set();_walk(template,{},settings,used,set())
        if name.startswith('movie') and not used&{'movietitle','moviecleantitle','originaltitle','originalfilename'}:raise ValueError('Movie naming needs a movie-title token.')
        if name=='seriesFolder' and not used&{'seriestitle','seriescleantitle','seriestitleyear','seriescleantitlewithoutyear'}:raise ValueError('Series folders need a series-title token.')
        if name in ('seasonFolder','specialsFolder') and 'season' not in used:raise ValueError('Season folders need a season-number token.')
        if name in ('episodeFile','dailyFile','animeFile'):
            if not used&{'seriestitle','seriescleantitle','seriestitleyear','seriescleantitlewithoutyear'} or not {'season','episode'}.issubset(used):
                raise ValueError('Episode names need a series title and season/episode tokens so media servers can identify them.')
        if name=='dailyFile' and 'airdate' not in used:raise ValueError('Daily names need an Air-Date token.')
    return settings


def values(item,unit,source=None):
    title=str(item.get('title') or 'Untitled');year=str(item.get('year') or '')
    if not re.fullmatch(r'\d{4}',year):year=''
    if year and title.endswith(' ('+year+')') and title[:-7].strip():title=title[:-7].rstrip()
    metadata=item.get('_namingMetadata',{});release=item.get('_release',{})
    def text(value):return ', '.join(map(str,value)) if isinstance(value,list) else str(value or '')
    out={'movietitle':title,'moviecleantitle':re.sub(r'[^\w\s-]','',title),'releaseyear':year,
         'seriestitle':title,'seriescleantitle':re.sub(r'[^\w\s-]','',title),'seriesyear':year,
         'seriestitleyear':title+(' ('+year+')' if year else ''),'episodetitle':unit.get('name',''),
         'season':unit.get('season'),'episode':unit.get('episode'),'absolute':unit.get('absolute'),
         'episodeend':unit.get('episodeEnd'),'absoluteend':unit.get('absoluteEnd'),
         'imdbid':item.get('imdbId') or item.get('imdb_id') or '',
         'tmdbid':str(item.get('providerId','')) if item.get('provider')=='tmdb' else item.get('tmdbId',''),
         'tvdbid':item.get('tvdbId',''),'editiontags':text(item.get('editionTags') or release.get('editionTags')),
         'customformats':text(item.get('customFormats') or release.get('customFormats')),
         'qualityfull':release.get('qualityFull') or metadata.get('quality') or '',
         'qualitytitle':release.get('qualityTitle') or metadata.get('quality') or '',
         'releasegroup':release.get('releaseGroup') or '',
         'originalfilename':source.stem if source else '', 'originaltitle':source.stem if source else ''}
    air=unit.get('airDate') or unit.get('air_date')
    for field,pattern in [('imdbid',r'tt\d{5,12}'),('tmdbid',r'[1-9]\d{0,11}'),('tvdbid',r'[1-9]\d{0,11}')]:
        out[field]=str(out[field]) if re.fullmatch(pattern,str(out[field])) else ''
    try:out['airdate']=date.fromisoformat(air).isoformat() if isinstance(air,str) else ''
    except ValueError:out['airdate']=''
    for token,field in [('mediainfovideocodec','videoCodec'),('mediainfovideobitdepth','videoBitDepth'),('mediainfoaudiocodec','audioCodec'),('mediainfoaudiochannels','audioChannels'),('mediainfoaudiolanguages','audioLanguages'),('mediainfosubtitlelanguages','subtitleLanguages'),('mediainfo3d','threeD')]:out[token]=text(metadata.get(field))
    out['seriescleantitlewithoutyear']=out['seriescleantitle']
    out['episodecleantitle']=re.sub(r'[^\w\s-]','',str(out['episodetitle'] or ''))
    out['mediainfovideodynamicrangetype']=text(metadata.get('dynamicRange'))
    out['mediainfoaudiosummary']=' '.join(filter(None,[out['mediainfoaudiocodec'],out['mediainfoaudiochannels']]))
    out['mediainfodepthlabel']=out['mediainfovideobitdepth']+'bit' if out['mediainfovideobitdepth'] else ''
    for k in ('mediainfoaudiolanguages','mediainfosubtitlelanguages'):
        out[k+'all']='['+out[k]+']' if out[k] else ''
    out['mediainfofull']=' '.join(out[key] for key in ('mediainfovideocodec','mediainfoaudiocodec','mediainfoaudiochannels','mediainfoaudiolanguages') if out[key])
    return out


class Naming:
    def __init__(self,db=None):
        self.db=db
        if db is not None:db.execute('CREATE TABLE IF NOT EXISTS media_naming(id INTEGER PRIMARY KEY CHECK(id=1),settings TEXT NOT NULL)')

    def get(self):
        row=self.db.execute('SELECT settings FROM media_naming WHERE id=1').fetchone() if self.db is not None else None
        return validate(json.loads(row[0])) if row else deepcopy(DEFAULTS)

    def save(self,principal,body):
        if not principal.is_admin:raise PermissionError('Only administrators can change media naming.')
        settings=validate(body)
        with self.db:self.db.execute('INSERT INTO media_naming VALUES(1,?) ON CONFLICT(id) DO UPDATE SET settings=excluded.settings',(json.dumps(settings),))
        return settings

    @staticmethod
    def preview(body=None):
        settings=validate(body or {})
        item={'title':'Example Movie','year':2010,'tmdbId':'12345','kind':'movie','imdbId':'tt0000001',
              'editionTags':['Extended Edition'],'_namingMetadata':{'quality':'Bluray-1080p','videoCodec':'AVC','videoBitDepth':10,'audioCodec':'DTS','audioChannels':'5.1','audioLanguages':['EN','DE']}}
        show=dict(item,title='Example Series',kind='tv',tmdbId='45678');paths={};warnings=set()
        def make(label,item,unit,template):
            original=Path('Original.Movie.Release.mkv' if item['kind']=='movie' else 'Original.Series.Release.mkv')
            data=values(item,unit,original);folder,missing=render(settings['movieFolder' if item['kind']=='movie' else 'seriesFolder'],data,settings);warnings.update(missing)
            parts=[folder]
            if item['kind']!='movie':season,missing=render(settings['specialsFolder' if unit['season']==0 else 'seasonFolder'],data,settings);parts.append(season);warnings.update(missing)
            filename,missing=render(settings[template],data,settings);warnings.update(missing)
            if not settings['renameMovies' if item['kind']=='movie' else 'renameEpisodes']:filename=clean(original.stem,settings)
            parts.append(filename+'.mkv');paths[label]='/'.join(parts)
        make('movie',item,{},'movieFile');make('episode',show,{'season':1,'episode':1,'name':'A new beginning'},'episodeFile')
        make('daily',show,{'season':1,'episode':2,'name':'The daily edition','airDate':'2026-11-28'},'dailyFile')
        make('anime',dict(show,kind='anime'),{'season':2,'episode':3,'absolute':15,'name':'The next chapter'},'animeFile')
        make('special',show,{'season':0,'episode':1,'name':'A special story'},'episodeFile')
        make('multiple',show,{'season':1,'episode':1,'episodeEnd':3,'name':'A longer story'},'episodeFile')
        return {'paths':paths,'missingMetadata':sorted(warnings),'sampleOnly':True,
                'note':'Examples use fictional metadata. Missing optional metadata is omitted; unsupported tokens are rejected. Enable season-pack searches in the video profile to import verified episode ranges.'}
