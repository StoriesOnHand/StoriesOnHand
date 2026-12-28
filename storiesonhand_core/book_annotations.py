"""Private, edition-specific annotations stored as plain text."""
from datetime import datetime, timezone


def text(value):
    if not isinstance(value, str) or not 0 < len(value.strip()) <= 1000 or '\0' in value:
        raise ValueError('Enter a note of up to 1,000 characters.')
    return value.strip()


class BookAnnotations:
    def __init__(self, db, owner, identity, edition):
        self.db = db
        self.scope = (owner, identity, edition)

    def list(self):
        return [{'id': i, 'kind': kind, 'chapter': chapter, 'offset': offset,
                 'text': note, 'updatedAt': stamp}
                for i, kind, chapter, offset, note, stamp in self.db.execute(
                    '''SELECT id,kind,chapter,offset,text,updated_at FROM book_annotation
                       WHERE owner_id=? AND catalog_id=? AND edition=? ORDER BY chapter,offset,id''', self.scope)]

    def create(self, body, chapters):
        if not isinstance(body, dict) or set(body) - {'kind','chapter','offset','text'}:
            raise ValueError('Choose a bookmark or note.')
        kind, chapter, offset = body.get('kind'), body.get('chapter'), body.get('offset')
        if kind not in ('bookmark','note') or type(chapter) is not int or not 0<=chapter<chapters or type(offset) is not int or not 0<=offset<=10000:
            raise ValueError('Choose a valid reading location.')
        if kind=='bookmark' and body.get('text') not in (None,''):
            raise ValueError('Bookmarks do not contain notes.')
        note=text(body.get('text')) if kind=='note' else ''
        stamp=datetime.now(timezone.utc).isoformat()
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            count=self.db.execute('SELECT count(*) FROM book_annotation WHERE owner_id=? AND catalog_id=? AND edition=?', self.scope).fetchone()[0]
            if count>=300:
                raise ValueError('This edition has 300 annotations. Remove one first.')
            self.db.execute('''INSERT INTO book_annotation(owner_id,catalog_id,edition,kind,chapter,offset,text,created_at,updated_at)
                VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING''', (*self.scope,kind,chapter,offset,note,stamp,stamp))
        return self.list()

    def change(self, annotation, body=None, *, delete=False):
        with self.db:
            if delete:
                cursor=self.db.execute('DELETE FROM book_annotation WHERE owner_id=? AND catalog_id=? AND edition=? AND id=?',
                                       (*self.scope,annotation))
            else:
                if not isinstance(body,dict) or set(body)!={'text'}:
                    raise ValueError('Enter an updated note.')
                cursor=self.db.execute('''UPDATE book_annotation SET text=?,updated_at=?
                    WHERE owner_id=? AND catalog_id=? AND edition=? AND id=? AND kind='note' ''',
                    (text(body['text']),datetime.now(timezone.utc).isoformat(),*self.scope,annotation))
        return self.list() if cursor.rowcount==1 else None
