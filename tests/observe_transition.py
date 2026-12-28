"""Advisory QA tuple checks. Run only against the temporary bridge fixture."""
from collections.abc import Mapping, Sequence
from typing import Any
import unittest

import test_state_bridge as bridge
from tuple_adapter import adapt_rows


def assert_exact_source_rows(source_rows: Mapping[str, Sequence[Sequence[Any]]], converted_rows: Mapping[str, Sequence[Sequence[Any]]]) -> None:
    """Source-backed row parity assertion for the rows(root) tuple contract."""
    from tuple_adapter import adapt_rows, assert_row_continuity
    assert_row_continuity(adapt_rows(source_rows)["tables"], adapt_rows(converted_rows)["tables"])

def assert_source_fixture_a(rows: Mapping[str, Sequence[Sequence[Any]]]) -> None:
    """Assert the verified A-fixture ownership, ordering, shared job, and receipts."""
    from tuple_adapter import adapt_rows, assert_fixture_a
    assert_fixture_a(adapt_rows(rows))


class ObservedTransition(bridge.Bridge):
    def setUp(self):
        super().setUp()
        self.offline_convert = self.convert
        self.convert = self.observe
        self.transitions = []

    def observe(self, source, target, *, reverse=False):
        before = bridge.rows(source)
        if not reverse:
            assert_source_fixture_a(before)
            indexed = adapt_rows(before)
            self.assertEqual({viewer: [row['request_id'] for row in history]
                              for viewer, history in indexed['history_by_viewer'].items()},
                             {2: [1, 3], 3: [2, 4]})
            with self.assertRaises(ValueError):
                adapt_rows(dict(before, job_subscription=[(1, 999)]))
            with self.assertRaises(AssertionError):
                assert_exact_source_rows(before, dict(before, history_import=[]))
        self.offline_convert(source, target, reverse=reverse)
        after = bridge.rows(target)
        assert_exact_source_rows(before, after)
        if reverse:
            self.assertEqual(adapt_rows(after)['receipt_client_ids'],
                             ['receipt-3','receipt-4','receipt-5'])
        self.transitions.append((source, target))
        print('Exact tuple parity:', 'sealed B to C' if reverse else 'A to B',
              len(after), 'tables,', sum(map(len, after.values())), 'rows', flush=True)

    def test_observations(self):
        self.test_return_all_committed_changes()
        self.assertEqual(self.transitions, [(self.a,self.b),(self.b,self.c)])


if __name__ == '__main__':
    unittest.main(defaultTest='ObservedTransition.test_observations', verbosity=2)
