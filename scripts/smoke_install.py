"""Exercise only the isolated CI install on loopback. Never print credentials."""
import http.cookiejar
import json
import secrets
import sys
import urllib.request

url = "http://127.0.0.1:" + str(int(sys.argv[1]))
client = urllib.request.build_opener(urllib.request.ProxyHandler({}),
    urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))

def call(path, payload=None, csrf=None):
    request = urllib.request.Request(url + path)
    if payload:
        request.add_header("Content-Type", "application/json")
        request.add_header("X-CSRF-Token", csrf)
        request.data = json.dumps(payload).encode()
    with client.open(request, timeout=30) as response:
        return json.load(response)

assert call("/health")["setupRequired"]
user = dict(username="owner", password=secrets.token_urlsafe(32))
assert call("/api/setup/claim", dict(user, publicUrl=url, code=sys.stdin.read().strip()),
            call("/api/setup/session")["csrf"])["ok"]
assert call("/api/login", user, call("/api/session")["csrf"])["csrf"]
assert not call("/health").get("setupRequired")
print("Setup code accepted and administrator login passed.")
