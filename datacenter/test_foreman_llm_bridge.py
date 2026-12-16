"""Integration & security regression tests for Multi-Laptop Qwen4 / Local-LLM Foreman Bridge (w26/w28)."""

from __future__ import annotations

import http.server
import json
from pathlib import Path
import socketserver
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request

from foreman_llm_bridge import (
    DEFAULT_BRIDGE_PORT,
    make_ce_iam_register_authorizer,
    plan_qwen4_fleet,
    start_bridge,
)

_ROOT = Path(__file__).resolve().parent.parent
for _p in (str(_ROOT / "app-mesh"), str(_ROOT / "economy-cell")):
    if _p not in sys.path:
        sys.path.insert(0, _p)

NO_PROXY = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def _start_mock_worker(worker_name: str, model_id: str, fail: bool = False):
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args) -> None:
            return

        def do_GET(self) -> None:
            if self.path == "/v1/models":
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(json.dumps({"object": "list", "data": [{"id": model_id}]}).encode())
                return
            self.send_response(404)
            self.end_headers()

        def do_POST(self) -> None:
            if self.path == "/v1/chat/completions":
                length = int(self.headers.get("Content-Length", "0"))
                _ = self.rfile.read(length)
                if fail:
                    self.send_response(503)
                    self.send_header("Content-Type", "application/json")
                    self.end_headers()
                    self.wfile.write(b'{"error":"overloaded"}')
                    return
                body = {
                    "id": f"chatcmpl-{worker_name}",
                    "object": "chat.completion",
                    "model": model_id,
                    "choices": [
                        {
                            "index": 0,
                            "message": {"role": "assistant", "content": f"Habari from {worker_name}"},
                            "finish_reason": "stop",
                        }
                    ],
                    "usage": {"prompt_tokens": 5, "completion_tokens": 4, "total_tokens": 9},
                }
                raw = json.dumps(body).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)
                return
            self.send_response(404)
            self.end_headers()

    srv = socketserver.TCPServer(("127.0.0.1", 0), Handler)
    port = srv.server_address[1]
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv, port


def _call_raw(
    port: int,
    method: str,
    path: str,
    raw_body: bytes | None = None,
    headers: dict[str, str] | None = None,
) -> tuple[int, dict, dict[str, str]]:
    req_headers = dict(headers or {})
    if raw_body is not None and "Content-Type" not in req_headers:
        req_headers["Content-Type"] = "application/json"
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}", data=raw_body, headers=req_headers, method=method
    )
    try:
        with NO_PROXY.open(req, timeout=10) as r:
            return r.status, json.loads(r.read()), {k.lower(): v for k, v in r.headers.items()}
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read()), {k.lower(): v for k, v in e.headers.items()}


def _call(
    port: int,
    method: str,
    path: str,
    payload: dict | None = None,
    headers: dict[str, str] | None = None,
) -> tuple[int, dict, dict[str, str]]:
    raw = None if payload is None else json.dumps(payload).encode()
    return _call_raw(port, method, path, raw_body=raw, headers=headers)


