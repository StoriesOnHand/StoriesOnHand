"""Check tracked sources without ever printing credential or private-key values."""
from pathlib import Path
import json
import os
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]


def version_order(value):
    match = re.fullmatch(r'(\d+)\.(\d+)\.(\d+)(?:-(alpha|beta|rc)\.(\d+))?',value)
    if not match:
        raise ValueError('Invalid application version')
    major,minor,patch,stage,build = match.groups()
    return int(major),int(minor),int(patch),{'alpha':0,'beta':1,'rc':2,None:3}[stage],int(build or 0)


def check_update(sha):
    git = ['git','-C',str(ROOT)]
    # A branch sync with no changes to shipped files is not another update.
    if not subprocess.check_output(git+['diff','--name-only',sha,'HEAD','--','Dockerfile','storiesonhand_core','storiesonhand_web','ui','assets','requirements.txt','requirements-server.txt']):
        return []
    path = 'assets/release_notes.json'
    old = json.loads(subprocess.check_output(git+['show',sha+':'+path]))
    new = json.loads((ROOT/path).read_text(encoding='utf8'))
    if version_order(new['releases'][0]['version']) <= max(version_order(r['version']) for r in old['releases']):
        return [(path,'Increase the application version for each update.')]
    return []


def main():
    files = subprocess.check_output(['git', '-C', str(ROOT), 'ls-files', '-z']).decode('utf-8').split('\0')
    failures = []
    # Verify checks out history so both development updates and releases can
    # compare against the actual previous revision, even after a merge.
    event_name = os.getenv('GITHUB_EVENT_NAME')
    if event_name in ('pull_request','push'):
        event = json.loads(Path(os.environ['GITHUB_EVENT_PATH']).read_text(encoding='utf8'))
        base = event.get('pull_request',{}).get('base',{})
        sha = base.get('sha') if base.get('ref') == 'main' else None
        if event_name == 'push' and event.get('ref') in ('refs/heads/dev','refs/heads/main'):
            sha = event.get('before')
        if sha and sha != '0'*40:
            if not re.fullmatch(r'[a-f0-9]{40}', sha):
                raise ValueError('Invalid release base.')
            failures.extend(check_update(sha))
    checked = 0
    for relative in filter(None, files):
        path = ROOT / relative
        if not path.is_file():
            continue
        checked += 1
        if relative == 'storiesonhand_web/static/storiesonhand-logo.jpg' and b'Exif\x00\x00' in path.read_bytes():
            failures.append((relative, 'brand assets must not contain embedded EXIF metadata'))
        if (path.name.startswith('.env') and path.name != '.env.example') or path.suffix in ('.sqlite', '.sqlite3', '.db'):
            failures.append((relative, 'runtime data must not be committed'))
            continue
        try:
            text = path.read_text(encoding='utf-8')
        except UnicodeError:
            continue
        if path.suffix == '.json':
            try:
                json.loads(text)
            except ValueError:
                failures.append((relative, 'invalid JSON'))
        if re.search(r'(?m)^(?:<{7}|>{7}) ', text):
            failures.append((relative, 'merge conflict markers'))
        # A UI hint containing an opening marker is not a private key. Require a
        # complete block with encoded content, and print only the file/category.
        for match in re.finditer(r'-----BEGIN ((?:(?:RSA|EC|OPENSSH|PGP) )?PRIVATE KEY(?: BLOCK)?)-----(.*?)-----END \1-----', text, re.S):
            body = match.group(2).replace('\\n', '\n')
            encoded_lines = [line.strip() for line in body.splitlines()
                             if re.fullmatch(r'[A-Za-z0-9+/=]{20,}', line.strip())]
            if sum(map(len, encoded_lines)) >= 80:
                failures.append((relative, 'private key material must not be committed'))
    for relative, reason in failures:
        print(f'{relative}: {reason}')
    print(f'Checked {checked} tracked files; {len(failures)} source safety or JSON errors.')
    return int(bool(failures))


if __name__ == '__main__':
    sys.exit(main())
