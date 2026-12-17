"""POST is closed by default: visitors get a short allowlist at a limited rate, everything else needs the operator token."""
import http.client
import json
import os
import sys
import tempfile
import threading
import unittest

os.environ["CE_OS_DATA"] = tempfile.mkdtemp()
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
import server  # noqa: E402

TOKEN = "test-token"
OPERATOR_PATHS = (
    "/v1/pod/register", "/v1/pod/deregister", "/v1/pod/prune", "/v1/pod/power", "/v1/pod/federate",
    "/v1/pod/federation/prune", "/v1/pod/route", "/v1/pod/ring-test", "/v1/diloco/round", "/api/cells",
    "/api/cells/move", "/api/fleet/runs", "/api/market/listings", "/api/civic/verify", "/api/factory/pair",
    "/api/factory/federation/match", "/api/apps/submit", "/api/schools/kits", "/api/logistics/dispatch",
    "/api/rag/index", "/api/exchange/claim", "/api/alice/round", "/api/speculative/infer", "/api/not-there",
)


class PostGate(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        server.init_db()
        server.CeOsHandler.log_message = lambda *a: None
        cls.srv = server.http.server.ThreadingHTTPServer(("127.0.0.1", 0), server.CeOsHandler)
        threading.Thread(target=cls.srv.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls):
        cls.srv.shutdown()
        cls.srv.server_close()

    def setUp(self):
        server.ADMIN_TOKEN = TOKEN
        server._HITS.clear()

    def call(self, path, body=b"{}", ip="203.0.113.1", token=None, method="POST"):
        c = http.client.HTTPConnection("127.0.0.1", self.srv.server_address[1], timeout=10)
        headers = {"CF-Connecting-IP": ip}
        if token is not None:
            headers["Authorization"] = "Bearer " + token
        c.request(method, path, body if method == "POST" else None, headers)
        r = c.getresponse()
        data = r.read()
        c.close()
        return r.status, data

    def test_operator_posts_need_the_token_under_every_prefix(self):
        for i, path in enumerate(OPERATOR_PATHS):
            for prefix in ("", "/os", "/play-api/os"):
                server._HITS.clear()
                self.assertEqual(self.call(prefix + path)[0], 401, prefix + path)

    def test_wrong_empty_or_unconfigured_token_is_refused(self):
        self.assertEqual(self.call("/api/cells", token="nope")[0], 401)
        self.assertEqual(self.call("/api/cells", token="")[0], 401)
        server.ADMIN_TOKEN = ""
        self.assertEqual(self.call("/api/cells", token="")[0], 401)

    def test_operator_passes(self):
        status, data = self.call("/api/cells", json.dumps({"title": "t"}).encode(), token=TOKEN)
        self.assertEqual(status, 200, data)

    def test_refused_post_changes_nothing(self):
        def count():
            return len(json.loads(self.call("/api/cells", method="GET")[1])["cells"])
        before = count()
        self.call("/api/cells", json.dumps({"title": "intruder"}).encode())
        self.assertEqual(count(), before)

    def test_visitor_is_rate_limited_per_address(self):
        body = json.dumps({"query": "maize"}).encode()
        codes = [self.call("/api/rag/search", body)[0] for _ in range(server.RATE_PER_CLIENT + 1)]
        self.assertEqual(codes[:-1], [200] * server.RATE_PER_CLIENT)
        self.assertEqual(codes[-1], 429)
        self.assertEqual(self.call("/api/rag/search", body, ip="203.0.113.2")[0], 200)
        self.assertEqual(self.call("/api/ai/chat", b'{"prompt":"hi"}')[0], 200)  # people behind one address share a route, not all

    def test_changing_address_does_not_pass_the_total_limit(self):
        body = json.dumps({"query": "maize"}).encode()
        codes = [self.call("/api/rag/search", body, ip=f"198.51.100.{i}")[0] for i in range(server.RATE_ALL_CLIENTS + 1)]
        self.assertEqual(codes[-1], 429)
        self.assertEqual(self.call("/api/ai/chat", b'{"prompt":"hi"}', ip="203.0.113.9")[0], 200)

    def test_one_ipv6_subscriber_is_one_visitor(self):
        body = json.dumps({"query": "maize"}).encode()
        codes = [self.call("/api/rag/search", body, ip=f"2001:db8:1:2::{i:x}")[0] for i in range(server.RATE_PER_CLIENT + 1)]
        self.assertEqual(codes[-1], 429)

    def test_guessing_is_rate_limited(self):
        codes = [self.call("/api/cells", token="guess")[0] for _ in range(server.RATE_DENIED_PER_CLIENT + 1)]
        self.assertEqual(codes[-1], 429)

    def test_bad_bodies(self):
        self.assertEqual(self.call("/api/rag/search", b"[1]")[0], 400)
        self.assertEqual(self.call("/api/rag/search", b"x" * (server.MAX_POST_BYTES + 1))[0], 413)

    def test_chosen_discovery_target_needs_the_token(self):
        self.assertEqual(self.call("/api/pods/discover?target=192.0.2.1:9", method="GET")[0], 401)
        self.assertEqual(self.call("/api/pods/discover", method="GET")[0], 401)


if __name__ == "__main__":
    unittest.main()
