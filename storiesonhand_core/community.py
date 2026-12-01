"""Personal watchlists, administrator blocks and owner-scoped media issues."""
from datetime import datetime,timezone

SCHEMA='''
CREATE TABLE IF NOT EXISTS watchlist(user_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL REFERENCES catalog(id),created_at TEXT NOT NULL,PRIMARY KEY(user_id,catalog_id));
CREATE TABLE IF NOT EXISTS reading_shelf(id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,name TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS reading_shelf_owner ON reading_shelf(owner_id);
CREATE TABLE IF NOT EXISTS reading_shelf_title(shelf_id INTEGER NOT NULL REFERENCES reading_shelf(id) ON DELETE CASCADE,
 catalog_id INTEGER NOT NULL REFERENCES catalog(id) ON DELETE CASCADE,PRIMARY KEY(shelf_id,catalog_id));
CREATE TABLE IF NOT EXISTS blocked_title(ref TEXT PRIMARY KEY,catalog_id INTEGER NOT NULL REFERENCES catalog(id),created_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS media_issue(id INTEGER PRIMARY KEY,catalog_id INTEGER NOT NULL REFERENCES catalog(id),owner_id INTEGER NOT NULL,type TEXT NOT NULL,state TEXT NOT NULL DEFAULT 'open',body TEXT NOT NULL,created_at TEXT NOT NULL,updated_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS issue_comment(id INTEGER PRIMARY KEY,issue_id INTEGER NOT NULL REFERENCES media_issue(id),author_id INTEGER NOT NULL,body TEXT NOT NULL,created_at TEXT NOT NULL);
'''
ISSUE_TYPES={'video':'Picture / video','audio':'Audio','subtitles':'Subtitles','missing':'Missing content','reading':'Reading / pages','metadata':'Title / metadata','other':'Something else'}
def stamp():return datetime.now(timezone.utc).isoformat()

def notify(db,identity,message,key,administrators=False):
    from .notifications import emit
    row=db.execute('SELECT i.owner_id,i.catalog_id,c.title FROM media_issue i JOIN catalog c ON c.id=i.catalog_id WHERE i.id=?',(identity,)).fetchone()
    if not row:return
    emit(db,row[0],'issue',row[2],message,catalog_id=row[1],key=key+':owner')
    if administrators:emit(db,0,'issue',row[2],message,catalog_id=row[1],key=key+':administrators')


def text(value):
    if not isinstance(value,str) or not 3<=len(value.strip())<=3000:raise ValueError('Describe the issue in 3–3,000 characters.')
    return value.strip()


class Community:
    def __init__(self,db):self.db=db

    def blocks(self):return {row[0] for row in self.db.execute('SELECT ref FROM blocked_title')}

    def watch(self,user,catalog_id,enabled):
        with self.db:
            if enabled:self.db.execute('INSERT INTO watchlist VALUES(?,?,?) ON CONFLICT DO NOTHING',(user,catalog_id,stamp()))
            else:self.db.execute('DELETE FROM watchlist WHERE user_id=? AND catalog_id=?',(user,catalog_id))

    def issue(self,principal,identity):
        row=self.db.execute('SELECT * FROM media_issue WHERE id=?',(identity,)).fetchone()
        if row is None:raise ValueError('Issue not found.')
        from .privileges import allows
        if row['owner_id']!=principal.id and not allows(self.db,principal,'issues.view'):raise PermissionError('This issue belongs to another account.')
        return dict(row)

    def create(self,principal,catalog_id,kind,body):
        if kind not in ISSUE_TYPES:raise ValueError('Choose the kind of issue.')
        body=text(body)
        with self.db:
            if self.db.execute("SELECT count(*) FROM media_issue WHERE owner_id=? AND state='open'",(principal.id,)).fetchone()[0]>=50:raise ValueError('You already have 50 open issues. Update an existing report instead.')
            identity=self.db.execute('INSERT INTO media_issue(catalog_id,owner_id,type,body,created_at,updated_at) VALUES(?,?,?,?,?,?)',(catalog_id,principal.id,kind,body,stamp(),stamp())).lastrowid
            notify(self.db,identity,'An issue was reported. Open Issues for details.','issue:'+str(identity),administrators=True)
            return identity

    def comment(self,principal,identity,body):
        row=self.issue(principal,identity);body=text(body)
        from .privileges import allows
        if row['owner_id']!=principal.id and not allows(self.db,principal,'issues.reply'):raise PermissionError('Issue reply permission is required.')
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            from .privileges import active
            current=self.issue(principal,identity)
            if not active(self.db,principal) or current['owner_id']!=principal.id and not allows(self.db,principal,'issues.reply'):raise PermissionError('Issue reply permission is required.')
            from .request_policy import check_actor_content
            check_actor_content(self.db,principal,[current['catalog_id']])
            if self.db.execute('SELECT count(*) FROM issue_comment WHERE issue_id=?',(identity,)).fetchone()[0]>=200:raise ValueError('This issue has reached its comment limit.')
            comment=self.db.execute('INSERT INTO issue_comment(issue_id,author_id,body,created_at) VALUES(?,?,?,?)',(identity,principal.id,body,stamp())).lastrowid
            notify(self.db,identity,'There is a new reply to your issue.' if principal.is_admin else 'An issue has a new reply.','comment:'+str(comment),administrators=not principal.is_admin)
            self.db.execute('UPDATE media_issue SET updated_at=? WHERE id=?',(stamp(),identity))

    def state(self,principal,identity,state):
        row=self.issue(principal,identity)
        if state not in ('open','resolved'):raise ValueError('Choose Open or Resolved.')
        from .privileges import allows
        if (state=='resolved' or row['owner_id']!=principal.id) and not allows(self.db,principal,'issues.resolve'):raise PermissionError('Issue resolution permission is required.')
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            from .privileges import active
            current=self.issue(principal,identity)
            if not active(self.db,principal) or (state=='resolved' or current['owner_id']!=principal.id) and not allows(self.db,principal,'issues.resolve'):raise PermissionError('Issue resolution permission is required.')
            from .request_policy import check_actor_content
            check_actor_content(self.db,principal,[current['catalog_id']])
            self.db.execute('UPDATE media_issue SET state=?,updated_at=? WHERE id=?',(state,stamp(),identity))
            if row['state']!=state:notify(self.db,identity,'This issue is now '+state+'.','issue-state:'+str(identity)+':'+stamp(),administrators=not principal.is_admin)
