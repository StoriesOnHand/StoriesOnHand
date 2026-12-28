"""Single protected-main release lane. No event-supplied commands or URLs."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys

REPO = 'storiesonhand/storiesonhand'
IMAGE = 'ghcr.io/' + REPO
NOTES = 'assets/release_notes.json'
VERSION = r'(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}'


def require(ok, message):
    if not ok:
        raise ValueError(message)


def number(version):
    require(re.fullmatch(VERSION, version), 'expected X.Y.Z')
    return tuple(map(int, version.split('.')))


def check(sha, event, branch, runs, pulls, tags, releases, version):
    current = number(version)
    require(re.fullmatch('[0-9a-f]{40}', sha) and branch['protected'] is True
            and branch['commit']['sha'] == sha, 'not protected main HEAD')
    require(len(runs) == 1, 'missing or ambiguous Verify push')
    for run in (event, runs[0]):
        require(run['head_repository']['full_name'].lower() == REPO
                and run['path'] == '.github/workflows/verify.yml'
                and run['event'] == 'push' and run['head_branch'] == 'main'
                and run['head_sha'] == sha and run['status'] == 'completed'
                and run['conclusion'] == 'success' and run['id'] == event['id']
                and run['run_attempt'] == event['run_attempt'], 'failed or superseded Verify')
    require(any(pr['merged_at'] and pr['merge_commit_sha'] == sha
                and pr['base']['ref'] == 'main' and pr['head']['ref'] == 'dev'
                and pr['head']['repo']['full_name'].lower() == REPO for pr in pulls),
            'no matching merged dev PR')
    for release in releases:
        require(release.get('target_commitish') != sha, 'revision already released')
    for tag in [t['name'] for t in tags] + [r['tag_name'] for r in releases]:
        match = re.fullmatch(f'v?({VERSION})(-.*)?', tag)
        if match:
            other = number(match[1])
            require(other < current or (other == current and match[2]), 'duplicate or older number')


def api(path, payload=None):
    cmd = ['gh', 'api', 'repos/' + REPO + '/' + path]
    if payload is not None:
        cmd += ['--method', 'POST', '--input', '-']
    return json.loads(subprocess.check_output(cmd, text=True, timeout=45,
                      input=json.dumps(payload) if payload is not None else None))


def pages(path):
    for i in range(1, 101):
        batch = api(f'{path}?per_page=100&page={i}')
        yield from batch
        if len(batch) < 100:
            return
    raise ValueError('incomplete pagination')


def gate(sha, event, version):
    tags, releases = list(pages('tags')), list(pages('releases'))
    pulls = list(pages(f'commits/{sha}/pulls'))
    runs = api('actions/workflows/verify.yml/runs?event=push&branch=main&head_sha=' + sha)
    require(runs['total_count'] == 1, 'ambiguous Verify runs')
    check(sha, event, api('branches/main'), runs['workflow_runs'], pulls, tags, releases, version)


def resolve(ref):
    text = subprocess.check_output(['docker', 'buildx', 'imagetools', 'inspect', ref],
                                   text=True, timeout=60)
    return re.search(r'^Digest:\s+(sha256:[a-f0-9]{64})$', text, re.M)[1]


def platforms(rows, amd64, arm64):
    expected = {'amd64': amd64, 'arm64': arm64}
    require(len(rows) == 2 and amd64 != arm64 and all(
        re.fullmatch('sha256:[a-f0-9]{64}', d) for d in expected.values()), 'invalid manifests')
    require(all(row['platform']['os'] == 'linux' for row in rows) and
            {r['platform']['architecture']: r['digest'] for r in rows} == expected,
            'unexpected platform or digest')


def inspect_index(digest):
    require(re.fullmatch('sha256:[a-f0-9]{64}', digest), 'invalid index digest')
    ref = IMAGE + '@' + digest
    require(resolve(ref) == digest, 'index mismatch')
    rows = json.loads(subprocess.check_output(
        ['docker', 'buildx', 'imagetools', 'inspect', '--raw', ref], timeout=60))['manifests']
    for arch in ('amd64', 'arm64'):
        row = next(r for r in rows if r['platform']['architecture'] == arch)
        require(re.fullmatch('sha256:[a-f0-9]{64}', row['digest']), 'invalid child digest')
    platforms(rows, *(resolve(IMAGE + '@' + next(r['digest'] for r in rows
              if r['platform']['architecture'] == arch)) for arch in ('amd64', 'arm64')))


def promote(sha, event, version, changes, digest):
    require(re.fullmatch('sha256:[a-f0-9]{64}', digest), 'invalid digest')
    run_id = os.environ['BUILD_RUN']
    require(os.environ['GITHUB_EVENT_NAME'] == 'workflow_dispatch'
            and re.fullmatch('[1-9][0-9]*', run_id), 'manual approval of a build required')
    route = 'actions/runs/' + run_id
    build = api(route)
    require(str(build['id']) == run_id and build['head_sha'] == sha
            and build['head_repository']['full_name'].lower() == REPO
            and build['path'] == '.github/workflows/publish.yml'
            and build['head_branch'] == 'main' and build['event'] == 'workflow_run'
            and build['run_attempt'] == 1 and build['status'] == 'completed'
            and build['conclusion'] == 'success', 'not a successful main candidate')
    require(any(j['name'] == 'Verified ' + digest and j['conclusion'] == 'success'
                for j in api(route + '/jobs')['jobs']), 'digest not verified by this run')
    source, numbered = IMAGE + '@' + digest, IMAGE + ':v' + version
    require(resolve(source) == digest, 'candidate changed')
    gate(sha, event, version)
    subprocess.run(['docker', 'buildx', 'imagetools', 'create', '--prefer-index=false',
                    '--tag', numbered, source], check=True, timeout=120)
    require(resolve(numbered) == digest, 'numbered image mismatch; halt delivery')
    tag = 'v' + version
    body = 'Product status: Beta\n\n' + '\n'.join('- ' + c for c in changes)
    body += f'\n\nRevision: `{sha}`\n\nImage: `{source}`\n\nTrack: `{numbered}`'
    gate(sha, event, version)
    result = api('releases', dict(tag_name=tag, target_commitish=sha, name='Stories on Hand ' + tag,
                                  body=body, draft=False, prerelease=True, make_latest='false'))
    require(api('git/ref/tags/' + tag)['object']['sha'] == sha, 'unexpected release tag target')
    live = api('releases/tags/' + tag)
    require(live['id'] == result['id'] and live['tag_name'] == tag and not live['draft']
            and live['prerelease'] and live['target_commitish'] == sha and digest in live['body']
            and resolve(numbered) == digest, 'release readback mismatch')
    print(live['html_url'], sha, digest)


def main(mode):
    env = os.environ
    sha = env['GITHUB_SHA']
    require(env['GITHUB_REPOSITORY'].lower() == REPO and env['GITHUB_REF'] == 'refs/heads/main'
            and env['GITHUB_EVENT_NAME'] == {'prepare': 'workflow_run', 'promote': 'workflow_dispatch'}[mode] and env['GITHUB_RUN_ATTEMPT'] == '1'
            and subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip() == sha,
            'unexpected context; retry via fresh Verify only')
    if mode == 'prepare':
        event = json.loads(Path(env['GITHUB_EVENT_PATH']).read_text())['workflow_run']
    else:
        event = api('actions/workflows/verify.yml/runs?event=push&branch=main&head_sha=' + sha)['workflow_runs'][0]
    manifest = json.loads(Path(NOTES).read_text())
    entry = manifest['releases'][0]
    version, changes = entry['version'], entry['changes']
    require(manifest['channel'] == 'latest' and entry.get('channel', 'latest') == 'latest'
            and not entry.get('prerelease') and isinstance(changes, list) and changes
            and all(isinstance(c, str) and c.strip() for c in changes), 'invalid notes')
    if mode == 'prepare':
        previous = json.loads(subprocess.check_output(['git', 'show', 'HEAD^:' + NOTES]))
        if previous['releases'][0]['version'] == version:
            print('No new numbered release')
            return
        gate(sha, event, version)
        with open(env['GITHUB_OUTPUT'], 'a') as output:
            print('version=' + version, file=output)
    elif mode == 'promote':
        promote(sha, event, version, changes, env['DIGEST'])
    else:
        raise ValueError('unknown mode')


if __name__ == '__main__':
    if sys.argv[1] == 'inspect':
        inspect_index(sys.argv[2])
    else:
        main(sys.argv[1])
