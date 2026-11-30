"""Credential-free administrator-configured service addresses."""
from urllib.parse import urlsplit


def valid_url(value):
    if not isinstance(value,str) or len(value)>500 or any(ord(char)<33 or ord(char)==127 for char in value):
        raise ValueError('Enter a complete http:// or https:// server address.')
    parsed=urlsplit(value)
    if parsed.scheme not in ('http','https') or not parsed.hostname or parsed.username or parsed.password or parsed.query or parsed.fragment:
        raise ValueError('Use a server address without a username, password or query string.')
    try:parsed.port
    except ValueError:raise ValueError('The server port is invalid.') from None
    return value.rstrip('/')
