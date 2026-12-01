"""Bound the decoded response body before parsing JSON from a provider."""
import json
import time


def read_json(response, byte_limit, seconds=30):
    deadline = time.monotonic() + seconds
    body = bytearray()
    for chunk in response.iter_content(65536):
        if len(body) + len(chunk) > byte_limit or time.monotonic() > deadline:
            raise ValueError('Provider response exceeded its size or time limit.')
        body.extend(chunk)
    try:
        return json.loads(body)
    except RecursionError:
        raise ValueError('Provider response is nested too deeply.') from None
