"""Instance-wide browsing visibility; content permissions remain independent."""
import json
import os
from .content_policy import KINDS, VIDEO


def type_visible(item,visible):
    categories=item.get('categories',[])
    return item.get('kind') in visible or isinstance(categories,list) and any(isinstance(kind,str) and kind in KINDS and kind in visible for kind in categories)


class MediaTypes:
    def __init__(self,db):self.db=db

    @staticmethod
    def normalize(value):
        if not isinstance(value,list) or not 1<=len(value)<=len(KINDS) or any(not isinstance(kind,str) or kind not in KINDS for kind in value) or len(set(value))!=len(value):raise ValueError('Select at least one of the listed media types.')
        return [kind for kind in KINDS if kind in value]

    def get(self):
        if os.getenv("STORIESONHAND_VIDEO_ONLY") == "1":return list(VIDEO)
        row=self.db.execute("SELECT value FROM engine_setting WHERE key='visible-media-types'").fetchone()
        if row:
            try:return self.normalize(json.loads(row[0]))
            except (ValueError,TypeError):pass
        return list(KINDS)

    def save(self,principal,body):
        if not isinstance(body,dict) or set(body)!={'visibleKinds'}:raise ValueError('Choose the media types to show.')
        kinds=self.normalize(body['visibleKinds'])
        if os.getenv('STORIESONHAND_VIDEO_ONLY') == '1' and kinds != list(VIDEO):
            raise ValueError('This installation is restricted to video.')
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            actor=self.db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(principal.id,)).fetchone()
            if not principal.is_admin or not actor or not actor[0] or actor[1] or actor[2]:raise PermissionError('Only active administrators can change media types.')
            self.db.execute("INSERT INTO engine_setting VALUES('visible-media-types',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",(json.dumps(kinds),))
        return kinds
