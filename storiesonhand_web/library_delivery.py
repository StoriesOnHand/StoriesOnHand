"""Explicitly enabled delivery into administrator-configured shared libraries."""
from pathlib import Path
from contextlib import closing
import json
import re
import sqlite3

from .services import ServiceError
from storiesonhand_core.naming import Naming, render, values, clean


def component(value, fallback='Title'):
    return re.sub(r'[^\w .()\[\]-]', '_', str(value))[:140].strip('. ') or fallback


def edition_stem(title,tag,settings):
    # Keep the provider ID intact even with long multi-byte titles.
    match=re.search(r' (?:\{(?:imdb|tmdb)-[a-z0-9]+\}|\[(?:imdb|tmdb)id-[a-z0-9]+\])$',title,re.I)
    tail=(match.group(0) if match else '')+tag
    head=title[:match.start()] if match else title
    year=re.search(r' \(\d{4}\)$',head)
    if year:
        tail=year.group(0)+tail
        head=head[:year.start()]
    return clean(head,settings,200-len(tail.encode()))+tail


class LibraryDelivery:
    def __init__(self, config):
        self.config = config
        self.options = config.get('engine', {})
        self.enabled = self.options.get('import_mode') == 'shared-library'
        database = Path(config.get('data_dir', '/data')) / 'gather.sqlite3'
        with closing(sqlite3.connect(database)) as db:
            self.naming = Naming(db).get()

    @property
    def root(self):
        if self.enabled:
            value = self.options.get('library_root')
            if not value or not Path(value).is_absolute():
                raise ServiceError('Configure the shared library mount before importing.')
            return Path(value).resolve()
        return Path(self.options.get('test_library', '/testing')).resolve()

    def direct_root(self):
        key,default=('library_root',None) if self.enabled else ('test_library','/testing')
        value=self.options.get(key,default)
        if not value:raise ServiceError('Configure the library mount before importing.')
        path=Path(value)
        if not path.is_absolute() or path.resolve()!=path:
            raise ServiceError('The conversion destination is not an approved, direct library folder.')
        return path

    def folder(self, item, *, direct=False, preview=False):
        if not self.enabled:
            return self.direct_root() if direct else self.root
        database = Path(self.config.get('data_dir', '/data')) / 'gather.sqlite3'
        with closing(sqlite3.connect(database)) as db:
            from storiesonhand_core.profiles import library_folder,scan_only_path
            folder=library_folder(db,item)
            if folder and scan_only_path(db,folder['path']):raise ServiceError('This folder is scan-only. Choose an explicitly enabled new-import destination in Library folders.')
        if folder is None:
            raise ServiceError('Configure one matching library folder in Settings before importing.')
        declared=Path(folder['path'])
        declarations=[Path(value) for value in self.options.get('library_write_roots', [])]
        if direct:
            root=self.direct_root()
            if not declared.is_absolute() or declared.resolve()!=declared:
                raise ServiceError('The conversion destination is not an approved, direct library folder.')
            path=declared
            approved=[p for p in declarations if p.is_absolute() and p.resolve()==p]
        else:
            root=self.root
            path=declared.resolve()
            approved=[p.resolve() for p in declarations]
        if not path.is_relative_to(root) or not any(path.is_relative_to(parent) for parent in approved):
            raise ServiceError('The library folder is outside the approved writable mounts.')
        if not root.is_dir() or not any(parent.is_dir() and path.is_relative_to(parent) for parent in approved):
            raise ServiceError('The writable library mount is unavailable. No folders were created.')
        if not path.is_dir():
            if path.exists() or not self.naming['createMissingFolders']:
                raise ServiceError('The configured library folder is not available. Check its mount and permissions.')
            if not direct and not preview:path.mkdir(parents=True, exist_ok=True)
        return path

    def request_library(self, db, request_id, item):
        """Label existing deliveries from their actual folders, never expose paths."""
        fallback=item.get('destination')
        if not self.enabled or not request_id:return fallback
        if not db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='job_subscription'").fetchone():return fallback
        if not db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='library_folder'").fetchone():return fallback
        folders=None
        labels=set()
        for encoded, in db.execute('''SELECT j.imported FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id
                WHERE s.request_id=? AND j.detached=0 AND j.state='available' AND j.imported IS NOT NULL''',(request_id,)):
            try:data=json.loads(encoded)
            except (ValueError,TypeError):continue
            if data.get('existing'):root=Path(self.options.get('existing_root','/existing')).resolve()
            elif data.get('root')=='library':root=self.root
            else:root=Path(self.options.get('test_library','/testing')).resolve()
            for relative in data.get('files',[]):
                if not isinstance(relative,str):continue
                path=(root/relative.lstrip('/')).resolve()
                if not path.is_relative_to(root) or not path.is_file():continue
                if folders is None:
                    folders=[(name,Path(path).resolve()) for name,path in db.execute('SELECT name,path FROM library_folder WHERE kind=?',(item['kind'],))]
                matches=[(name,folder) for name,folder in folders if path.is_relative_to(folder)]
                if matches:labels.add(max(matches,key=lambda pair:len(pair[1].parts))[0])
        return ' · '.join(sorted(labels)) if labels else fallback

    def destination(self, item, job, *, chapter=False, direct=False, preview=False):
        root = self.direct_root() if direct else self.root
        if not self.enabled:
            path = root / str(item['destination']) / (component(item['title'])+'-'+str(job['catalog_id']))
            if not chapter:
                path = path / ('release-'+str(job['selected_release']))
        else:
            base = self.folder(item,direct=direct,preview=preview)
            title = component(item['title'])
            unit = json.loads(job.get('unit') or '{}')
            if item['kind'] in ('movie', 'tv', 'anime'):
                field = 'movieFolder' if item['kind']=='movie' else 'seriesFolder'
                title = render(self.naming[field],values(item,unit),self.naming)[0]
                if item['kind']=='movie':
                    from storiesonhand_core.video_editions import marker
                    tag=marker(item)
                    if tag and '{edition-' not in title.casefold():title=edition_stem(title,tag,self.naming)
            if item['kind'] in ('book', 'audiobook') and item.get('authors'):
                base = base / component(item['authors'][0], 'Unknown author')
            path = base / title
            if item['kind'] in ('tv', 'anime'):
                if type(unit.get('season')) is not int or unit['season']<0:
                    raise ServiceError('A verified season is required before creating television folders.')
                field = 'specialsFolder' if unit['season']==0 else 'seasonFolder'
                path = path / render(self.naming[field],values(item,unit),self.naming)[0]
        if not path.resolve().is_relative_to(root):
            raise ServiceError('The import destination is outside the configured library.')
        self.check_writable(path)
        return path

    def check_writable(self,path):
        """Recheck the final target under the caller's publication guard."""
        if self.enabled:
            from storiesonhand_core.profiles import scan_only_path
            with closing(sqlite3.connect(Path(self.config.get('data_dir','/data'))/'gather.sqlite3')) as db:
                if scan_only_path(db,path):raise ServiceError('This destination is scan-only. Enable it for new imports in Library folders first.')

    def filename(self, source, item, job, *, video_source=None, reviewed=False):
        unit = json.loads(job.get('unit') or '{}')
        preferred=unit.get('_language',{}).get('language')
        language_suffix='.'+preferred if preferred and preferred!='en' else ''
        if (self.enabled or reviewed) and item['kind'] in ('movie','tv','anime'):
            if item['kind']!='movie' and any(type(unit.get(n)) is not int or unit[n]<0 for n in ('season','episode')):
                raise ServiceError('A verified season and episode are required before importing television.')
            original=video_source or source
            rename=self.naming['renameMovies' if item['kind']=='movie' else 'renameEpisodes']
            field='movieFile' if item['kind']=='movie' else 'animeFile' if item['kind']=='anime' else 'dailyFile' if (unit.get('daily') or self.naming['tvFormat']=='daily') and unit.get('airDate') else 'episodeFile'
            stem=render(self.naming[field],values(item,unit,original),self.naming)[0] if rename else clean(original.stem,self.naming)
            if item['kind']=='movie':
                from storiesonhand_core.video_editions import marker
                tag=marker(item)
                if tag and '{edition-' not in stem.casefold():
                    budget=200-len(tag.encode())
                    folder=self.naming['movieFolder']
                    if rename and self.naming['movieFile'].startswith(folder+' {['):
                        prefix=render(folder,values(item,unit),self.naming)[0]
                        extra=stem[len(prefix):] if stem.startswith(prefix) and len(stem.encode())<=budget else ''
                        stem=edition_stem(prefix,tag,self.naming)+extra
                    else:stem=edition_stem(stem,tag,self.naming)
            subtitle=''
            if source.suffix.lower() in ('.srt','.vtt','.ass'):
                from storiesonhand_core.languages import language
                tokens=source.stem[len(original.stem):].strip('.').split('.') if video_source else source.stem.split('.')
                tokens=[token.casefold() for token in tokens]
                code=next((code for token in tokens if (code:=language(token))),None)
                subtitle='.'+code if code else ''
                subtitle+=''.join('.'+flag for flag in ('forced','sdh','cc','default') if flag in tokens)
            variant=item.get('_variant') or unit.get('_requestOptions',{}).get('variant')
            version=(' - 4K' if variant=='4k' else ' - HD' if variant=='standard' else '')
            version+=' - v'+str(job['selected_release']) if unit.get('_upgrade') else ''
            return stem+language_suffix+version+subtitle+source.suffix.lower()
        if source.suffix.lower() in ('.srt','.vtt','.ass') and language_suffix:
            # Keep sidecars paired with the video name after its language suffix.
            stem,separator,sub=source.stem.rpartition('.')
            return stem+language_suffix+separator+sub+source.suffix.lower()
        if item.get('provider')=='free-source':return component(item['title'])+language_suffix+source.suffix.lower()
        if (self.enabled or reviewed) and item['kind']=='book' and self.naming.get('renameBooks',True) and source.suffix.lower() in ('.epub','.pdf'):
            # Downloaded book names are often obfuscated; name them like Readarr
            # ("Title - Author"). Audiobook tracks keep their order-bearing names.
            author=(item.get('authors') or [''])[0]
            return component(item['title']+(' - '+str(author) if author else ''))+language_suffix+source.suffix.lower()
        return source.stem+language_suffix+source.suffix
