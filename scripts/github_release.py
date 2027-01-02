"""Publish one GitHub release per numbered app build, never move existing tags."""
import json
import os
from pathlib import Path
import re
import subprocess


def current():
    feed = json.loads(Path('assets/release_notes.json').read_text(encoding='utf8'))
    if feed != json.loads(Path('storiesonhand_web/release_notes.json').read_text(encoding='utf8')):
        raise ValueError('The public and bundled release notes differ')
    entry = feed['releases'][0]
    version = entry['version']
    if not re.fullmatch(r'\d+\.\d+\.\d+',version) or not entry['changes']:
        raise ValueError('A numbered version and release notes are required')
    if re.findall(r'^ARG APP_VERSION=(.+)$', Path('Dockerfile').read_text(), re.M) != [version,version]:
        raise ValueError('Update both build versions and release notes together')
    return entry


def notes(entry):
    return '\n'.join([
        entry['title'], '', *['- '+line for line in entry['changes']], '',
        '### Install and upgrade', '',
        '[New install](https://github.com/StoriesOnHand/StoriesOnHand#quick-start) · '
        '[Upgrade guide](https://github.com/StoriesOnHand/StoriesOnHand/blob/main/docs/PYTHON_UPGRADE.md)',
        '', 'Existing installations should retain their Compose file, data and mounts. '
        'Back up first. From the existing project directory run '
        '\x60docker compose pull\x60 and \x60docker compose up -d storiesonhand\x60.',
        '', '[Help](https://storiesonhand.com/help) · [Try the demo](https://demo.storiesonhand.com)',
    ])


def main():
    entry = current()
    sha = os.environ['GITHUB_SHA']
    repo = os.environ['GITHUB_REPOSITORY']
    if (repo != 'StoriesOnHand/StoriesOnHand' or os.environ['GITHUB_REF'] != 'refs/heads/main'
            or os.environ['GITHUB_REF_PROTECTED'] != 'true'):
        raise SystemExit('Expected protected main')
    def api(path):
        return json.loads(subprocess.check_output(['gh','api',f'repos/{repo}/{path}']))
    if api('branches/main')['commit']['sha'] != sha:
        raise SystemExit('Superseded release')
    tag = 'v'+entry['version']
    refs = [r for r in api('git/matching-refs/tags/'+tag) if r['ref']=='refs/tags/'+tag]
    if refs:
        release = api('releases/tags/'+tag)
        if release['draft'] or release['prerelease']:
            raise SystemExit('Version reserved by a draft or preview')
        if refs[0]['object']['sha'] != sha:
            previous = api('contents/assets/release_notes.json?ref='+tag)
            if previous['sha'] != api('contents/assets/release_notes.json?ref='+sha)['sha']:
                raise SystemExit('Version already published. Bump the version.')
        print('Already published',tag)
        return
    subprocess.run(['gh','release','create',tag,'--repo',repo,'--target',sha,
                    '--title','Stories on Hand '+entry['version'],'--notes',notes(entry),
                    '--latest'],check=True)
    if api('releases/tags/'+tag)['draft'] or api('git/ref/tags/'+tag)['object']['sha'] != sha:
        raise SystemExit('Release verification failed')


if __name__ == '__main__':
    main()
