"""Sanitized adapter from test_state_bridge.rows(root) to source-backed observations.

The function consumes only the exact tuples returned by rows(root). It does not
open SQLite, import the application, or invent columns absent from the fixture.
"""
from __future__ import annotations

from collections.abc import Mapping, Sequence
from typing import Any

ACQUISITION_JOB_FIELDS = (
    "id", "request_id", "catalog_id", "unit_key", "unit", "state", "message",
    "selected_release", "client_id", "progress", "imported", "updated",
    "detached", "scope_key", "language_key",
)
REQUEST_FIELDS = ("id", "owner_id", "catalog_id", "created_at", "variant", "edition")
HISTORY_IMPORT_FIELDS = (
    "source", "source_request_id", "request_id", "source_status", "media_status",
    "created_at", "updated_at", "seasons", "season_counts", "is4k",
)


def _records(rows: Mapping[str, Sequence[Sequence[Any]]], table: str,
             fields: Sequence[str]) -> list[dict[str, Any]]:
    result = []
    for ordinal, row in enumerate(rows.get(table, ()), 1):
        if len(row) != len(fields):
            raise ValueError(f"{table} tuple {ordinal}: expected {len(fields)} columns, got {len(row)}")
        result.append(dict(zip(fields, row, strict=True)))
    return result


def adapt_rows(rows: Mapping[str, Sequence[Sequence[Any]]]) -> dict[str, Any]:
    """Return raw-table parity plus only source-derived observations.

    Keep table tuples as exact values for lossless continuity comparisons. The
    derived indexes are convenience views of fixture facts, not new DB fields.
    """
    requests = _records(rows, "request", REQUEST_FIELDS)
    request_by_id = {r["id"]: r for r in requests}
    if len(request_by_id) != len(requests):
        raise ValueError("request table contains duplicate id")

    jobs = _records(rows, "acquisition_job", ACQUISITION_JOB_FIELDS)
    subscriptions = _records(rows, "job_subscription", ("request_id", "job_id"))
    histories = _records(rows, "history_import", HISTORY_IMPORT_FIELDS)

    # Library.requests is per-viewer and orders created_at DESC, id DESC.
    requests_by_viewer: dict[Any, list[dict[str, Any]]] = {}
    for request in requests:
        requests_by_viewer.setdefault(request["owner_id"], []).append(request)
    for viewer_requests in requests_by_viewer.values():
        viewer_requests.sort(key=lambda r: (r["created_at"], r["id"]), reverse=True)

    # history_import has no viewer column. Resolve viewer only through its real
    # request_id -> request.owner_id relation; reject dangling request references.
    history_by_viewer: dict[Any, list[dict[str, Any]]] = {}
    for history in histories:
        request = request_by_id.get(history["request_id"])
        if request is None:
            raise ValueError(f"history_import references missing request {history['request_id']!r}")
        history_by_viewer.setdefault(request["owner_id"], []).append(history)

    job_by_id = {job["id"]: job for job in jobs}
    if len(job_by_id) != len(jobs):
        raise ValueError("acquisition_job contains duplicate id")
    for link in subscriptions:
        if link["job_id"] not in job_by_id:
            raise ValueError(f"job_subscription references missing job {link['job_id']!r}")
        if link["request_id"] not in request_by_id:
            raise ValueError(f"job_subscription references missing request {link['request_id']!r}")

    receipts = [job for job in jobs if job["client_id"] is not None]
    return {
        "tables": {name: [tuple(row) for row in table_rows]
                   for name, table_rows in rows.items()},
        "requests_by_viewer": requests_by_viewer,
        "history_by_viewer": history_by_viewer,
        "acquisition_jobs": jobs,
        # Stored link order is request_id, job_id (not job_id, request_id).
        "job_subscriptions": subscriptions,
        # The source fixture has no separate receipt table; client_id values on
        # acquisition_job are the only evidenced receipt identities.
        "receipt_client_ids": [job["client_id"] for job in receipts],
    }


def assert_row_continuity(source: Mapping[str, Any], converted: Mapping[str, Any]) -> None:
    """Compare every table and every exact row, including nulls and multiplicity."""
    if set(source) != set(converted):
        raise AssertionError(f"table set changed: {set(source) ^ set(converted)}")
    for table in source:
        if list(source[table]) != list(converted[table]):
            raise AssertionError(f"exact row continuity mismatch: {table}")


def assert_fixture_a(observation: Mapping[str, Any]) -> None:
    """Check only the A-fixture facts explicitly established by its source."""
    requests = observation["requests_by_viewer"]
    actual = {viewer: [row["id"] for row in entries] for viewer, entries in requests.items()}
    if actual != {2: [3, 1], 3: [4, 2]}:
        raise AssertionError(f"Library.requests order/ownership mismatch: {actual!r}")
    jobs = {job["id"]: job for job in observation["acquisition_jobs"]}
    links = observation["job_subscriptions"]
    shared_links = {link["request_id"] for link in links if link["job_id"] == 1}
    if 1 not in jobs or shared_links != {1, 2}:
        raise AssertionError("source shared job 1 must subscribe exactly to requests 1 and 2")
    if observation["receipt_client_ids"] != ["receipt-3", "receipt-4"]:
        raise AssertionError("A-fixture receipt client_id values differ from source")