class TestForemanLLMBridge(unittest.TestCase):
    def test_default_port_avoids_18950_collision(self) -> None:
        self.assertEqual(DEFAULT_BRIDGE_PORT, 18955)
        self.assertNotEqual(DEFAULT_BRIDGE_PORT, 18950)

    def test_fail_closed_registration_cors_ssrf_ring_spoof_and_nan(self) -> None:
        # 1. Default start_bridge() MUST be fail-closed on /api/cluster/register
        srv_closed, _ = start_bridge(port=0, local_probe_candidates=[])
        p_closed = srv_closed.server_address[1]
        threading.Thread(target=srv_closed.serve_forever, daemon=True).start()
        try:
            st, body, hdrs = _call(
                p_closed,
                "POST",
                "/api/cluster/register",
                {"node_id": "rogue-1", "base_url": "http://127.0.0.1:19653"},
            )
            self.assertEqual(st, 403, body)
            self.assertNotEqual(hdrs.get("access-control-allow-origin"), "*")
        finally:
            srv_closed.shutdown()
            srv_closed.server_close()

        # 2. Authenticated bridge with strict CORS + SSRF + ring-probe + NaN hardening
        secret = "test-register-secret-2026"
        auth_hdr = {"Authorization": f"Bearer {secret}"}
        srv, _ = start_bridge(
            port=0,
            local_probe_candidates=[],
            register_secret=secret,
            allowed_origins=["http://127.0.0.1:18943"],
        )
        port = srv.server_address[1]
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        try:
            # Wrong/missing bearer token -> 403
            st_noauth, _, _ = _call(
                port, "POST", "/api/cluster/register",
                {"node_id": "lap-a", "base_url": "http://127.0.0.1:19653"},
            )
            self.assertEqual(st_noauth, 403)

            # Disallowed Origin on mutating POST & OPTIONS -> 403, NEVER wildcard '*'
            st_evil_opt, _, hdr_evil_opt = _call(
                port, "OPTIONS", "/api/cluster/register", headers={"Origin": "https://evil.example"}
            )
            self.assertEqual(st_evil_opt, 403)
            self.assertNotIn("access-control-allow-origin", hdr_evil_opt)

            st_evil_post, _, hdr_evil_post = _call(
                port, "POST", "/api/cluster/register",
                {"node_id": "lap-a", "base_url": "http://127.0.0.1:19653"},
                headers={**auth_hdr, "Origin": "https://evil.example"},
            )
            self.assertEqual(st_evil_post, 403)
            self.assertNotIn("access-control-allow-origin", hdr_evil_post)

            # Allowed Origin is echoed cleanly (never '*') with Vary: Origin
            st_ok_get, _, hdr_ok = _call(
                port, "GET", "/health", headers={"Origin": "http://127.0.0.1:18943"}
            )
            self.assertEqual(st_ok_get, 200)
            self.assertEqual(hdr_ok.get("access-control-allow-origin"), "http://127.0.0.1:18943")
            self.assertEqual(hdr_ok.get("vary"), "Origin")

            # SSRF / URL validation rejects metadata IP, public IP, non-http, path/query/frag, creds, unallowlisted port
            bad_urls = [
                "file:///etc/passwd",
                "http://169.254.169.254:8080",
                "http://8.8.8.8:8080",
                "http://evil.example:8080",
                "http://127.0.0.1:19653/extra/path",
                "http://127.0.0.1:19653?foo=bar",
                "http://127.0.0.1:19653#frag",
                "http://user:pass@127.0.0.1:19653",
                "http://127.0.0.1:22",
                "http://127.0.0.1:18950",
            ]
            for bad in bad_urls:
                st_b, body_b, _ = _call(
                    port, "POST", "/api/cluster/register",
                    {"node_id": "lap-ssrf", "base_url": bad, "ram_gb": 8, "cores": 4},
                    headers=auth_hdr,
                )
                self.assertEqual(st_b, 400, f"Expected 400 for {bad}, got {st_b}: {body_b}")

            # Refuse ring_probe_only spoofing on port 8081
            st_spoof1, _, _ = _call(
                port, "POST", "/api/cluster/register",
                {
                    "node_id": "lap-spoof",
                    "base_url": "http://127.0.0.1:8081",
                    "backend_kind": "llama-server",
                },
                headers=auth_hdr,
            )
            self.assertEqual(st_spoof1, 400)

            st_spoof2, _, _ = _call(
                port, "POST", "/api/cluster/register",
                {
                    "node_id": "lap-spoof2",
                    "base_url": "http://127.0.0.1:8081",
                    "backend_kind": "ce-pod-node-ring",
                    "ring_probe_only": False,
                },
                headers=auth_hdr,
            )
            self.assertEqual(st_spoof2, 400)

            # Reject NaN / Infinity JSON poisoning & boolean ram_gb/cores
            for raw_bad in (
                b'{"node_id":"lap-nan","base_url":"http://127.0.0.1:19653","ram_gb":NaN,"cores":4}',
                b'{"node_id":"lap-inf","base_url":"http://127.0.0.1:19653","ram_gb":Infinity,"cores":4}',
                b'{"node_id":"lap-bool","base_url":"http://127.0.0.1:19653","ram_gb":true,"cores":4}',
                b'{"node_id":"lap-neg","base_url":"http://127.0.0.1:19653","ram_gb":-4,"cores":4}',
            ):
                st_nan, body_nan, _ = _call_raw(
                    port, "POST", "/api/cluster/register", raw_body=raw_bad, headers=auth_hdr
                )
                self.assertEqual(st_nan, 400, f"Expected 400 for {raw_bad!r}, got {st_nan}: {body_nan}")

            # Status endpoint remains clean, valid strict JSON
            st_s, snap, _ = _call(port, "GET", "/api/cluster/status")
            self.assertEqual(st_s, 200)
            self.assertEqual(snap["registered_workers"], [])
        finally:
            srv.shutdown()
            srv.server_close()

    def test_multi_laptop_cluster_registration_failover_and_live_status(self) -> None:
        w_bad, p_bad = _start_mock_worker("laptop-01", "qwen4-4b-q4", fail=True)
        w_ok, p_ok = _start_mock_worker("laptop-02", "qwen4-4b-q4", fail=False)
        secret = "cluster-mesh-secret"
        auth_hdr = {"Authorization": f"Bearer {secret}"}
        srv, _ = start_bridge(
            port=0,
            local_probe_candidates=[],
            register_secret=secret,
            allowed_worker_ports={p_bad, p_ok},
        )
        port = srv.server_address[1]
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        try:
            st1, _, _ = _call(
                port,
                "POST",
                "/api/cluster/register",
                {"node_id": "laptop-01", "base_url": f"http://127.0.0.1:{p_bad}", "ram_gb": 8, "cores": 4, "models": ["qwen4-4b-q4"]},
                headers=auth_hdr,
            )
            st2, _, _ = _call(
                port,
                "POST",
                "/api/cluster/register",
                {"node_id": "laptop-02", "base_url": f"http://127.0.0.1:{p_ok}", "ram_gb": 8, "cores": 4, "models": ["qwen4-4b-q4"]},
                headers=auth_hdr,
            )
            self.assertEqual((st1, st2), (200, 200))

            # Status endpoint returns English & Swahili technician summaries + placement plan
            st_s, snap, _ = _call(port, "GET", "/api/cluster/status")
            self.assertEqual(st_s, 200)
            self.assertEqual(snap["placement_plan"]["healthy_laptops"], 2)
            self.assertIn("sw", snap["placement_plan"]["kenya_technician_summary"])

            # Chat request hits laptop-01 (503) and automatically fails over to laptop-02 (200)!
            st_c, chat, _ = _call(
                port,
                "POST",
                "/v1/chat/completions",
                {"model": "qwen4-4b-q4", "messages": [{"role": "user", "content": "Hello Nairobi"}]},
            )
            self.assertEqual(st_c, 200, chat)
            self.assertEqual(chat["choices"][0]["message"]["content"], "Habari from laptop-02")
            self.assertEqual(chat["defab_routing"]["served_by"], "laptop-02")
            self.assertTrue(chat["defab_routing"]["failover_used"])
            self.assertFalse(chat["defab_routing"]["ring_probe_only"])
        finally:
            srv.shutdown()
            srv.server_close()
            w_bad.shutdown()
            w_bad.server_close()
            w_ok.shutdown()
            w_ok.server_close()

    def test_ce_iam_capability_authorizer_with_pop_replay_protection(self) -> None:
        from app_cap_mesh import AppIdentity, AppMeshBroker
        from ledger import CeIamAuthorizer, PopReplayCache

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            bridge_id = AppIdentity("llm-bridge", root / "bridge")
            worker_id = AppIdentity("laptop-worker", root / "worker")
            broker = AppMeshBroker(bridge_id, state_dir=root / "broker", allow_offline_local_revocation=True)
            grant = bridge_id.mint_app_grant(
                worker_id.node_id,
                ["llm.cluster:register"],
                bridge_id.node_id,
            )
            ce_auth = CeIamAuthorizer(
                bridge_id,
                broker=broker,
                replay_cache=PopReplayCache(root / "pop-replay.json"),
                allow_offline_local_revocation=True,
            )
            srv, _ = start_bridge(
                port=0,
                local_probe_candidates=[],
                register_authorizer=make_ce_iam_register_authorizer(ce_auth),
            )
            port = srv.server_address[1]
            threading.Thread(target=srv.serve_forever, daemon=True).start()
            try:
                body_obj = {
                    "node_id": "laptop-ce-iam",
                    "base_url": "http://127.0.0.1:19653",
                    "ram_gb": 16,
                    "cores": 8,
                }
                raw_body = json.dumps(body_obj).encode()
                pop = worker_id.sign_pop(
                    action="llm.cluster:register",
                    target_node_id=bridge_id.node_id,
                    method="POST",
                    path="/api/cluster/register",
                    body=raw_body,
                )
                hdrs = {
                    "X-CE-Token": grant["token"],
                    "X-CE-Requester": worker_id.node_id,
                    "X-CE-Pop-Msg": pop["pop_msg"],
                    "X-CE-Pop-Sig": pop["pop_sig"],
                }
                st_ok, body_ok, _ = _call_raw(
                    port,
                    "POST",
                    "/api/cluster/register",
                    raw_body=raw_body,
                    headers=hdrs,
                )
                self.assertEqual(st_ok, 200, body_ok)
                # Replaying exact same ce-pop-v1 proof MUST fail closed (403)
                st_replay, _, _ = _call_raw(
                    port,
                    "POST",
                    "/api/cluster/register",
                    raw_body=raw_body,
                    headers=hdrs,
                )
                self.assertEqual(st_replay, 403)
            finally:
                srv.shutdown()
                srv.server_close()

    def test_live_local_ce_pod_node_honestly_tagged_ring_probe_only(self) -> None:
        srv, _ = start_bridge(port=0)
        port = srv.server_address[1]
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        try:
            st, snap, _ = _call(port, "GET", "/api/cluster/status")
            self.assertEqual(st, 200)
            pod_backends = [b for b in snap["live_local_backends"] if b["backend_kind"] == "ce-pod-node-ring"]
            if pod_backends:
                self.assertTrue(pod_backends[0]["ring_probe_only"])
                st_c, chat, _ = _call(
                    port,
                    "POST",
                    "/v1/chat/completions",
                    {"model": pod_backends[0]["models"][0], "messages": [{"role": "user", "content": "ping"}]},
                )
                self.assertEqual(st_c, 200)
                self.assertTrue(chat["defab_routing"]["ring_probe_only"])
        finally:
            srv.shutdown()
            srv.server_close()

    def test_fleet_planner_scales_to_50_laptops_for_qwen4_235b(self) -> None:
        workers = [{"node_id": f"lap-{i:02d}", "ram_gb": 16.0, "cores": 4, "healthy": True} for i in range(50)]
        plan = plan_qwen4_fleet(workers)
        self.assertEqual(plan["healthy_laptops"], 50)
        self.assertEqual(plan["recommended_model"]["id"], "qwen4-235b-a22b-q4")
        self.assertTrue(all(s["redundant"] for s in plan["stages"]))


if __name__ == "__main__":
    unittest.main()
