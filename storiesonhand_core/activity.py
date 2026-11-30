"""Bounded, title-level administrator activity; never changes acquisition jobs."""
import re

ACTIVE = ('searching', 'expanding', 'submitting', 'downloading', 'downloaded', 'importing')
WAITING = ('requested', 'queued', 'waiting', 'paused', 'manual', 'retrying', 'monitoring')
READY = ('available', 'ready')
ATTENTION = ('failed', 'error', 'blocked', 'uncertain')
PAGE_SIZE = 10


def activity_jobs(db, *, status='current', kind='', query='', page=1):
    if status not in ('current', 'active', 'waiting', 'attention', 'completed', 'all'):
        raise ValueError('Choose a valid job status.')
    try:
        page = max(1, int(page))
    except (TypeError, ValueError, OverflowError):
        raise ValueError('Choose a valid page.') from None
    query = str(query).strip()[:150]
    # Expanded parents describe scheduling, not an extra episode/chapter. Keep
    # monitoring visible at title level without counting it as an unready unit.
    cte = '''WITH title_status AS (
        SELECT catalog_id,max(state='monitoring') AS monitoring,
          max(unit_key<>'title') AS has_children FROM acquisition_job
        WHERE detached=0 GROUP BY catalog_id
      ), units AS (
        SELECT j.*,c.title,c.kind,t.monitoring,
          CASE WHEN j.state IN ({active}) THEN 'active'
               WHEN j.state IN ({ready}) THEN 'ready'
               WHEN j.state IN ({waiting}) THEN 'waiting' ELSE 'attention' END AS bucket
        FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id
          JOIN title_status t ON t.catalog_id=j.catalog_id
        WHERE j.detached=0 AND j.state<>'expanded'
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
            where+=' AND catalog_id IN (SELECT catalog_id FROM acquisition_job WHERE id=? AND detached=0)';params.append(int(job[1]))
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
