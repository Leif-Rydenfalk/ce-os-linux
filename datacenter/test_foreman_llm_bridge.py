"""Integration tests for Multi-Laptop Qwen4 / Local-LLM Foreman Bridge (w28)."""

from __future__ import annotations

import http.server
import json
import socketserver
import threading
import unittest
import urllib.error
import urllib.request

from foreman_llm_bridge import plan_qwen4_fleet, start_bridge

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
                    "choices": [{"index": 0, "message": {"role": "assistant", "content": f"Habari from {worker_name}"}, "finish_reason": "stop"}],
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


def _call(port: int, method: str, path: str, payload: dict | None = None) -> tuple[int, dict]:
    raw = None if payload is None else json.dumps(payload).encode()
    headers = {"Content-Type": "application/json"} if raw is not None else {}
    req = urllib.request.Request(f"http://127.0.0.1:{port}{path}", data=raw, headers=headers, method=method)
    try:
        with NO_PROXY.open(req, timeout=10) as r:
            return r.status, json.loads(r.read())
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read())


class TestForemanLLMBridge(unittest.TestCase):
    def test_multi_laptop_cluster_registration_failover_and_live_status(self) -> None:
        w_bad, p_bad = _start_mock_worker("laptop-01", "qwen4-4b-q4", fail=True)
        w_ok, p_ok = _start_mock_worker("laptop-02", "qwen4-4b-q4", fail=False)
        srv, _ = start_bridge(port=0, local_probe_candidates=[])
        port = srv.server_address[1]
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        try:
            st1, _ = _call(
                port, "POST", "/api/cluster/register",
                {"node_id": "laptop-01", "base_url": f"http://127.0.0.1:{p_bad}", "ram_gb": 8, "cores": 4, "models": ["qwen4-4b-q4"]},
            )
            st2, _ = _call(
                port, "POST", "/api/cluster/register",
                {"node_id": "laptop-02", "base_url": f"http://127.0.0.1:{p_ok}", "ram_gb": 8, "cores": 4, "models": ["qwen4-4b-q4"]},
            )
            self.assertEqual((st1, st2), (200, 200))

            # Status endpoint returns English & Swahili technician summaries + placement plan
            st_s, snap = _call(port, "GET", "/api/cluster/status")
            self.assertEqual(st_s, 200)
            self.assertEqual(snap["placement_plan"]["healthy_laptops"], 2)
            self.assertIn("sw", snap["placement_plan"]["kenya_technician_summary"])

            # Chat request hits laptop-01 (503) and automatically fails over to laptop-02 (200)!
            st_c, chat = _call(
                port, "POST", "/v1/chat/completions",
                {"model": "qwen4-4b-q4", "messages": [{"role": "user", "content": "Hello Nairobi"}]},
            )
            self.assertEqual(st_c, 200, chat)
            self.assertEqual(chat["choices"][0]["message"]["content"], "Habari from laptop-02")
            self.assertEqual(chat["defab_routing"]["served_by"], "laptop-02")
            self.assertTrue(chat["defab_routing"]["failover_used"])
            self.assertFalse(chat["defab_routing"]["ring_probe_only"])
        finally:
            srv.shutdown(); srv.server_close()
            w_bad.shutdown(); w_bad.server_close()
            w_ok.shutdown(); w_ok.server_close()

    def test_live_local_ce_pod_node_honestly_tagged_ring_probe_only(self) -> None:
        srv, _ = start_bridge(port=0)
        port = srv.server_address[1]
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        try:
            st, snap = _call(port, "GET", "/api/cluster/status")
            self.assertEqual(st, 200)
            pod_backends = [b for b in snap["live_local_backends"] if b["backend_kind"] == "ce-pod-node-ring"]
            if pod_backends:
                self.assertTrue(pod_backends[0]["ring_probe_only"])
                st_c, chat = _call(
                    port, "POST", "/v1/chat/completions",
                    {"model": pod_backends[0]["models"][0], "messages": [{"role": "user", "content": "ping"}]},
                )
                self.assertEqual(st_c, 200)
                self.assertTrue(chat["defab_routing"]["ring_probe_only"])
        finally:
            srv.shutdown(); srv.server_close()

    def test_fleet_planner_scales_to_50_laptops_for_qwen4_235b(self) -> None:
        workers = [{"node_id": f"lap-{i:02d}", "ram_gb": 16.0, "cores": 4, "healthy": True} for i in range(50)]
        plan = plan_qwen4_fleet(workers)
        self.assertEqual(plan["healthy_laptops"], 50)
        self.assertEqual(plan["recommended_model"]["id"], "qwen4-235b-a22b-q4")
        self.assertTrue(all(s["redundant"] for s in plan["stages"]))


if __name__ == "__main__":
    unittest.main()
