"""Owner-scoped durable notices. Transport credentials never enter event data."""
import time

SCHEMA='''
CREATE TABLE IF NOT EXISTS notification_event(id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,
 category TEXT NOT NULL,title TEXT NOT NULL,message TEXT NOT NULL,catalog_id INTEGER,
 created REAL NOT NULL,event_key TEXT NOT NULL UNIQUE);
CREATE INDEX IF NOT EXISTS notification_owner_date ON notification_event(owner_id,id);
CREATE TABLE IF NOT EXISTS notification_read(owner_id INTEGER NOT NULL,event_id INTEGER NOT NULL REFERENCES notification_event(id) ON DELETE CASCADE,
 PRIMARY KEY(owner_id,event_id));
CREATE TABLE IF NOT EXISTS notification_delivery(event_id INTEGER NOT NULL,channel_id TEXT NOT NULL,
 revision TEXT NOT NULL,state TEXT NOT NULL DEFAULT 'queued',attempts INTEGER NOT NULL DEFAULT 0,next_attempt REAL NOT NULL DEFAULT 0,
 PRIMARY KEY(event_id,channel_id));
CREATE TABLE IF NOT EXISTS notification_email_challenge(owner_id INTEGER PRIMARY KEY,address TEXT NOT NULL,
 proof TEXT NOT NULL,expires REAL NOT NULL,created REAL NOT NULL,attempts INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS notification_test_rate(owner_id INTEGER PRIMARY KEY,last_test REAL NOT NULL);
'''
CATEGORIES={'request','approval','ready','problem','issue'}


def emit(db,owner,category,title,message,*,catalog_id=None,key):
    if category not in CATEGORIES:raise ValueError('Unknown notification category.')
    if not db.execute("SELECT 1 FROM sqlite_master WHERE name='notification_event'").fetchone():return
    title=' '.join(str(title).split())[:250];message=' '.join(str(message).split())[:2000]
    db.execute('INSERT OR IGNORE INTO notification_event(owner_id,category,title,message,catalog_id,created,event_key) VALUES(?,?,?,?,?,?,?)',
               (owner,category,title,message,catalog_id,time.time(),key))


def request_event(db,request_id,category,message,*,key,administrators=False):
    row=db.execute('SELECT r.owner_id,c.id,c.title FROM request r JOIN catalog c ON c.id=r.catalog_id WHERE r.id=?',(request_id,)).fetchone()
    if not row:return
    emit(db,row[0],category,row[2],message,catalog_id=row[1],key=key+':owner:'+str(row[0]))
    if administrators:emit(db,0,category,row[2],message,catalog_id=row[1],key=key+':administrators')


def list_events(db,principal,page=1,permits=None):
    if type(page) is not int or not 1<=page<=10000:raise ValueError('Choose a notification page.')
    scopes=(principal.id,0 if principal.is_admin else principal.id)
    rows=[];unread=0;offset=(page-1)*40;visible=0
    for encoded in db.execute('''SELECT e.id,e.owner_id,e.category,e.title,e.message,e.catalog_id,e.created,
        CASE WHEN r.event_id IS NULL THEN 0 ELSE 1 END AS isRead FROM notification_event e
        LEFT JOIN notification_read r ON r.event_id=e.id AND r.owner_id=? WHERE e.owner_id IN (?,?) AND e.created>=?
        ORDER BY e.id DESC LIMIT 10000''',(principal.id,*scopes,time.time()-90*86400)):
        item=dict(encoded)
        if permits and not permits(item):continue
        unread+=not item['isRead']
        if offset<=visible<offset+41:
            item['catalogId']=item.pop('catalog_id');item.pop('owner_id');rows.append(item)
        visible+=1
    return {'items':rows[:40],'hasMore':len(rows)>40,'page':page,'unread':unread}


def mark_read(db,principal,identity=None):
    if identity is not None and type(identity) is not int:raise ValueError('Choose a notification.')
    with db:db.execute('''INSERT OR IGNORE INTO notification_read(owner_id,event_id)
        SELECT ?,id FROM notification_event WHERE owner_id IN (?,?) AND (? IS NULL OR id=?)''',
        (principal.id,principal.id,0 if principal.is_admin else principal.id,identity,identity))


def job_event(db,job_id,state):
    if state not in ('available','failed','blocked'):return
    if not db.execute("SELECT 1 FROM sqlite_master WHERE name='notification_event'").fetchone():return
    job=db.execute('SELECT unit_key FROM acquisition_job WHERE id=?',(job_id,)).fetchone()
    if not job or job[0].startswith('season-pack:'):return
    for row in db.execute('SELECT request_id FROM job_subscription WHERE job_id=?',(job_id,)):
        request=row[0]
        if state=='available':
            if db.execute("SELECT 1 FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.detached=0 AND j.unit_key='title' AND j.state IN ('queued','expanding','searching')",(request,)).fetchone():continue
            units=db.execute("""SELECT state FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id
                WHERE s.request_id=? AND j.detached=0 AND j.unit_key<>'title' AND j.unit_key NOT LIKE 'season-pack:%'""",(request,)).fetchall()
            if units and any(r[0]!='available' for r in units):continue
            monitoring=db.execute("""SELECT 1 FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id
                WHERE s.request_id=? AND j.detached=0 AND j.state='monitoring'""",(request,)).fetchone()
            message='New episodes or chapters are ready in your library.' if monitoring else 'Ready in your library.'
            # Ongoing series and retained-copy upgrades are summarized, not a
            # separate external message for every chapter or track.
            key='ready:'+str(request)+':'+str(int(time.time()//3600))
            request_event(db,request,'ready',message,key=key)
        else:
            request_event(db,request,'problem','This request needs attention. Open Requests for details.',key='problem:'+str(request)+':'+str(int(time.time()//3600)),administrators=True)
