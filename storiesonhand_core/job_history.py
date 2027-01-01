"""Bounded, transactional video job history. Never copy raw job payloads."""
import re
from .activity import ACTIVE, WAITING, READY, ATTENTION, _page, _unit_label

GROUPS = {'active': ACTIVE, 'waiting': WAITING, 'completed': READY, 'attention': ATTENTION}
KNOWN = (*ACTIVE, *WAITING, *READY, *ATTENTION, 'removed', 'expanded', 'cancelled')
PAGE = 12
EVENTS = 25
SEED_REVIEW = "CASE WHEN json_valid(j.unit) THEN json_extract(j.unit,'$._managedSeed.cleanupAttempt') IS NOT NULL AND json_extract(j.unit,'$._managedSeed.reviewedAt') IS NULL ELSE 0 END"


PENDING_SEED = """
CASE WHEN json_valid(j.unit) THEN j.state IN ('available','expanded')
    AND json_type(j.unit,'$._managedSeed.cleanupAttempt') IS NULL
    AND json_type(j.unit,'$._managedSeed.removed') IS NULL
    AND json_type(j.unit,'$._managedSeed.reviewedAt') IS NULL
    AND json_type(j.unit,'$._managedSeed.hash')='text'
    AND length(json_extract(j.unit,'$._managedSeed.hash')) IN (40,64)
    END
"""

# Expose only the original numeric minimum for this managed submission.
SEED_MINIMUM = """
CASE WHEN json_valid(j.unit) THEN CASE WHEN
    j.detached=0 AND j.client_id='qbittorrent:gather-'||j.id||'-'||j.selected_release
    AND json_extract(j.unit,'$._managedSeed.release')=j.selected_release
    AND json_type(j.unit,'$._managedSeed.minutes')='integer'
    AND json_extract(j.unit,'$._managedSeed.minutes') BETWEEN 1 AND 525600
    THEN json_extract(j.unit,'$._managedSeed.minutes') END END
"""


def install(db):
    db.executescript("""
        CREATE TABLE IF NOT EXISTS video_job_event(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            job_id INTEGER NOT NULL,
            occurred TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
            state TEXT NOT NULL,
            selected INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS video_event_job ON video_job_event(job_id,id);
        CREATE TRIGGER IF NOT EXISTS video_event_trim AFTER INSERT ON video_job_event
        BEGIN
            DELETE FROM video_job_event WHERE id<=NEW.id-10000;
        END;
        CREATE TRIGGER IF NOT EXISTS video_event_delete AFTER DELETE ON acquisition_job
        BEGIN
            DELETE FROM video_job_event WHERE job_id=OLD.id;
        END;
    """)
    for action, condition, reset, selected in (
        ('INSERT', '1', '1', 'NEW.selected_release IS NOT NULL'),
        ('UPDATE', '''OLD.state IS NOT NEW.state OR OLD.detached IS NOT NEW.detached
            OR OLD.selected_release IS NOT NEW.selected_release OR OLD.catalog_id IS NOT NEW.catalog_id''',
         'OLD.catalog_id IS NOT NEW.catalog_id',
         'NEW.selected_release IS NOT NULL AND OLD.selected_release IS NOT NEW.selected_release'),
    ):
        db.executescript(f"""
            CREATE TRIGGER IF NOT EXISTS video_event_{action} AFTER {action} ON acquisition_job
            WHEN {condition}
            BEGIN
                DELETE FROM video_job_event WHERE job_id=NEW.id AND ({reset});
                INSERT INTO video_job_event(job_id,state,selected)
                SELECT NEW.id,CASE WHEN NEW.detached THEN 'detached'
                    WHEN NEW.state IN {KNOWN} THEN NEW.state ELSE 'other' END, {selected}
                WHERE EXISTS(SELECT 1 FROM catalog WHERE id=NEW.catalog_id AND kind IN ('movie','tv','anime'));
            END;
        """)


def missing_transfer(row):
    from .client_observation import MISSING
    return (not row['detached'] and row['state']=='blocked' and row['message']==MISSING
            and bool(row['selected_release']) and (row['client_id'] or '').startswith(('sabnzbd:', 'qbittorrent:', 'qbittorrent-shared:')))


def history(db, args):
    query = args.get('q', '').strip()[:150]
    status = args.get('status', 'all')
    where = ["c.kind IN ('movie','tv','anime')"]
    params = []
    if status == 'detached':
        where.append('j.detached=1')
    elif status in GROUPS:
        states='j.state IN (' + ','.join('?' for _ in GROUPS[status]) + ')'
        if status=='attention':
            states='('+states+' OR '+SEED_REVIEW+')'
        where.append('j.detached=0 AND '+states)
        params.extend(GROUPS[status])
    elif status != 'all':
        raise ValueError('Choose a valid job status.')
    exact = re.fullmatch('#([0-9]{1,19})', query)
    if exact:
        where.append('j.id=?')
        params.append(int(exact[1]) if int(exact[1]) < 2**63 else -1)
    elif query:
        where.append("instr(lower(replace(c.title,'’',char(39))),lower(?))>0")
        params.append(query.replace('’', "'"))
    source = ' FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id WHERE ' + ' AND '.join(where)
    total = db.execute('SELECT count(*)' + source, params).fetchone()[0]
    pages = max(1, (total + PAGE - 1) // PAGE)
    page = min(pages, _page(args.get('page', 1)))
    offset = min(399, _page(args.get('eventPage', 1))-1) if exact else 0
    items = []
    for row in db.execute('SELECT j.id,c.title,j.unit_key,j.detached,j.state,j.updated,j.progress,j.client_id,j.selected_release,j.message,' + SEED_REVIEW + ' AS seed_review,' + SEED_MINIMUM + ' AS seed_minimum,' + PENDING_SEED + ' AS pending_seed' +
                          source + ' ORDER BY j.updated DESC,j.id DESC LIMIT ? OFFSET ?',
                          [*params, PAGE, (page-1)*PAGE]):
        events = db.execute('''SELECT occurred,state,selected FROM video_job_event
            WHERE job_id=? ORDER BY id DESC LIMIT ? OFFSET ?''',
            (row['id'], EVENTS+1, offset*EVENTS)).fetchall()
        state = row['state'] if row['state'] in KNOWN else 'other'
        items.append(dict(id=row['id'], seedMinimumMinutes=row['seed_minimum'],
                          canCheckSeed=bool(row['seed_minimum'] and row['pending_seed']), seedReview=bool(row['seed_review']), missingRelease=row['selected_release'] if missing_transfer(row) else None,
                          title=row['title'], label=_unit_label(row['unit_key'], None),
                          state='detached' if row['detached'] else state, updated=row['updated'],
                          percent=max(0,min(100,round(row['progress'] or 0))),
                          events=[dict(e) for e in events[:EVENTS]], more=len(events)>EVENTS))
    return dict(items=items, page=page, pages=pages, total=total, eventPage=offset+1)
