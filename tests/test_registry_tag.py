"""A registry lookup failure must never authorize replacing a numbered image."""
import io
import json
import unittest
import urllib.error
from unittest.mock import Mock

from scripts.registry_tag import RegistryError, existing_manifest, platforms


class RegistryTagTests(unittest.TestCase):
    def response(self, value):
        return io.BytesIO(json.dumps(value).encode())

    def opener(self, result):
        return Mock(open=Mock(side_effect=[self.response({'token': 'fictional-registry-session'}), result]))

    def lookup(self, result):
        return existing_manifest('ghcr.io/storiesonhand/storiesonhand', '0.2.4-beta.10', 'FixturePublisher', 'fictional-job-credential', self.opener(result))

    def error(self, status, code):
        return urllib.error.HTTPError('https://ghcr.io/fixture', status, 'redacted fixture', {}, self.response({'errors': [{'code': code}]}))

    def test_only_authenticated_manifest_unknown_proves_absence(self):
        self.assertIsNone(self.lookup(self.error(404, 'MANIFEST_UNKNOWN')))

    def test_auth_server_rate_limit_and_unknown_package_errors_stop_publication(self):
        for status, code in ((401, 'UNAUTHORIZED'), (403, 'DENIED'), (429, 'TOOMANYREQUESTS'), (500, 'UNKNOWN'), (404, 'NAME_UNKNOWN')):
            with self.subTest(status=status, code=code), self.assertRaises(RegistryError):
                self.lookup(self.error(status, code))

    def test_network_failure_is_not_absence(self):
        with self.assertRaises(RegistryError):
            self.lookup(urllib.error.URLError('fictional transport failure'))

    def test_authentication_failure_cannot_be_mistaken_for_a_missing_tag(self):
        opener = Mock(open=Mock(side_effect=self.error(404, 'MANIFEST_UNKNOWN')))
        with self.assertRaises(RegistryError):
            existing_manifest('ghcr.io/storiesonhand/storiesonhand', '0.2.4-beta.10', 'FixturePublisher', 'fictional-job-credential', opener)
        self.assertEqual(opener.open.call_count, 1)

    def test_successful_lookup_preserves_the_actual_manifest(self):
        manifest = {'manifests': []}
        self.assertEqual(self.lookup(self.response(manifest)), manifest)

    def test_malformed_success_is_not_a_missing_tag(self):
        for value in (None, [], False, ''):
            with self.subTest(value=value), self.assertRaises(RegistryError):
                self.lookup(self.response(value))

    def test_numbered_build_comparison_requires_both_real_architectures(self):
        def row(arch, value):
            return {'platform': {'os': 'linux', 'architecture': arch}, 'digest': 'sha256:'+value*64}
        self.assertEqual(len(platforms({'manifests': [row('amd64', 'a'), row('arm64', 'b')]})), 2)
        for rows in ([row('amd64', 'a')], [row('amd64', 'a'), row('amd64', 'b')], [row('amd64', 'a'), row('arm64', 'b'), row('arm64', 'c')]):
            with self.assertRaises(RegistryError):
                platforms({'manifests': rows})
