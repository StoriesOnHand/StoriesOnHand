"""Fail closed before creating an immutable GHCR version tag. Never log credentials."""
import argparse
import base64
import json
import os
from pathlib import Path
import re
import urllib.error
import urllib.parse
import urllib.request


class RegistryError(RuntimeError):
    pass


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def existing_manifest(image, version, actor, token, opener=None):
    if not re.fullmatch(r'ghcr\.io/[a-z0-9][a-z0-9._-]*/[a-z0-9][a-z0-9._-]*', image):
        raise RegistryError('Use a GHCR image name.')
    if not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+(?:-[a-z0-9.]+)?', version):
        raise RegistryError('Use a numbered release version.')
    if not actor or not token:
        raise RegistryError('The publishing sign-in is unavailable.')
    opener = opener or urllib.request.build_opener(NoRedirect)
    name = image.removeprefix('ghcr.io/')
    credentials = base64.b64encode((actor+':'+token).encode()).decode()
    query = urllib.parse.urlencode({'service': 'ghcr.io', 'scope': 'repository:'+name+':pull'})
    try:
        request = urllib.request.Request('https://ghcr.io/token?'+query, headers={'Authorization': 'Basic '+credentials})
        with opener.open(request, timeout=20) as response:
            access = json.load(response)['token']
        if not isinstance(access, str) or not access:
            raise ValueError()
    except urllib.error.HTTPError as error:
        error.close()
        raise RegistryError('Registry sign-in could not be verified; no numbered tag changed.') from None
    except Exception:
        raise RegistryError('Registry sign-in could not be verified; no numbered tag changed.') from None
    try:
        request = urllib.request.Request('https://ghcr.io/v2/'+name+'/manifests/'+urllib.parse.quote(version, safe=''),
            headers={'Authorization': 'Bearer '+access, 'Accept': 'application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json'})
        with opener.open(request, timeout=20) as response:
            data = response.read(1048577)
        if len(data) > 1048576:
            raise ValueError()
        manifest = json.loads(data)
        if not isinstance(manifest, dict):
            raise ValueError()
        return manifest
    except urllib.error.HTTPError as error:
        try:
            try:
                errors = json.loads(error.read(65536)).get('errors', [])
            except Exception:
                errors = []
            missing = error.code == 404 and errors and all(isinstance(e, dict) and e.get('code') == 'MANIFEST_UNKNOWN' for e in errors)
        finally:
            error.close()
        if missing:
            return None
        raise RegistryError('Registry state could not be verified; no numbered tag changed.') from None
    except Exception:
        raise RegistryError('Registry state could not be verified; no numbered tag changed.') from None


def platforms(manifest):
    try:
        entries = manifest['manifests']
        result = {(m['platform']['os'], m['platform']['architecture']): m['digest'] for m in entries}
        if len(entries) != 2 or set(result) != {('linux', 'amd64'), ('linux', 'arm64')} or not all(re.fullmatch(r'sha256:[0-9a-f]{64}', value) for value in result.values()):
            raise ValueError()
        return result
    except Exception:
        raise RegistryError('The image must contain exactly Linux amd64 and arm64.') from None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('image', 'version', 'candidate', 'state'):
        parser.add_argument('--'+name, required=True)
    args = parser.parse_args()
    try:
        candidate = platforms(json.loads(Path(args.candidate).read_text()))
        existing = existing_manifest(args.image, args.version, os.environ.get('GITHUB_ACTOR'), os.environ.get('GHCR_TOKEN'))
        if existing is not None and platforms(existing) != candidate:
            raise RegistryError('This numbered build already exists. Bump APP_VERSION instead of replacing it.')
        Path(args.state).write_text('matching' if existing is not None else 'missing')
    except RegistryError as error:
        parser.exit(1, str(error)+'\n')


if __name__ == '__main__':
    main()
