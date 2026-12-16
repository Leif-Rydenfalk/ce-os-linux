"""Unit & integration tests for Build 13 laptop resilience fixes."""

from __future__ import annotations

import base64
import hashlib
import http.server
import json
from pathlib import Path
import socketserver
import subprocess
import tempfile
import threading
import time
import unittest

from laptop_resilience import (
    AsyncModelMonitor,
    CLOCK_TOPIC,
    fetch_clock_with_mesh_fallback,
    probe_compute_job,
    run_llama_probe,
    verify_signed_clock_proof,
)


class _FakeLlamaState:
    def __init__(self, fail_503_count: int = 2, completion_delay_s: float = 0.05) -> None:
        self.fail_503_count = fail_503_count
        self.health_calls = 0
        self.completion_delay_s = completion_delay_s


def _start_fake_llama(state: _FakeLlamaState):
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args) -> None:
            return

        def do_GET(self) -> None:
            if self.path == "/health":
                state.health_calls += 1
                if state.health_calls <= state.fail_503_count:
                    self.send_response(503)
                    self.send_header("Content-Type", "application/json")
                    self.end_headers()
                    self.wfile.write(json.dumps({"error": {"message": "Loading model", "code": 503}}).encode())
                    return
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(json.dumps({"status": "ok"}).encode())
                return
            if self.path == "/v1/models":
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(json.dumps({"data": [{"id": "SmolLM2-135M.gguf"}]}).encode())
                return
            self.send_response(404)
            self.end_headers()

        def do_POST(self) -> None:
            if self.path == "/v1/chat/completions":
                length = int(self.headers.get("Content-Length", "0"))
                _ = self.rfile.read(length)
                time.sleep(state.completion_delay_s)
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                body = {
                    "choices": [{"message": {"content": "Nairobi is Kenya's vibrant tech hub."}}],
                    "usage": {"prompt_tokens": 12, "completion_tokens": 9, "total_tokens": 21},
                    "timings": {"predicted_per_second": 18.4},
                }
                self.wfile.write(json.dumps(body).encode())
                return
            self.send_response(404)
            self.end_headers()

    srv = socketserver.TCPServer(("127.0.0.1", 0), Handler)
    port = srv.server_address[1]
    t = threading.Thread(target=srv.serve_forever, daemon=True)
    t.start()
    return srv, port


