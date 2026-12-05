"""Bounded, title-level administrator activity; never changes acquisition jobs."""
import re
import time

ACTIVE = ('searching', 'expanding', 'submitting', 'downloading', 'downloaded', 'importing')
WAITING = ('requested', 'queued', 'waiting', 'paused', 'manual', 'retrying', 'monitoring')
READY = ('available', 'ready')
ATTENTION = ('failed', 'error', 'blocked', 'uncertain')
PAGE_SIZE = 10
DETAIL_PAGE_SIZE = 12


def _page(value):
    try:
        return max(1, int(value))
    except (TypeError, ValueError, OverflowError):
        raise ValueError('Choose a valid page.') from None


def activity_jobs(db, *, status='current', kind='', query='', page=1):
    if status not in ('current', 'active', 'waiting', 'attention', 'completed', 'all'):
        raise ValueError('Choose a valid job status.')
    page = _page(page)
    query = str(query).strip()[:150]
    # Expanded parents describe scheduling, not an extra episode/chapter. Keep
    # monitoring visible at title level without counting it as an unready unit.
    cte = '''WITH title_status AS (
        SELECT catalog_id,max(state='monitoring') AS monitoring,
          max(unit_key<>'title') AS has_children FROM acquisition_job
        WHERE detached=0 AND state<>'removed' GROUP BY catalog_id
      ), units AS (
        SELECT j.*,c.title,c.kind,t.monitoring,
          CASE WHEN j.state IN ({active}) THEN 'active'
               WHEN j.state IN ({ready}) THEN 'ready'
               WHEN j.state IN ({waiting}) THEN 'waiting' ELSE 'attention' END AS bucket
        FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id
          JOIN title_status t ON t.catalog_id=j.catalog_id
        WHERE j.detached=0 AND j.state NOT IN ('expanded','removed')
          AND NOT(j.state='monitoring' AND j.unit_key='title' AND t.has_children=1)
      ), grouped AS (
        SELECT catalog_id,title,kind,count(*) AS total,
          sum(bucket='active') AS active,sum(bucket='waiting') AS waiting,
          sum(bucket='ready') AS ready,sum(bucket='attention') AS attention,
          max(updated) AS updated,max(monitoring) AS monitoring
        FROM units GROUP BY catalog_id
      ) '''.format(active=','.join('?' for _ in ACTIVE), ready=','.join('?' for _ in READY),
                   waiting=','.join('?' for _ in WAITING))
    params = [*ACTIVE, *READY, *WAITING]
    where = {
        'current': '(ready<total OR monitoring=1)', 'active': 'active>0',
        'waiting': '(waiting>0 OR monitoring=1)', 'attention': 'attention>0',
        'completed': 'ready=total AND monitoring=0', 'all': '1=1',
    }[status]
    if kind:
        where += ' AND kind=?'
        params.append(kind)
    if query:
        # Literal substring matching: percent/underscore are not search wildcards.
        job=re.fullmatch(r'(?:job\s*)?#([1-9][0-9]{0,17})',query,re.I)
        if job:
            where+=" AND catalog_id IN (SELECT catalog_id FROM acquisition_job WHERE id=? AND detached=0 AND state<>'removed')";params.append(int(job[1]))
        else:
            where += ' AND instr(lower(title),lower(?))>0';params.append(query)
    total = db.execute(cte+'SELECT count(*) FROM grouped WHERE '+where, params).fetchone()[0]
    pages = max(1, (total + PAGE_SIZE - 1) // PAGE_SIZE)
    page = min(page, pages)
    rows = db.execute(cte+'SELECT * FROM grouped WHERE '+where+'''
        ORDER BY (active>0) DESC,(attention>0) DESC,updated DESC,catalog_id DESC
        LIMIT ? OFFSET ?''', [*params, PAGE_SIZE, (page-1)*PAGE_SIZE]).fetchall()
    items = []
    for row in rows:
        item = dict(row)
        item['monitoring'] = bool(item['monitoring'])
        item['state'] = ('attention' if item['attention'] else 'active' if item['active']
                         else 'waiting' if item['waiting'] else 'monitoring' if item['monitoring'] else 'ready')
        items.append(item)
    counts = [dict(row) for row in db.execute(cte+'SELECT state,count(*) AS count FROM units GROUP BY state',
                                            [*ACTIVE, *READY, *WAITING])]
    return {'items': items, 'page': page, 'pages': pages, 'total': total, 'stateCounts': counts,
            'pageSize': PAGE_SIZE, 'status': status, 'kind': kind, 'query': query}


def _unit_label(key, chapter):
    episode = re.fullmatch(r's([0-9]{1,4})e([0-9]{1,5})', key, re.I)
    if episode:
        return f'S{int(episode[1]):02}E{int(episode[2]):02}'
    if key.startswith('chapter:'):
        return f'Chapter {chapter}' if re.fullmatch(r'[0-9]{1,8}(?:\.[0-9]{1,4})?', str(chapter)) else 'Chapter'
    if key.startswith('season-pack:'):
        span=key.removeprefix('season-pack:')
        return f'Season {span} pack' if re.fullmatch(r'[0-9]{1,4}(?:-[0-9]{1,4})*',span) else 'Season pack'
    return 'Full title' if key == 'title' else 'Requested item'


def activity_details(db, catalog_id, *, page=1):
    """Fetch one bounded page on demand. Never include paths, source URLs or client identifiers."""
    page = _page(page)
    scope = "j.catalog_id=? AND j.detached=0 AND j.state NOT IN ('expanded','removed')"
    total = db.execute('SELECT count(*) FROM acquisition_job j WHERE '+scope, (catalog_id,)).fetchone()[0]
    pages = max(1, (total + DETAIL_PAGE_SIZE - 1) // DETAIL_PAGE_SIZE)
    page = min(page, pages)
    rows = db.execute(f"""SELECT j.id,j.unit_key,j.state,j.progress,j.message,j.updated,
        json_extract(CASE WHEN json_valid(j.unit) THEN j.unit ELSE '{{}}' END,'$.number') AS chapter,
        substr(j.client_id,1,instr(j.client_id,':')-1) AS client,
        e.sampled_at,e.seconds,o.kind AS observation
        FROM acquisition_job j
        LEFT JOIN acquisition_transfer_estimate e ON e.job_id=j.id AND e.client_id=j.client_id
        LEFT JOIN acquisition_client_observation o ON o.job_id=j.id AND o.client_id=j.client_id
        WHERE {scope}
        ORDER BY CASE WHEN j.state IN ('failed','error','blocked','uncertain') THEN 0
                      WHEN j.state IN ('downloading','importing','submitting') THEN 1
                      WHEN j.state IN ('available','ready') THEN 3 ELSE 2 END,
                 j.updated DESC,j.id DESC LIMIT ? OFFSET ?""",
        (catalog_id, DETAIL_PAGE_SIZE, (page-1)*DETAIL_PAGE_SIZE)).fetchall()
    stamp = int(time.time())
    clients = {'sabnzbd': 'SABnzbd', 'qbittorrent': 'qBittorrent', 'qbittorrent-shared': 'qBittorrent',
               'suwayomi': 'Suwayomi', 'native-chapter': 'Reading source', 'public': 'Open catalog'}
    items = []
    for row in rows:
        age = stamp-row['sampled_at'] if row['sampled_at'] is not None else None
        remaining = (row['seconds']-age if row['state']=='downloading' and age is not None
                     and 0 <= age <= 120 and row['seconds'] > age else None)
        items.append({'id':row['id'], 'label':_unit_label(row['unit_key'],row['chapter']),
                      'state':row['state'], 'percent':max(0,min(100,round(row['progress'] or 0))),
                      'message':(row['message'] or '')[:420], 'updated':row['updated'],
                      'client':clients.get(row['client']), 'secondsLeft':remaining,
                      'observation':row['observation']})
    return {'items':items,'page':page,'pages':pages,'total':total}
