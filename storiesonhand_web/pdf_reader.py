"""Allowlisted, bounded reading of locally matched PDFs."""
from contextlib import contextmanager
import os

from . import book_reader, comic_reader

MAX_PDF_BYTES = 48 * 1024 * 1024


def candidates(config, inventory, db, identity, item, principal):
    if item['kind'] not in comic_reader.KINDS:
        return {}
    return book_reader.reading_candidates(config, inventory, db, identity, item, principal, ('.pdf',),
                                         max_size=MAX_PDF_BYTES)


@contextmanager
def open_pdf(location, edition):
    with book_reader.open_book(*location, edition) as stream:
        size = os.fstat(stream.fileno()).st_size
        if not 5 <= size <= MAX_PDF_BYTES or stream.read(5) != b'%PDF-':
            raise ValueError('This PDF is unsupported or exceeds the preview limit.')
        stream.seek(0)
        yield stream, size
