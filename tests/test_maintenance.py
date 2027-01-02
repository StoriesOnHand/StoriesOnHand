import unittest
from datetime import datetime, timezone
from scripts.maintain_registry import plan
from scripts.github_release import current, notes


class MaintenanceTests(unittest.TestCase):
    def setUp(self):
        self.rows, self.manifests = [], {}
        self.now = datetime(2027, 1, 1, tzinfo=timezone.utc)
        self.active = self.pair(1, 'latest')

    def add(self, *tags, children=None, date='2026-01-01T00:00:00Z'):
        d = 'sha256:%064x' % (len(self.rows)+1)
        self.rows.append(dict(name=d,updated_at=date,metadata={'container':{'tags':list(tags)}}))
        m = dict(schemaVersion=2)
        if children is None:
            m.update(config={},layers=[])
        else:
            m['manifests']=[dict(digest=c) for c in children]
        self.manifests[d]=m
        return d

    def pair(self, n, *tags):
        children = [self.add(f'ci-{n}-1-{arch}') for arch in ('amd64','arm64')]
        return self.add(*tags,children=children)

    def eligible(self,*pins):
        return plan(self.rows,self.manifests,self.now,set(pins))

    def test_protect_indexes_and_children(self):
        self.pair(2,'1.0.0')
        self.add()
        self.add('custom')
        self.add('ci-9-1-arm64','keep')
        self.add('ci-3-1-arm64',date='2026-12-30T00:00:00Z')
        pinned = self.pair(4)
        self.add(children=[self.add('ci-5-1-amd64')])
        for n in range(10,20):
            self.pair(n)
        self.assertEqual(self.eligible(pinned),[])
        orphan = self.add('ci-100-1-arm64')
        self.assertEqual(self.eligible(pinned),[orphan])

    def test_retire_parents_before_leaves(self):
        for n in range(10,20):
            self.pair(n)
        old = self.pair(21)
        children = [x['digest'] for x in self.manifests[old]['manifests']]
        self.assertEqual(self.eligible(),[old,*children])
        self.add('rollback',children=children)
        self.assertEqual(self.eligible(),[old])

    def test_fail_closed(self):
        with self.assertRaises(ValueError):
            self.eligible('missing')
        self.add(children=['missing'])
        with self.assertRaises(ValueError):
            self.eligible()

    def test_release_feed(self):
        self.assertIn('docker compose pull',notes(current()))
