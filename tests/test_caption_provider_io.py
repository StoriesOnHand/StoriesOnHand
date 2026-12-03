"""Loopback proof that a trickling provider is stopped at the total deadline."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Event, Thread
from time import monotonic
import unittest

from storiesonhand_web.caption_provider_io import fetch
from storiesonhand_web.services import ServiceError


class CaptionProviderDeadlineTests(unittest.TestCase):
    def test_trickling_body_cannot_extend_total_deadline(self):
        attempted = Event()

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                self.send_response(200)
                self.send_header('Content-Length', '96')
                self.end_headers()
                try:
                    for _ in range(96):
                        self.wfile.write(b'A')
                        self.wfile.flush()
                        attempted.set()
                        if stopping.wait(0.1):
                            break
                except OSError:
                    pass

        stopping = Event()
        with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
            worker = Thread(target=server.serve_forever, daemon=True)
            worker.start()
            try:
                started = monotonic()
                with self.assertRaisesRegex(ServiceError, 'overall response deadline'):
                    fetch('GET', f'http://127.0.0.1:{server.server_port}', timeout=3, limit=128)
                self.assertTrue(attempted.is_set(), 'the provider fixture was reached')
                self.assertLess(monotonic() - started, 7)
            finally:
                stopping.set()
                server.shutdown()
                worker.join(2)
