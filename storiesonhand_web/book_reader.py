"""Bounded structured EPUB reader for library files matched to a visible work."""
from contextlib import contextmanager
from hashlib import sha256
from html.parser import HTMLParser
from io import BytesIO
from pathlib import Path
import json
import os
import posixpath
import re
import stat
import struct
from urllib.parse import unquote, urlsplit
from xml.etree import ElementTree
from zipfile import ZipFile, BadZipFile

from PIL import Image


MAX_MEMBERS = 12000
MAX_XML = 2 * 1024 * 1024
MAX_CHAPTER = 4 * 1024 * 1024
MAX_BOOK = 2 * 1024 * 1024 * 1024
MAX_SPINE = 2500
MAX_IMAGE = 12 * 1024 * 1024
MAX_IMAGE_PIXELS = 8_000_000
RASTER_TYPES = {'image/jpeg': 'JPEG', 'image/png': 'PNG', 'image/webp': 'WEBP', 'image/gif': 'GIF'}
ROOTS = {'existing_root': '/existing', 'library_root': '/library', 'test_library': '/testing'}
def candidates(config, inventory, db, identity, item, principal, *, limit=12):
    if item['kind'] != 'book':
        return {}
    return reading_candidates(config, inventory, db, identity, item, principal, ('.epub',), limit=limit)


def reading_candidates(config, inventory, db, identity, item, principal, extensions, *, max_size=MAX_BOOK, format_limits=None, limit=12, recordings=None):
    """Local editions this principal may open, never inferred just from discovery."""
    from storiesonhand_core.reading_access import ReadingAccess
    access = ReadingAccess(db)
    gate = access.gate(principal, item, identity)
    if gate == 'denied':
        return {}
    roots = {key: Path(config.get('engine', {}).get(key, default)).resolve()
             for key, default in ROOTS.items()}
    # Inventory matches are visible to administrators, a per-title allow, and
    # members who hold a folder grant. Own-request files are added separately.
    paths = []
    if gate == 'title' or access.has_grant(principal.id):
        for value in inventory.matches(item)[:120]:
            file = Path(value)
            for key in ('existing_root', 'library_root'):
                paths.append((roots[key], file, False))
    own_only = gate != 'title' and not access.has_grant(principal.id)
    rows = db.execute("""SELECT j.imported,
                      EXISTS(SELECT 1 FROM job_subscription s JOIN request r ON r.id=s.request_id
                             WHERE s.job_id=j.id AND r.owner_id=?)
                      FROM acquisition_job j WHERE j.catalog_id=?
                      AND j.state='available' AND j.detached=0
                      AND (? OR EXISTS (SELECT 1 FROM job_subscription s JOIN request r ON r.id=s.request_id
                                       WHERE s.job_id=j.id AND r.owner_id=?))
                      ORDER BY j.id DESC LIMIT 30""",
                      (principal.id, identity, 0 if own_only else 1, principal.id))
    for payload, owned in rows:
        data = json.loads(payload or '{}')
        key = 'existing_root' if data.get('existing') else 'library_root' if data.get('root') == 'library' else 'test_library'
        root = roots[key]
        files = data.get('files', [])
        if recordings is not None and 2 <= len(files) <= limit:
            recordings.append(tuple((root, Path(relative)) for relative in files))
        paths.extend((root, root / relative, bool(owned)) for relative in files[:max(40,limit)])
    matches = {}
    for root, path, owned in paths:
        if len(matches) >= limit:
            break
        if path.suffix.lower() not in extensions or not path.is_relative_to(root):
            continue
        relative = path.relative_to(root)
        if '..' in relative.parts or any(part.casefold() == '.storiesonhand-recycle' for part in relative.parts):
            continue
        try:
            if path.resolve(strict=True) != path:
                continue
            info = path.stat()
        except (OSError, RuntimeError):
            continue
        size_limit = (format_limits or {}).get(path.suffix.lower(), max_size)
        if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= size_limit:
            continue
        if not access.can_read(principal, item, identity, path=path, from_own_job=owned, gate=gate):
            continue
        edition = edition_key(path, info)
        matches[edition] = (root, relative)
    return matches


def edition_key(path, info):
    return sha256(f'{path}\0{info.st_dev}\0{info.st_ino}\0{info.st_size}\0{info.st_mtime_ns}'.encode()).hexdigest()


@contextmanager
def open_book(root, relative, expected, *, max_size=MAX_BOOK):
    """On Linux, walk directory handles without ever following file symlinks."""
    path = root / relative
    if os.open in os.supports_dir_fd and hasattr(os, 'O_NOFOLLOW'):
        folder_flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
        # Start at the filesystem root, including the configured root in the walk.
        directory = os.open(path.anchor, folder_flags)
        try:
            for part in path.parts[1:-1]:
                child = os.open(part, folder_flags, dir_fd=directory)
                os.close(directory)
                directory = child
            fd = os.open(path.name, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW, dir_fd=directory)
        finally:
            os.close(directory)
        stream = os.fdopen(fd, 'rb')
    else:
        if path.resolve(strict=True) != path:
            raise ValueError('This book is not available.')
        stream = path.open('rb')
    with stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size > max_size or edition_key(path, info) != expected:
            raise ValueError('This edition has changed. Reopen the book from the library.')
        yield stream


