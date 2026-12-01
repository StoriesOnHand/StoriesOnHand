"""Read Calibre book metadata from a registered local library without modifying it."""
from contextlib import closing
from pathlib import Path, PureWindowsPath
import re
import sqlite3
import stat
import time

from storiesonhand_core.reading_identity import isbn


FORMATS = {'epub', 'pdf', 'azw', 'azw3', 'mobi', 'fb2', 'kepub'}
TABLES = {
    'books': {'id', 'title', 'path'}, 'data': {'book', 'format', 'name'},
    'books_authors_link': {'book', 'author'}, 'authors': {'id', 'name'},
    'identifiers': {'book', 'type', 'val'},
}


def database_state(path):
    status = path.lstat()
    if not stat.S_ISREG(status.st_mode) or status.st_size > 256 * 1024**2 or path.resolve() != path:
        raise ValueError('Calibre inventory requires a regular local metadata.db of at most 256 MiB.')
    # An immutable connection never creates or modifies SQLite sidecar files.
    # Wait for committed changes to reach the main file before publishing a snapshot.
    for suffix in ('-wal', '-journal'):
        try:
            sidecar = path.with_name(path.name + suffix).lstat()
        except FileNotFoundError:
            continue
        if not stat.S_ISREG(sidecar.st_mode) or sidecar.st_size:
            raise ValueError('Calibre is updating its catalog. The previous inventory was kept.')
    return status.st_dev, status.st_ino, status.st_size, status.st_ctime_ns, status.st_mtime_ns


def format_path(root, directory, name, extension):
    if not all(isinstance(s, str) for s in (directory, name, extension)):
        return None
    extension = extension.lower()
    if extension not in FORMATS or not directory or len(directory)>1800 or len(name)>250 or not name:
        return None
    parts = directory.replace('\\', '/').split('/')
    if '/' in name or '\\' in name:
        return None
    parts.append(name + '.' + extension)
    for part in parts:
        if (not part or part in ('.', '..') or part.casefold()=='.storiesonhand-recycle'
                or PureWindowsPath(part).drive or ':' in part or any(ord(c)<32 for c in part)):
            return None
    path = root.joinpath(*parts)
    try:
        if path.resolve(strict=True)==path and path.is_file():
            return str(path)
    except (OSError, RuntimeError):
        pass
    return None


def read_catalog(root, deadline):
    path = root/'metadata.db'
    initial = database_state(path)
    by_book = {}
    owners = {}

    def rows(db, statement, limit):
        for n, row in enumerate(db.execute(statement), 1):
            if n>limit or time.monotonic()>deadline:
                raise ValueError('Calibre inventory work limit reached. The previous inventory was kept.')
            yield row

    with closing(sqlite3.connect(path.as_uri()+'?mode=ro&immutable=1', uri=True, timeout=1)) as db:
        db.execute('PRAGMA trusted_schema=OFF')
        db.execute('PRAGMA query_only=ON')
        db.execute('PRAGMA temp_store=MEMORY')
        db.setlimit(sqlite3.SQLITE_LIMIT_LENGTH, 1024*1024)
        db.set_progress_handler(lambda: int(time.monotonic()>deadline), 1000)
        tables = {row[1] for row in rows(db,'PRAGMA main.table_list',2048)
                  if row[2]=='table'}
        for table, expected in TABLES.items():
            if table not in tables:
                raise ValueError('Unsupported Calibre metadata.db schema.')
            columns = {row[1] for row in db.execute(f'PRAGMA main.table_xinfo({table})') if row[6]==0}
            if not expected.issubset(columns):
                raise ValueError('Unsupported Calibre metadata.db columns.')

        def authorize(action, table, column, database, source):
            if source is None and (action==sqlite3.SQLITE_SELECT or (
                    action==sqlite3.SQLITE_READ and database=='main' and column in TABLES.get(table, ()))):
                return sqlite3.SQLITE_OK
            return sqlite3.SQLITE_DENY
        db.set_authorizer(authorize)

        formats = 'SELECT b.id,b.title,b.path,d.name,d.format FROM data d JOIN books b ON b.id=d.book'
        for book, title, directory, name, extension in rows(db,formats,100000):
            if type(book) is not int or not isinstance(title,str) or not 0<len(title.strip())<=500:
                continue
            file = format_path(root,directory,name,extension)
            if not file:
                continue
            if len(owners)>=30000 and file not in owners:
                raise ValueError('Calibre format limit reached. The previous inventory was kept.')
            if file in owners:
                if owners[file]!=book:
                    owners[file]=None
                continue
            owners[file]=book
            by_book.setdefault(book,{'title':title.strip(), 'authors':[], 'isbn':[]})

        for book, author in rows(db,'SELECT l.book,a.name FROM books_authors_link l JOIN authors a ON a.id=l.author',150000):
            entry = by_book.get(book)
            if entry and isinstance(author,str) and 0<len(author)<=200:
                author = author.replace('|',',')
                if author not in entry['authors']:
                    if len(entry['authors'])>=100:
                        raise ValueError('Calibre contributor limit reached.')
                    entry['authors'].append(author)
        for book, value in rows(db,"SELECT book,val FROM identifiers WHERE type='isbn'",100000):
            entry = by_book.get(book)
            if entry and isinstance(value,str) and len(value)<=32:
                normalized = isbn(value)
                if normalized:
                    for code in (normalized,re.sub('[^0-9X]','',value.upper())):
                        if code not in entry['isbn'] and len(entry['isbn'])<40:
                            entry['isbn'].append(code)

    if database_state(path)!=initial:
        raise ValueError('Calibre catalog changed during inventory. The previous inventory was kept.')
    return [(file,dict(by_book[book],kind='book',refs=[],paths=[file],source='calibre'))
            for file,book in owners.items() if book is not None]
