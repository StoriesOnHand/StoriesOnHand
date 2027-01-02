"""Conservative GHCR cleanup. Plan first, delete only identified staging builds."""
import argparse
from datetime import datetime, timedelta, timezone
import json
import os
import re
import subprocess

IMAGE = 'ghcr.io/storiesonhand/storiesonhand'
API = 'orgs/StoriesOnHand/packages/container/storiesonhand/versions'
CI = re.compile(r'ci-(\d+)-(\d+)-(amd64|arm64)')
DIGEST = re.compile(r'sha256:[0-9a-f]{64}')
# Permanent upgrade fixture, stable rollback, public deployment and metadata pins.
PINS = {
    'sha256:dd1d10296f12756964de5574316a40c880b112e893824a634be0f3b2ef8737f0',
    'sha256:e6e24d7b9e72865de100418edfe0ac10ba2e4577f25e8937f5ea363086c418bb',
    'sha256:fd132da7693e5af9c07b38075de388d4643e8c7806192fad8ef55dfb89a76eb4',
    'sha256:5a3578a41a931134c6f6165e8eae1a0075c21c1cf95a4571e3020291fb37c0df',
}


def tags(v):
    return v['metadata']['container']['tags']


def index(rows):
    result = {v['name']: v for v in rows}
    if len(rows) != len(result) or not result or not all(DIGEST.fullmatch(d) for d in result):
        raise ValueError('Incomplete or duplicate registry data')
    if sum('latest' in tags(v) for v in rows) != 1:
        raise ValueError('Expected one current version')
    return result


def plan(rows, manifests, now, pins=PINS):
    versions = index(rows)
    if versions.keys() != manifests.keys() or not pins <= versions.keys():
        raise ValueError('Missing protected version or manifest')
    edges, groups = {}, {}
    for digest, v in versions.items():
        m = manifests[digest]
        if m.get('schemaVersion') != 2:
            raise ValueError('Unknown manifest schema')
        refs = [x['digest'] for x in m.get('manifests', [])]
        if 'subject' in m:
            refs.append(m['subject']['digest'])
        if not set(refs) <= versions.keys():
            raise ValueError('Unresolved child manifest')
        edges[digest] = refs
        if len(tags(v)) == 1 and (match := CI.fullmatch(tags(v)[0])):
            run, attempt, arch = match.groups()
            groups.setdefault((run,attempt), {})[arch] = digest

    def platform_set(root, arch):
        # A staging tag can point directly at a platform or at a BuildKit
        # index with the platform and its provenance attestation.
        m = manifests[root]
        if 'subject' in m:
            return set()
        if 'manifests' not in m:
            return {root} if 'config' in m and 'layers' in m else set()
        items = m['manifests']
        images = [i['digest'] for i in items if i.get('platform',{}).get('os') == 'linux'
                  and i['platform'].get('architecture') == arch]
        if len(images) != 1:
            return set()
        for item in items:
            if item['digest'] == images[0]:
                continue
            ann = item.get('annotations', {})
            if (ann.get('vnd.docker.reference.type') != 'attestation-manifest'
                    or ann.get('vnd.docker.reference.digest') != images[0]):
                return set()
        return set(edges[root])

    def stamp(d):
        return datetime.fromisoformat(versions[d]['updated_at'].replace('Z', '+00:00'))

    families = {}
    for group in groups.values():
        if set(group) != {'amd64','arm64'}:
            continue
        a, b = (platform_set(group[arch],arch) for arch in ('amd64','arm64'))
        if not a or not b or a & b or any(edges[x] for x in a | b):
            continue
        children = a | b
        # Match only full indexes built from this exact run and attempt.
        parents = {d for d,refs in edges.items() if set(refs) == children
                   and 'subject' not in manifests[d]}
        roots = set(group.values())
        family = parents | roots | children
        if (pins & family or any(tags(versions[d]) for d in family - roots)
                or any(stamp(d) >= now - timedelta(days=30) for d in family)):
            continue
        families[frozenset(family)] = (parents,roots,children)
    # Also retain ten additional *old* complete sets. Never select a staging
    # fragment with no matching peer, or a set referenced from outside it.
    ordered = sorted(families, key=lambda f:max(map(stamp,f)),reverse=True)
    result = []
    for family in ordered[10:]:
        if any(family.intersection(refs) for d,refs in edges.items() if d not in family):
            continue
        if set(result) & family or len(result)+len(family)>100:
            continue
        parents, roots, children = families[family]
        result.extend(sorted(parents))
        result.extend(sorted(roots - children))
        result.extend(sorted(children))
    return result


def inventory():
    pages = json.loads(subprocess.check_output(
        ['gh','api','--paginate','--slurp',API+'?per_page=100'],timeout=90))
    return index([v for page in pages for v in page])


def snapshot(versions):
    return {d:(v['id'],v['updated_at'],sorted(tags(v))) for d,v in versions.items()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--apply', action='store_true')
    args = parser.parse_args()
    if args.apply and (os.getenv('GITHUB_REPOSITORY') != 'StoriesOnHand/StoriesOnHand'
                       or os.getenv('GITHUB_REF') != 'refs/heads/main'
                       or os.getenv('GITHUB_REF_PROTECTED') != 'true'):
        raise SystemExit('Cleanup requires protected main')
    versions = inventory()
    now = datetime.now(timezone.utc)
    if not any(any(CI.fullmatch(t) for t in tags(v))
               and datetime.fromisoformat(v['updated_at'].replace('Z','+00:00')) < now - timedelta(days=30)
               for v in versions.values()):
        print('No retired staging tags older than 30 days.')
        return
    manifests = {}
    for d in versions:
        manifests[d] = json.loads(subprocess.check_output(
            ['docker','buildx','imagetools','inspect','--raw',IMAGE+'@'+d],timeout=45))
    batch = plan(list(versions.values()),manifests,datetime.now(timezone.utc))
    print(f'{len(batch)} eligible out of {len(versions)} versions',flush=True)
    for d in batch:
        print(d, tags(versions[d]),flush=True)
    if not args.apply:
        return
    for d in batch:
        if snapshot(inventory()) != snapshot(versions):
            raise SystemExit('Package changed. Stopping until next release.')
        vid = int(versions[d]['id'])
        subprocess.run(['gh','api','--method','DELETE',f'{API}/{vid}'],check=True,timeout=30)
        del versions[d]
    if snapshot(inventory()) != snapshot(versions):
        raise SystemExit('Verify package inventory before next cleanup')


if __name__ == '__main__':
    main()