def member_path(href, base=''):
    url = urlsplit(href)
    path = unquote(url.path)
    if url.scheme or url.netloc or url.query or not path or path.startswith('/') or '\\' in path or '\0' in path:
        raise ValueError('Unsupported EPUB path.')
    name = posixpath.normpath(posixpath.join(base, path))
    if name == '..' or name.startswith('../'):
        raise ValueError('Unsupported EPUB path.')
    return name


def member_bytes(book, path, limit):
    info = book.getinfo(path)
    if info.file_size > limit or info.flag_bits & 1:
        raise ValueError('This EPUB section is protected or too large.')
    with book.open(info) as member:
        data = member.read(limit + 1)
    if len(data) > limit:
        raise ValueError('This EPUB section is too large.')
    return data


def read_member(book, path, limit):
    return member_bytes(book, path, limit).decode('utf-8-sig')


def xml(book, path):
    text = read_member(book, path, MAX_XML)
    if re.search(r'<!\s*(?:DOCTYPE|ENTITY)', text, re.I):
        raise ValueError('Unsupported EPUB metadata.')
    return ElementTree.fromstring(text)


def book_index(book):
    members = book.infolist()
    if len(members) > MAX_MEMBERS or len({i.filename for i in members}) != len(members):
        raise ValueError('This reading archive has unsupported contents.')
    rootfile = xml(book, 'META-INF/container.xml').find('.//{*}rootfile')
    if rootfile is None:
        raise ValueError('This EPUB does not describe a book.')
    opf = member_path(rootfile.attrib.get('full-path', ''))
    package = xml(book, opf)
    manifest = {node.get('id'): node for node in package.findall('./{*}manifest/{*}item')}
    sections = []
    for ref in package.findall('./{*}spine/{*}itemref'):
        if ref.get('linear') == 'no':
            continue
        item = manifest.get(ref.get('idref'))
        if item is None or item.get('media-type') not in ('application/xhtml+xml', 'text/html'):
            continue
        sections.append(member_path(item.get('href', ''), posixpath.dirname(opf)))
    if not 0 < len(sections) <= MAX_SPINE:
        raise ValueError('This EPUB has no supported reading order.')
    assets, nav = {}, None
    for item in manifest.values():
        mime = item.get('media-type')
        is_nav = 'nav' in item.get('properties', '').split()
        if not is_nav and mime not in RASTER_TYPES:
            continue
        try:
            path = member_path(item.get('href', ''), posixpath.dirname(opf))
        except ValueError:
            continue
        if is_nav and mime in ('application/xhtml+xml', 'text/html'):
            nav = path
        elif mime in RASTER_TYPES:
            assets[path] = mime
    spine_node = package.find('./{*}spine')
    ncx = manifest.get(spine_node.get('toc')) if spine_node is not None else None
    if ncx is not None and ncx.get('media-type') == 'application/x-dtbncx+xml':
        try:
            ncx = member_path(ncx.get('href', ''), posixpath.dirname(opf))
        except ValueError:
            ncx = None
    else:
        ncx = None
    return sections, assets, nav, ncx


def spine(book):
    return book_index(book)[0]


