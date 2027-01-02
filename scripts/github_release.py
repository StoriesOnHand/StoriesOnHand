"""Publish one GitHub release per numbered app build, never move existing tags."""
import hashlib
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
    notes(entry)
    return entry


def validate_details(body):
    if len(body)>16000 or re.search(r'(?i)\b(?:TODO|TBD|FIXME)\b', body):
        raise ValueError('Finish the release write-up before publishing')
    sections=re.split(r'^## (.+)$',body,flags=re.M)
    headings=sections[1::2]
    if len(set(headings))!=len(headings):
        raise ValueError('Duplicate release section')
    for title in ('What changed','Upgrade notes','How to check'):
        if title not in headings:
            raise ValueError('Missing release section: '+title)
    for heading,paragraph in zip(headings,sections[2::2]):
        if len(paragraph.strip())<30:
            raise ValueError('Explain this release section: '+heading)
    if len(body.strip())<300:
        raise ValueError('Explain the user impact and how to verify the release')
    return body.strip()


def notes(entry):
    version=entry['version']
    if not re.fullmatch(r'\d+\.\d+\.\d+',version):
        raise ValueError('Expected a numbered version')
    path=Path('docs/releases')/(version+'.md')
    if not path.is_file():
        raise ValueError('Write detailed notes in '+str(path))
    details=validate_details(path.read_text(encoding='utf8'))
    return '\n'.join([
        '## '+entry['title'], '', *['- '+line for line in entry['changes']], '',
        details, '', '## Install or update', '',
        '[New install](https://github.com/StoriesOnHand/StoriesOnHand#quick-start) · '
        '[Upgrade guide](https://github.com/StoriesOnHand/StoriesOnHand/blob/main/docs/PYTHON_UPGRADE.md)',
        '', 'For an existing installation, keep your Compose file, data and mounts. '
        'Back up first, then run these commands from your existing project directory.', '',
        '~~~sh','docker compose pull','docker compose up -d storiesonhand','~~~',
        '', '[Help](https://storiesonhand.com/help) · [Try the demo](https://demo.storiesonhand.com)',
    ])


def normalized(body):
    return body.replace('\r\n','\n').strip()


ORIGINAL_SUMMARIES={
    '1.0.13':'c446ce146f7980b681dcedbc044bc19ef4f5436e3fbb3f4f28decf557704618d',
    '1.0.14':'5f0091b97ab0ee0d769f50bce80a7f7cd4538591327f8f9e6fc44c703df5212b',
}


def expand_original_summaries(api,repo):
    # Only replace the two exact auto-generated summaries. Never overwrite edits.
    feed=json.loads(Path('assets/release_notes.json').read_text(encoding='utf8'))
    for entry in feed['releases']:
        version=entry['version']
        if version not in ORIGINAL_SUMMARIES:continue
        path='releases/tags/v'+version
        old=api(path)
        digest=hashlib.sha256(normalized(old['body']).encode()).hexdigest()
        if old['draft'] or old['prerelease'] or digest!=ORIGINAL_SUMMARIES[version]:
            print('Keeping existing notes for',version)
            continue
        body=notes(entry)
        subprocess.run(['gh','api','--method','PATCH',f"repos/{repo}/releases/{old['id']}",
                        '--input','-','--silent'],input=json.dumps({'body':body}).encode(),check=True)
        if normalized(api(path)['body'])!=body:
            raise SystemExit('Release text verification failed for '+version)


def publish():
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
    body=notes(entry)
    subprocess.run(['gh','release','create',tag,'--repo',repo,'--target',sha,
                    '--title','Stories on Hand '+entry['version'],'--notes',body,
                    '--latest'],check=True)
    published=api('releases/tags/'+tag)
    if published['draft'] or normalized(published['body'])!=body or api('git/ref/tags/'+tag)['object']['sha'] != sha:
        raise SystemExit('Release verification failed')


def main():
    publish()
    if current()['version']=='1.0.15':
        repo=os.environ['GITHUB_REPOSITORY']
        def api(path):
            return json.loads(subprocess.check_output(['gh','api',f'repos/{repo}/{path}']))
        expand_original_summaries(api,repo)


if __name__ == '__main__':
    main()