class TestBuild13Resilience(unittest.TestCase):
    def test_llama_503_retry_recovers_cleanly(self) -> None:
        state = _FakeLlamaState(fail_503_count=3, completion_delay_s=0.02)
        srv, port = _start_fake_llama(state)
        try:
            res = run_llama_probe(
                port=port,
                health_wait_s=10.0,
                inference_timeout_s=10.0,
                sleep_fn=lambda _: time.sleep(0.01),
            )
            self.assertNotIn("model_error", res)
            self.assertEqual(res["model"], "SmolLM2-135M.gguf")
            self.assertEqual(res["usage"]["completion_tokens"], 9)
            self.assertGreaterEqual(state.health_calls, 4)
        finally:
            srv.shutdown()
            srv.server_close()

    def test_async_model_monitor_never_blocks_enrollment_and_updates_file(self) -> None:
        state = _FakeLlamaState(fail_503_count=0, completion_delay_s=0.4)
        srv, port = _start_fake_llama(state)
        try:
            with tempfile.TemporaryDirectory() as td:
                rpath = Path(td) / "compute-result.json"
                base = {
                    "boot": "boot-uuid-123",
                    "node": "a" * 64,
                    "build": "defab-20261216-13",
                    "job": {"ok": True, "sandbox": "bwrap+scope"},
                }
                ready_events: list[dict] = []
                mon = AsyncModelMonitor(
                    result_path=rpath,
                    port=port,
                    health_wait_s=5.0,
                    inference_timeout_s=5.0,
                    on_ready=lambda m: ready_events.append(m),
                )
                t0 = time.monotonic()
                immediate = mon.start(base, quick_wait_s=0.05)
                elapsed = time.monotonic() - t0
                # Enrollment returned promptly without blocking on slow model!
                self.assertLess(elapsed, 0.25)
                self.assertIn("model_error", immediate)
                self.assertTrue(immediate["job"]["ok"])

                # Wait for async completion and confirm compute-result.json updated atomically!
                mon.join(timeout=5.0)
                self.assertEqual(len(ready_events), 1)
                final = json.loads(rpath.read_text())
                self.assertNotIn("model_error", final)
                self.assertEqual(final["usage"]["completion_tokens"], 9)
                self.assertEqual(final["boot"], "boot-uuid-123")
                self.assertTrue(final["job"]["ok"])
        finally:
            srv.shutdown()
            srv.server_close()

    def test_compute_job_retries_cold_boot_then_passes(self) -> None:
        calls = {"health": 0, "run": 0}

        def fake_run(*args, timeout=30):
            if "HealthOp" in args:
                calls["health"] += 1
                if calls["health"] == 1:
                    raise subprocess.CalledProcessError(1, args)
                return json.dumps({"ok": True, "version": "0.1.0"}).encode()
            if "Run" in args:
                calls["run"] += 1
                task = json.loads(args[args.index("Run") + 1])
                nonce = task["cmd"].split()[1]
                digest = hashlib.sha256(nonce.encode()).hexdigest()
                return json.dumps(
                    {
                        "exit": 0,
                        "timed_out": False,
                        "ms": 91,
                        "sandbox": "bwrap+scope",
                        "id": 7,
                        "stdout": f"{digest}  -\n",
                    }
                ).encode()
            raise AssertionError(f"Unexpected cmd: {args}")

        report = probe_compute_job(fake_run, attempts=3, sleep_fn=lambda _: None)
        self.assertTrue(report["ok"])
        self.assertEqual(report["sandbox"], "bwrap+scope")
        self.assertEqual(report["attempt"], 2)

    def test_compute_job_rejects_unsandboxed_or_wrong_sandbox(self) -> None:
        def fake_run(*args, timeout=30):
            if "HealthOp" in args:
                return json.dumps({"ok": True}).encode()
            task = json.loads(args[args.index("Run") + 1])
            nonce = task["cmd"].split()[1]
            digest = hashlib.sha256(nonce.encode()).hexdigest()
            return json.dumps(
                {
                    "exit": 0,
                    "timed_out": False,
                    "ms": 10,
                    "sandbox": "bwrap",  # missing +scope!
                    "id": 1,
                    "stdout": f"{digest}  -\n",
                }
            ).encode()

        report = probe_compute_job(fake_run, attempts=2, sleep_fn=lambda _: None)
        self.assertFalse(report["ok"])
        self.assertEqual(report["sandbox"], "bwrap")

    def test_signed_clock_mesh_fallback_and_tamper_rejection(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td_p = Path(td)
            key_p = td_p / "office.key"
            pem_p = td_p / "office.pem"
            cfg_p = td_p / "office.json"
            subprocess.run(
                [
                    "openssl", "req", "-x509", "-newkey", "ec",
                    "-pkeyopt", "ec_paramgen_curve:prime256v1",
                    "-keyout", str(key_p), "-out", str(pem_p),
                    "-days", "30", "-nodes", "-subj", "/CN=defab-office-test",
                ],
                check=True,
                capture_output=True,
            )
            controller_id = "0e95015b2d034b3c973e1fe22e2e811067c409daa24e01ac8d9eadb1543ed493"
            # Point LAN receiver to an unreachable RFC1918 address (closed port) so mesh fallback runs.
            cfg_p.write_text(json.dumps({"controller": controller_id, "receiver": "http://127.0.0.1:18639/defab"}))

            now_epoch = int(time.time())

            def sign_clock(nonce: str, secs: int) -> dict:
                msg = f"defab-clock-v1:{nonce}:{secs}".encode("ascii")
                sig = subprocess.run(
                    ["openssl", "dgst", "-sha256", "-sign", str(key_p)],
                    input=msg,
                    check=True,
                    capture_output=True,
                ).stdout
                return {"nonce": nonce, "seconds": secs, "signature": base64.b64encode(sig).decode()}

            def fake_mesh(to: str, topic: str, payload: bytes) -> bytes:
                self.assertEqual(to, controller_id)
                self.assertEqual(topic, CLOCK_TOPIC)
                req = json.loads(payload)
                return json.dumps(sign_clock(req["nonce"], now_epoch)).encode()

            secs, source = fetch_clock_with_mesh_fallback(cfg_p, pem_p, mesh_requester=fake_mesh)
            self.assertEqual(secs, now_epoch)
            self.assertEqual(source, "office-ce-mesh")

            # Tampered timestamp must fail closed!
            tampered = sign_clock("abcd" * 8, now_epoch)
            tampered["seconds"] = now_epoch + 10
            with self.assertRaises(subprocess.CalledProcessError):
                verify_signed_clock_proof(tampered, "abcd" * 8, pem_p, rtt_seconds=0.2)

            # Delayed proof (>5s RTT) must fail closed!
            valid = sign_clock("abcd" * 8, now_epoch)
            with self.assertRaises(ValueError):
                verify_signed_clock_proof(valid, "abcd" * 8, pem_p, rtt_seconds=6.1)

    def test_clock_hostname_url_falls_back_to_mesh_without_crashing(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td_p = Path(td)
            key_p, pem_p, cfg_p = td_p / "office.key", td_p / "office.pem", td_p / "office.json"
            subprocess.run(
                [
                    "openssl", "req", "-x509", "-newkey", "ec",
                    "-pkeyopt", "ec_paramgen_curve:prime256v1",
                    "-keyout", str(key_p), "-out", str(pem_p),
                    "-days", "30", "-nodes", "-subj", "/CN=defab-office-hostname",
                ],
                check=True,
                capture_output=True,
            )
            controller_id = "0e95015b2d034b3c973e1fe22e2e811067c409daa24e01ac8d9eadb1543ed493"
            # Hostname, IPv6, malformed ports, empty host, garbage URL must ALL fall back to mesh without crashing!
            for bad_recv in [
                "http://office.local:18639/defab",
                "http://[fd00::5]:18639/defab",
                "http://10.0.0.5:99999/defab",
                "http://10.0.0.5:abc/defab",
                "http:///defab",
                "not a url",
                None,
                12345,
                {},
                [],
            ]:
                cfg_p.write_text(json.dumps({"controller": controller_id, "receiver": bad_recv}))
                now_epoch = int(time.time())

                def fake_mesh(to: str, topic: str, payload: bytes) -> bytes:
                    nonce = json.loads(payload)["nonce"]
                    msg = f"defab-clock-v1:{nonce}:{now_epoch}".encode("ascii")
                    sig = subprocess.run(
                        ["openssl", "dgst", "-sha256", "-sign", str(key_p)],
                        input=msg, check=True, capture_output=True,
                    ).stdout
                    return json.dumps({"nonce": nonce, "seconds": now_epoch, "signature": base64.b64encode(sig).decode()}).encode()

                secs, source = fetch_clock_with_mesh_fallback(cfg_p, pem_p, mesh_requester=fake_mesh)
                self.assertEqual(secs, now_epoch, f"Failed for {bad_recv}")
                self.assertEqual(source, "office-ce-mesh", f"Failed for {bad_recv}")

    def test_clock_lan_http_branch_end_to_end(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td_p = Path(td)
            key_p, pem_p, cfg_p = td_p / "office.key", td_p / "office.pem", td_p / "office.json"
            subprocess.run(
                [
                    "openssl", "req", "-x509", "-newkey", "ec",
                    "-pkeyopt", "ec_paramgen_curve:prime256v1",
                    "-keyout", str(key_p), "-out", str(pem_p),
                    "-days", "30", "-nodes", "-subj", "/CN=defab-office-lan",
                ],
                check=True,
                capture_output=True,
            )
            now_epoch = int(time.time())

            class ClockHandler(http.server.BaseHTTPRequestHandler):
                def log_message(self, format: str, *args) -> None:
                    return

                def do_GET(self) -> None:
                    if self.path.startswith("/clock/"):
                        nonce = self.path.split("/clock/", 1)[1]
                        msg = f"defab-clock-v1:{nonce}:{now_epoch}".encode("ascii")
                        sig = subprocess.run(
                            ["openssl", "dgst", "-sha256", "-sign", str(key_p)],
                            input=msg, check=True, capture_output=True,
                        ).stdout
                        body = json.dumps({"nonce": nonce, "seconds": now_epoch, "signature": base64.b64encode(sig).decode()}).encode()
                        self.send_response(200)
                        self.send_header("Content-Type", "application/json")
                        self.end_headers()
                        self.wfile.write(body)
                        return
                    self.send_response(404)
                    self.end_headers()

            srv = socketserver.TCPServer(("127.0.0.1", 0), ClockHandler)
            port = srv.server_address[1]
            t = threading.Thread(target=srv.serve_forever, daemon=True)
            t.start()
            try:
                controller_id = "0e95015b2d034b3c973e1fe22e2e811067c409daa24e01ac8d9eadb1543ed493"
                cfg_p.write_text(json.dumps({"controller": controller_id, "receiver": f"http://127.0.0.1:{port}/defab"}))
                # mesh_requester=None proves LAN HTTP branch itself succeeded without fallback!
                secs, source = fetch_clock_with_mesh_fallback(
                    cfg_p, pem_p, mesh_requester=None, allow_loopback_for_test=True
                )
                self.assertEqual(secs, now_epoch)
                self.assertEqual(source, "office-lan")
            finally:
                srv.shutdown()
                srv.server_close()

    def test_async_model_monitor_timeout_boundary_never_clobbers_completed_result(self) -> None:
        state = _FakeLlamaState(fail_503_count=0, completion_delay_s=0.01)
        srv, port = _start_fake_llama(state)
        try:
            with tempfile.TemporaryDirectory() as td:
                rpath = Path(td) / "compute-result.json"
                base = {"boot": "race-boot", "node": "c" * 64, "build": "defab-13", "job": {"ok": True}}
                for _ in range(15):
                    mon = AsyncModelMonitor(result_path=rpath, port=port, health_wait_s=5.0, inference_timeout_s=5.0)
                    # Repeatedly hammer quick_wait_s=0.01 right at completion boundary!
                    mon.start(base, quick_wait_s=0.01)
                    mon.join(timeout=5.0)
                    final = json.loads(rpath.read_text())
                    self.assertNotIn("model_error", final, f"TOCTOU clobbered completed result: {final}")
                    self.assertEqual(final["usage"]["completion_tokens"], 9)
        finally:
            srv.shutdown()
            srv.server_close()


if __name__ == "__main__":
    unittest.main()