class NavLinks(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.active = False
        self.link = None
        self.label = []
        self.links = []

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == 'nav':
            self.active = 'toc' in (attrs.get('epub:type') or '').split() or attrs.get('role') == 'doc-toc'
        elif self.active and tag == 'a':
            self.link, self.label = attrs.get('href'), []

    def handle_endtag(self, tag):
        if tag == 'nav':
            self.active, self.link = False, None
        elif tag == 'a' and self.link:
            if len(self.links) < MAX_SPINE:
                self.links.append((self.link, ''.join(self.label)))
            self.link = None

    def handle_data(self, data):
        if self.link is not None:
            self.label.append(data)


def contents(book, sections, nav, ncx):
    mapped = {}
    for i, section in enumerate(sections):
        mapped.setdefault(section, i)
    for path, epub3 in [(nav, True), (ncx, False)]:
        if path is None:
            continue
        try:
            if epub3:
                parser = NavLinks()
                parser.feed(read_member(book, path, MAX_XML))
                parser.close()
                links = parser.links
            else:
                links = []
                for point in xml(book, path).findall('.//{*}navPoint'):
                    content = point.find('./{*}content')
                    if content is not None:
                        links.append((content.get('src', ''), point.findtext('./{*}navLabel/{*}text', '')))
            titles = {}
            for href, label in links[:MAX_SPINE]:
                try:
                    chapter = mapped.get(member_path(href, posixpath.dirname(path)))
                except ValueError:
                    continue
                label = ' '.join(label.split())[:180]
                if chapter is not None and label:
                    titles.setdefault(chapter, label)
            if titles:
                return [{'chapter': i, 'title': titles[i]} for i in sorted(titles)]
        except (OSError, KeyError, ValueError, ElementTree.ParseError, BadZipFile):
            continue
    return []


def asset_id(path):
    return sha256(path.encode()).hexdigest()


class TextChapter(HTMLParser):
    """Preserve basic paragraph/heading structure without handing HTML to browsers."""
    blocks = {'h1','h2','h3','h4','h5','h6','p','div','section','li','blockquote','pre','tr','figcaption','figure','ol','ul'}
    omit = {'head','style','script','svg','math','iframe','object','template','audio','video','noscript'}

    def __init__(self, path='', assets=None):
        super().__init__(convert_charrefs=True)
        self.base = posixpath.dirname(path)
        self.assets = assets or {}
        self.lists = []
        self.image_count = 0
        self.ignored = []
        self.tag = 'p'
        self.buffer = []
        self.output = []

    def flush(self):
        if self.buffer:
            clean = re.sub(r'[^\S\n]+', ' ', ''.join(self.buffer)).strip()
            if clean:
                if len(self.output) >= 10000:
                    raise ValueError('This chapter has too many text sections.')
                self.output.append({'kind': self.tag, 'text': clean})
            self.buffer.clear()

    def handle_starttag(self, tag, attrs):
        if tag in self.omit:
            self.ignored.append(tag)
        elif self.ignored:
            return
        elif tag in self.blocks:
            self.flush()
            if tag in ('ol', 'ul'):
                self.lists.append(tag)
            self.tag = ('heading' if re.fullmatch(r'h[1-6]', tag) else 'quote' if tag == 'blockquote'
                        else 'caption' if tag == 'figcaption'
                        else self.lists[-1] if tag == 'li' and self.lists else 'p')
        elif tag == 'br':
            self.buffer.append('\n')
        elif tag == 'img':
            attrs = dict(attrs)
            alt = (attrs.get('alt') or '')[:500]
            try:
                path = member_path(attrs.get('src') or '', self.base)
            except ValueError:
                path = None
            if path in self.assets and self.image_count < 48:
                self.flush()
                self.output.append({'kind': 'image', 'asset': asset_id(path), 'text': alt})
                self.image_count += 1
            elif alt:
                self.buffer.append(' ' + alt + ' ')

    def handle_startendtag(self, tag, attrs):
        if tag not in self.omit:
            self.handle_starttag(tag, attrs)

    def handle_endtag(self, tag):
        if self.ignored:
            if self.ignored[-1] == tag:
                self.ignored.pop()
        elif tag in self.blocks:
            self.flush()
            if tag in ('ol', 'ul') and self.lists and self.lists[-1] == tag:
                self.lists.pop()
            self.tag = 'p'

    def handle_data(self, data):
        if not self.ignored:
            self.buffer.append(data)


@contextmanager
def bounded_archive(stream):
    size = os.fstat(stream.fileno()).st_size
    stream.seek(max(0, size - 65557))
    end = stream.read()
    start = end.rfind(b'PK\x05\x06')
    if start < 0 or len(end) < start + 22:
        raise ValueError('This reading archive is incomplete.')
    disk, central_disk, count, total, central_size, offset, comment = struct.unpack_from('<4H2IH', end, start+4)
    if disk or central_disk or count != total or total > MAX_MEMBERS or central_size > 4*1024*1024 or len(end) != start+22+comment or offset+central_size != size-len(end)+start:
        raise ValueError('This reading archive has unsupported contents.')
    with ZipFile(stream) as book:
        if len(book.infolist()) != total:
            raise ValueError('This reading archive has inconsistent contents.')
        yield book


@contextmanager
def open_archive(location, edition):
    with open_book(*location, edition) as stream, bounded_archive(stream) as book:
        yield book


def read_chapter(location, edition, chapter):
    with open_archive(location, edition) as book:
        sections, assets, nav, ncx = book_index(book)
        if not 0 <= chapter < len(sections):
            raise ValueError('Choose an available chapter.')
        parser = TextChapter(sections[chapter], assets)
        parser.feed(read_member(book, sections[chapter], MAX_CHAPTER))
        parser.close()
        parser.flush()
        return {'chapter': chapter, 'chapters': len(sections), 'blocks': parser.output,
                'contents': contents(book, sections, nav, ncx)}


def read_image(location, edition, identity):
    with open_archive(location, edition) as book:
        _, assets, _, _ = book_index(book)
        path = next((name for name in assets if asset_id(name) == identity), None)
        if path is None:
            raise KeyError(identity)
        raw = member_bytes(book, path, MAX_IMAGE)
        with Image.open(BytesIO(raw)) as image:
            if image.format != RASTER_TYPES[assets[path]] or image.width * image.height > MAX_IMAGE_PIXELS:
                raise ValueError('Unsupported EPUB image.')
            image.thumbnail((2000, 2600))
            with image.convert('RGBA') as cleaned:
                cleaned.info.clear()
                out = BytesIO()
                cleaned.save(out, 'PNG')
        if out.tell() > MAX_IMAGE:
            raise ValueError('This EPUB image exceeds the output limit.')
        return out.getvalue()


READ_ERRORS = (OSError, RuntimeError, KeyError, ValueError, ElementTree.ParseError, BadZipFile, NotImplementedError, Image.DecompressionBombError)
