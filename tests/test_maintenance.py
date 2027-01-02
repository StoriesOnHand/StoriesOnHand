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
        self.assertEqual(self.eligible(pinned),[])

    def test_retire_parents_before_leaves(self):
        for n in range(10,20):
            self.pair(n)
        old = self.pair(21)
        children = [x['digest'] for x in self.manifests[old]['manifests']]
        self.assertEqual(self.eligible(),[old,*children])
        self.add('rollback',children=children)
        self.assertEqual(self.eligible(),[])

    def test_real_buildkit_shape_and_shared_attestation(self):
        for n in range(10,20):
            self.pair(n)
        image, proof = self.add(), self.add()
        stage = self.add('ci-89-1-amd64',children=[image,proof])
        entries = self.manifests[stage]['manifests']
        entries[0]['platform'] = {'os':'linux','architecture':'amd64'}
        entries[1]['annotations'] = {'vnd.docker.reference.type':'attestation-manifest',
                                     'vnd.docker.reference.digest':image}
        arm = self.add('ci-89-1-arm64')
        parent = self.add(children=[image,proof,arm])
        self.assertEqual(self.eligible(),[parent,stage,image,proof,arm])
        for pin in (proof,image,parent,arm,stage):
            self.assertEqual(self.eligible(pin),[])
        entries[1]['annotations']['vnd.docker.reference.digest'] = arm
        self.assertEqual(self.eligible(),[])

    def test_fail_closed(self):
        with self.assertRaises(ValueError):
            self.eligible('missing')
        self.add(children=['missing'])
        with self.assertRaises(ValueError):
            self.eligible()

    def test_publish_once_after_verified_main(self):
        import os
        import json
        from unittest.mock import patch
        from scripts import github_release as release
        sha='a'*40
        name='v'+current()['version']
        env=dict(GITHUB_SHA=sha,GITHUB_REPOSITORY='StoriesOnHand/StoriesOnHand',
                 GITHUB_REF='refs/heads/main',GITHUB_REF_PROTECTED='true')
        ref=dict(ref='refs/tags/'+name,object=dict(sha=sha))
        published=dict(draft=False,prerelease=False,body=notes(current()))
        with patch.dict(os.environ,env), patch.object(release.subprocess,'check_output') as query, \
                patch.object(release.subprocess,'run') as create:
            query.side_effect=[json.dumps(v) for v in [dict(commit=dict(sha=sha)),[],published,ref]]
            release.publish()
            self.assertEqual(create.call_args.args[0][:4],['gh','release','create',name])
            create.reset_mock()
            query.side_effect=[json.dumps(v) for v in [dict(commit=dict(sha=sha)),[ref],published]]
            release.publish()
            create.assert_not_called()
            query.side_effect=[json.dumps(dict(commit=dict(sha='newer')))]
            with self.assertRaises(SystemExit):
                release.publish()
            create.assert_not_called()

    def test_release_feed(self):
        self.assertIn('docker compose pull',notes(current()))

    def test_numbered_writeups(self):
        from scripts.github_release import validate_details
        body=notes(current())
        for heading in ('What changed','Upgrade notes','How to check'):
            self.assertIn('## '+heading,body)
            with self.assertRaises(ValueError):
                validate_details(body.replace('## '+heading,'## Other'))
        for bad in ('TODO','TBD',''):
            with self.assertRaises(ValueError):
                validate_details(body+'\n## Fixes\n'+bad)
        with self.assertRaises(ValueError):
            notes(dict(current(),version='999999.0.0'))

    def test_preserve_custom_release_text(self):
        from unittest.mock import patch
        from scripts import github_release as release
        with patch.object(release.subprocess,'run') as write:
            release.expand_original_summaries(lambda path:dict(body='Hand-edited',draft=False,prerelease=False),'example')
            write.assert_not_called()

    def test_backfill_only_changes_the_body_once(self):
        from unittest.mock import patch
        from scripts import github_release as release
        import json
        old=dict(body='Short summary',draft=False,prerelease=False,id=14)
        other=dict(old,body='Already edited')
        def api(path):
            return old if path.endswith('v1.0.14') else other
        def update(cmd,*,input,check):
            self.assertIn('PATCH',cmd)
            self.assertIn('repos/example/releases/14',cmd)
            payload=json.loads(input)
            self.assertEqual(set(payload),{'body'})
            old.update(payload)
        expected={'1.0.14':release.hashlib.sha256(old['body'].encode()).hexdigest()}
        with patch.object(release.subprocess,'run',side_effect=update) as write, patch.object(release,'ORIGINAL_SUMMARIES',expected):
            release.expand_original_summaries(api,'example')
            release.expand_original_summaries(api,'example')
            write.assert_called_once()
            self.assertIn('Selected seasons',old['body'])
