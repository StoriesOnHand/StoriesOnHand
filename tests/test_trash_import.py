import copy
import unittest

from storiesonhand_core.library import Principal
from storiesonhand_core.trash_import import preview, reviewed_payload


class TrashImportTests(unittest.TestCase):
    def setUp(self):
        self.admin = Principal(1, is_admin=True)
        self.profile = {'trash_id': 'a' * 32, 'name': 'Test profile', 'cutoff': 'WEB 1080p',
                        'items': [{'name': 'WEB 1080p', 'allowed': True, 'items': ['WEBDL-1080p', 'WEBRip-1080p']}],
                        'formatItems': {'Test format': 'b' * 32}}
        self.formats = [{'trash_id': 'b' * 32, 'name': 'Test format', 'trash_scores': {'default': -10000},
                         'specifications': [{'name': 'Test rule', 'implementation': 'ReleaseTitleSpecification',
                                             'negate': False, 'required': True, 'fields': {'value': 'test'}}]}]

    def plan(self, **overrides):
        arguments = dict(application='radarr', revision='c' * 40, profile=self.profile,
                         formats=self.formats, supported_implementations={'ReleaseTitleSpecification'})
        arguments.update(overrides)
        return preview(self.admin, **arguments)

    def test_preserves_negative_scores_and_quality_group(self):
        plan = self.plan()
        result = reviewed_payload(self.admin, plan, plan.digest)
        self.assertEqual(result['formats'][0]['score'], -10000)
        self.assertEqual(result['profile']['items'][0]['items'], ['WEBDL-1080p', 'WEBRip-1080p'])

    def test_regular_user_cannot_import(self):
        with self.assertRaises(PermissionError):
            preview(Principal(2), application='radarr', revision='c' * 40,
                    profile=self.profile, formats=self.formats, supported_implementations=set())

    def test_unsupported_rule_blocks_acceptance(self):
        plan = self.plan(supported_implementations=set())
        self.assertFalse(plan.ready)
        with self.assertRaises(ValueError):
            reviewed_payload(self.admin, plan, plan.digest)

    def test_missing_formats_block_instead_of_dropping_scores(self):
        self.assertFalse(self.plan(formats=[]).ready)

    def test_missing_score_set_does_not_silently_use_default(self):
        self.assertFalse(self.plan(score_set='anime').ready)

    def test_changed_import_requires_new_review(self):
        first = self.plan()
        changed = copy.deepcopy(self.profile)
        changed['name'] = 'Changed profile'
        second = self.plan(profile=changed)
        with self.assertRaises(ValueError):
            reviewed_payload(self.admin, second, first.digest)

    def test_disabled_cutoff_is_rejected(self):
        changed = copy.deepcopy(self.profile)
        changed['items'].append({'name': 'Bluray-2160p', 'allowed': False})
        changed['cutoff'] = 'Bluray-2160p'
        with self.assertRaises(ValueError):
            self.plan(profile=changed)

    def test_floating_revision_is_rejected(self):
        with self.assertRaises(ValueError):
            self.plan(revision='master')
