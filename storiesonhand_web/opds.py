"""Private, download-only OPDS 1.x interoperability for matched reading files."""
from contextlib import contextmanager
from datetime import datetime, timezone
from hashlib import sha256
import os
import re
import secrets
import stat
from urllib.parse import urlencode
from xml.etree import ElementTree as ET

from . import book_reader, comic_reader, pdf_reader


FEED = 'application/atom+xml;profile=opds-catalog;kind=acquisition'
FORMATS = {'epub': 'application/epub+zip', 'cbz': 'application/vnd.comicbook+zip', 'pdf': 'application/pdf'}
KINDS = comic_reader.KINDS
TOKEN = re.compile(r'[a-zA-Z0-9_-]{43}')
DEVICE = re.compile(r'soh-[0-9a-f]{24}')


def digest(code):
    return sha256(code.encode('ascii')).hexdigest()


def credential():
    return 'soh-' + secrets.token_hex(12), secrets.token_urlsafe(32)


def editions(config, inventory, db, identity, item, principal, extension=None):
    if item['kind'] not in KINDS:
        return {}
    extensions = {'.pdf', '.cbz'}
    if item['kind'] == 'book':
        extensions.add('.epub')
    if extension:
        extensions.intersection_update({'.' + extension})
    if not extensions:
        return {}
    return book_reader.reading_candidates(config, inventory, db, identity, item, principal, extensions,
                                          format_limits={'.pdf': pdf_reader.MAX_PDF_BYTES})


@contextmanager
def open_edition(location, edition, extension):
    if extension == 'pdf':
        with pdf_reader.open_pdf(location, edition) as verified:
            yield verified
        return
    with book_reader.open_book(*location, edition) as stream:
        if extension == 'cbz':
            # Check archive metadata only, without extracting any member.
            with book_reader.bounded_archive(stream) as archive:
                members = archive.infolist()
                names = set()
                total = 0
                for member in members:
                    name = member.orig_filename.rstrip('/')
                    normalized = name.casefold()
                    if (not name or normalized in names or '\\' in name or ':' in name
                            or any(part in ('', '.', '..') for part in name.split('/'))
                            or any(ord(char) < 32 for char in name) or member.flag_bits & 1
                            or (member.create_system == 3 and stat.S_IFMT(member.external_attr >> 16)
                                not in (0, stat.S_IFREG, stat.S_IFDIR))):
                        raise ValueError('Unsupported comic archive entry.')
                    names.add(normalized)
                    total += member.file_size
                if total > book_reader.MAX_BOOK:
                    raise ValueError('Comic archive exceeds the expanded size limit.')
                comic_reader.page_names(archive)
            stream.seek(0)
        yield stream, os.fstat(stream.fileno()).st_size


def atom(url, after, next_id, query, entries):
    updated = datetime.now(timezone.utc).isoformat(timespec='seconds').replace('+00:00', 'Z')
    feed = ET.Element('feed', xmlns='http://www.w3.org/2005/Atom')
    def text(parent, tag, content):
        element = ET.SubElement(parent, tag)
        element.text = re.sub(r'[\x00-\x08\x0b\x0c\x0e-\x1f\ud800-\udfff\ufffe\uffff]', '', str(content))
        return element
    link = lambda parent, href, rel, media: ET.SubElement(parent, 'link', href=href, rel=rel, type=media)
    def page(cursor=0):
        values = {key:value for key,value in {'q':query,'after':cursor}.items() if value}
        return url + ('?' + urlencode(values) if values else '')
    text(feed, 'id', page(after))
    text(feed, 'title', 'Stories on Hand reading library')
    text(feed, 'updated', updated)
    text(ET.SubElement(feed, 'author'), 'name', 'Stories on Hand')
    link(feed, page(after), 'self', FEED)
    link(feed, url, 'start', FEED)
    if next_id:
        link(feed, page(next_id), 'next', FEED)
    for identity, item, choices in entries:
        entry = ET.SubElement(feed, 'entry')
        text(entry, 'id', url + '/' + str(identity))
        text(entry, 'title', item['title'])
        text(entry, 'updated', updated)
        for author in item.get('authors', [])[:12]:
            text(ET.SubElement(entry, 'author'), 'name', author)
        if item.get('description'):
            text(entry, 'summary', item['description'][:2000]).set('type', 'text')
        for edition, (_, relative) in choices.items():
            extension = relative.suffix.lower()[1:]
            link(entry, f'{url}/{identity}/{edition}.{extension}', 'http://opds-spec.org/acquisition',
                 FORMATS[extension]).set('title', extension.upper())
    return ET.tostring(feed, encoding='utf-8', xml_declaration=True)
