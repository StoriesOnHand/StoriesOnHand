"""Private, download-only OPDS 1.x interoperability for matched EPUB editions."""
from datetime import datetime, timezone
from hashlib import sha256
import re
import secrets
from urllib.parse import urlencode
from xml.etree import ElementTree as ET


SCHEMA = """
CREATE TABLE IF NOT EXISTS reader_device(
    id TEXT PRIMARY KEY, owner_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
    label TEXT NOT NULL, digest TEXT NOT NULL, expires INTEGER NOT NULL
)
"""
FEED = 'application/atom+xml;profile=opds-catalog;kind=acquisition'
EPUB = 'application/epub+zip'
TOKEN = re.compile(r'[a-zA-Z0-9_-]{43}')
DEVICE = re.compile(r'soh-[0-9a-f]{24}')


def digest(code):
    return sha256(code.encode('ascii')).hexdigest()


def credential():
    return 'soh-' + secrets.token_hex(12), secrets.token_urlsafe(32)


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
    text(feed, 'title', 'Stories on Hand books')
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
        for edition in choices:
            link(entry, f'{url}/{identity}/{edition}.epub', 'http://opds-spec.org/acquisition', EPUB)
    return ET.tostring(feed, encoding='utf-8', xml_declaration=True)
