import copy
import json
import tempfile
import unittest
from unittest.mock import patch

import publish as p

SHA = 'a' * 40
RUN = dict(id=123, run_attempt=2, conclusion='success', status='completed',
           event='push', head_branch='main', head_sha=SHA, path='.github/workflows/verify.yml',
           head_repository={'full_name': 'StoriesOnHand/StoriesOnHand'})
PR = dict(merge_commit_sha=SHA, merged_at='today', base={'ref': 'main'},
          head={'ref': 'dev', 'repo': RUN['head_repository']})


class Policy(unittest.TestCase):
    def test_prepare_real_manifest(self):
        with tempfile.TemporaryDirectory() as tmp:
            event, output = p.Path(tmp, 'event'), p.Path(tmp, 'output')
            event.write_text(json.dumps({'workflow_run': RUN}))
            old = json.dumps({'releases': [{'version': '0.7.0-beta.6'}]})
            version = json.loads(p.Path(p.NOTES).read_text())['releases'][0]['version']
            with patch.dict(p.os.environ, GITHUB_RUN_ATTEMPT='1', GITHUB_SHA=SHA,
                            GITHUB_REF='refs/heads/main', GITHUB_EVENT_NAME='workflow_run',
                            GITHUB_REPOSITORY=p.REPO, GITHUB_EVENT_PATH=str(event), GITHUB_OUTPUT=str(output)), \
                    patch.object(p.subprocess, 'check_output', side_effect=[SHA, old, SHA, p.Path(p.NOTES).read_bytes()]), \
                    patch.object(p, 'api', side_effect=[[], [], [PR], {'total_count': 1, 'workflow_runs': [RUN]},
                                                       {'protected': True, 'commit': {'sha': SHA}}]):
                p.main('prepare')
                self.assertEqual(output.read_text(), f'version={version}\n')
                output.unlink()
                p.main('prepare')
                self.assertFalse(output.exists())
                p.os.environ['GITHUB_RUN_ATTEMPT'] = '2'
                with self.assertRaises(ValueError):
                    p.main('prepare')

    def setUp(self):
        self.args = [SHA, copy.deepcopy(RUN), {'protected': True, 'commit': {'sha': SHA}},
                     [copy.deepcopy(RUN)], [copy.deepcopy(PR)], [], []]

    def test_promotion(self):
        digest = 'sha256:' + '1'*64
        build = dict(id=55, head_sha=SHA, head_branch='main', event='workflow_run',
                     conclusion='success', status='completed', run_attempt=1,
                     path='.github/workflows/publish.yml', head_repository=RUN['head_repository'])
        job = dict(name='Verified ' + digest, conclusion='success')
        with patch.dict(p.os.environ, BUILD_RUN='55', GITHUB_EVENT_NAME='workflow_dispatch'), \
                patch.object(p, 'api', side_effect=lambda path: {'jobs': [job]} if path.endswith('/jobs') else build) as api, \
                patch.object(p, 'gate') as gate, patch.object(p, 'resolve', return_value=digest) as resolve, \
                patch.object(p.subprocess, 'run') as run:
            def promote():
                p.promote(SHA, RUN, '0.7.0', ['Hub'], digest)
            for key, value in [('head_sha', 'b'*40), ('event', 'push'), ('conclusion', 'failure'),
                               ('head_branch', 'dev'), ('run_attempt', 2), ('path', 'other')]:
                with patch.dict(build, {key: value}), self.assertRaises(ValueError):
                    promote()
            with patch.dict(job, name='Verified something else'), self.assertRaises(ValueError):
                promote()
            run.assert_not_called()
            gate.side_effect = ValueError('superseded during approval')
            with self.assertRaises(ValueError):
                promote()
            run.assert_not_called()
            gate.side_effect = None
            resolve.side_effect = [digest, 'wrong']
            with self.assertRaises(ValueError):
                promote()
            self.assertFalse(any(len(c.args) > 1 for c in api.call_args_list))
            resolve.side_effect = None
            release = dict(id=42, tag_name='v0.7.0', target_commitish=SHA, draft=False,
                           prerelease=True, html_url='test', body=digest)
            api.side_effect = [build, {"jobs": [job]}, release, {'object': {'sha': SHA}}, release]
            promote()
            payload = api.call_args_list[-3].args[1]
            self.assertEqual(payload['target_commitish'], SHA)
            self.assertTrue(payload['prerelease'])
            self.assertEqual(payload['make_latest'], 'false')
            self.assertIn(digest, payload['body'])
            self.assertNotIn(p.IMAGE + ':latest', run.call_args.args[0])
            self.assertIn(p.IMAGE + ':v0.7.0', run.call_args.args[0])
            self.assertIn(p.IMAGE + '@' + digest, run.call_args.args[0])

    def test_platforms(self):
        rows = [dict(platform=dict(os='linux', architecture=a), digest='sha256:' + d*64)
                for a, d in [('amd64', 'a'), ('arm64', 'b')]]
        p.platforms(rows, rows[0]['digest'], rows[1]['digest'])
        for bad in [rows[:1], rows[::-1][:1], rows*2, [rows[0], rows[0]],
                    [rows[0], dict(rows[1], digest='sha256:' + 'c'*64)]]:
            with self.assertRaises(ValueError):
                p.platforms(bad, rows[0]['digest'], rows[1]['digest'])

    def test_current(self):
        p.check(*self.args, '0.7.0')

    def test_refusals(self):
        for index, key, value in [(1, 'event', 'pull_request'), (1, 'head_branch', 'dev'),
                                  (1, 'head_repository', {'full_name': 'fork/repo'}),
                                  (1, 'head_sha', 'b'*40), (1, 'path', 'other'),
                                  (2, 'protected', False), (2, 'commit', {'sha': 'c'*40}),
                                  (3, 'conclusion', 'failure'), (3, 'status', 'queued'),
                                  (3, 'id', 456), (3, 'run_attempt', 3), (4, 'merged_at', None)]:
            with self.subTest(index=index, key=key), self.assertRaises(ValueError):
                args = copy.deepcopy(self.args)
                (args[index][0] if index >= 3 else args[index])[key] = value
                p.check(*args, '0.7.0')

    def test_duplicate_or_downgrade(self):
        for i, row in [(5, {'name': 'v0.7.0'}), (5, {'name': '0.10.0'}),
                       (6, {'tag_name': 'v0.7.0'}), (6, {'target_commitish': SHA})]:
            args = copy.deepcopy(self.args)
            args[i].append(row)
            with self.assertRaises(ValueError):
                p.check(*args, '0.7.0')


if __name__ == '__main__':
    unittest.main()