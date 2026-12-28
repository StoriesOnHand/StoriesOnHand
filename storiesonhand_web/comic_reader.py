"""Read local CBZ pages without returning archive bytes or names to the browser."""
from io import BytesIO
from pathlib import PurePosixPath

from .raster import Image

from . import book_reader, comic_pages

KINDS = frozenset({'book', 'manga', 'manhwa', 'comic', 'webtoon'})
FORMATS = {'.jpg': 'JPEG', '.jpeg': 'JPEG', '.png': 'PNG', '.webp': 'WEBP'}
MAX_PAGE_BYTES = 32 * 1024 * 1024
MAX_OUTPUT_BYTES = 8 * 1024 * 1024
MAX_PAGES = 2500


def candidates(config, inventory, db, identity, item, principal):
    if item['kind'] not in KINDS:
        return {}
    return book_reader.reading_candidates(config, inventory, db, identity, item, principal, ('.cbz',))


def page_names(archive):
    members = archive.infolist()
    if len({entry.filename for entry in members}) != len(members):
        raise ValueError('This CBZ contains duplicate files.')
    pages = []
    for entry in members:
        path = PurePosixPath(entry.filename)
        if path.is_absolute() or '..' in path.parts or '\\' in entry.filename:
            raise ValueError('This CBZ contains unsupported paths.')
        if path.suffix.casefold() not in FORMATS or entry.is_dir() or any(p.startswith('.') or p == '__MACOSX' for p in path.parts):
            continue
        if entry.flag_bits & 1 or not 0 < entry.file_size <= MAX_PAGE_BYTES:
            raise ValueError('A CBZ page is protected or too large.')
        pages.append(entry.filename)
    if not 0 < len(pages) <= MAX_PAGES:
        raise ValueError('The CBZ has no supported pages or exceeds the page limit.')
    return sorted(pages, key=comic_pages.order)


def page_count(location, edition):
    with book_reader.open_archive(location, edition) as archive:
        return len(page_names(archive))


def page(location, edition, number):
    with book_reader.open_archive(location, edition) as archive:
        pages = page_names(archive)
        if not 0 <= number < len(pages):
            raise KeyError(number)
        name = pages[number]
        raw = book_reader.member_bytes(archive, name, MAX_PAGE_BYTES)
    with Image.open(BytesIO(raw)) as image:
        if image.format != FORMATS[PurePosixPath(name).suffix.casefold()]:
            raise ValueError('Unexpected CBZ image format.')
        comic_pages.dimensions(image.width, image.height)
        image.thumbnail((1600, 3200))
        with comic_pages.rgb_page(image) as rgb:
            rgb.info.clear()
            out = BytesIO()
            rgb.save(out, 'JPEG', quality=88)
    if out.tell() > MAX_OUTPUT_BYTES:
        raise ValueError('CBZ page exceeds the output limit.')
    return out.getvalue()
