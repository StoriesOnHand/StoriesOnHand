"""Bound the decoded response body before parsing JSON from a provider."""
import json
import re
import time


JSON_TOKENS = re.compile(rb'\\.|["{}\[\]]', re.DOTALL)


def read_json(response, byte_limit, seconds=30):
    deadline = time.monotonic() + seconds
    body = bytearray()
    for chunk in response.iter_content(65536):
        if len(body) + len(chunk) > byte_limit or time.monotonic() > deadline:
            raise ValueError('Provider response exceeded its size or time limit.')
        body.extend(chunk)
    # Skip runs of ordinary string content. Check container depth before passing
    # provider-controlled data to the recursive JSON decoder.
    if b'\x00' in body:
        raise ValueError('Provider JSON must be UTF-8.')
    in_string = False
    depth = 0
    for token in JSON_TOKENS.finditer(body):
        value = token[0]
        if value == b'"':
            in_string = not in_string
        elif not in_string:
            if value in (b'{', b'['):
                depth += 1
                if depth > 64:
                    raise ValueError('Provider response is nested too deeply.')
            elif value in (b'}', b']'):
                depth -= 1
                if depth < 0:
                    raise ValueError('Provider JSON contains an unmatched closing bracket.')
    try:
        return json.loads(body)
    except RecursionError:
        raise ValueError('Provider response is nested too deeply.') from None
