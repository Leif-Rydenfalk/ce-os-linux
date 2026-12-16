"""Build 13 resilience module for Defab CE-OS installed laptops.

Fixes the three remaining Build 11/12 failures observed in out/b8e4/desktop-11d and desktop-12a:
1. model_check timeout / HTTP 503: llama-server returns 503 while loading GGUF and takes >8s on
   cold CPU/QEMU boots. Poll /health with bounded backoff in a background thread so enrollment
   and compute.job are NEVER blocked, and atomically update compute-result.json once ready.
2. compute.job cold-boot race: defab-inference.service started concurrently with ce-door.service,
   causing first-boot compute.job Run to fail with isolation=null. Probe compute.job HealthOp
   with retry/backoff and verify bwrap+scope + exact SHA-256 output.
3. Clock fallback: support NTP -> LAN office HTTP /clock/<nonce> -> signed CE-Net mesh clock
   (/mesh/request topic defab.clock.v1) with pinned office.pem verification and 5s RTT bound.
"""

from __future__ import annotations

import base64
import hashlib
import http.client
import ipaddress
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import Any, Callable, Optional

CLOCK_TOPIC = "defab.clock.v1"
CLOCK_MIN_EPOCH = 1704067200   # 2024-01-01T00:00:00Z
CLOCK_MAX_EPOCH = 4102444800   # 2100-01-01T00:00:00Z
CLOCK_MAX_RTT_S = 5.0

NO_PROXY_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def atomic_write(path: Path, data: bytes, mode: int = 0o600) -> None:
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    tmp = path.with_name(f"{path.name}.{secrets.token_hex(6)}")
    with tmp.open("xb") as f:
        f.write(data)
    tmp.chmod(mode)
    tmp.replace(path)


def sanitized_error(exc: BaseException) -> str:
    """Return a safe diagnostic string without leaking secrets, args, or prompts."""
    if isinstance(exc, urllib.error.HTTPError):
        return f"HTTPError {exc.code}"
    if isinstance(exc, subprocess.TimeoutExpired):
        return "TimeoutExpired"
    if isinstance(exc, subprocess.CalledProcessError):
        return f"CalledProcessError exit {exc.returncode}"
    return type(exc).__name__


def http_json(
    host: str,
    port: int,
    path: str,
    payload: Optional[dict[str, Any]] = None,
    timeout: float = 30.0,
) -> tuple[int, dict[str, Any]]:
    """Direct loopback HTTP JSON call bypassing any system proxy."""
    data = None if payload is None else json.dumps(payload).encode("utf-8")
    headers = {"Content-Type": "application/json"} if data is not None else {}
    req = urllib.request.Request(f"http://{host}:{port}/{path.lstrip('/')}", data, headers)
    try:
        with NO_PROXY_OPENER.open(req, timeout=timeout) as resp:
            raw = resp.read(2**20 + 1)
            if len(raw) > 2**20:
                raise ValueError("Oversized response")
            return resp.status, json.loads(raw)
    except urllib.error.HTTPError as err:
        raw = err.read(4096)
        try:
            body = json.loads(raw) if raw else {}
        except ValueError:
            body = {}
        return err.code, body


def wait_for_llama_health(
    port: int = 19653,
    host: str = "127.0.0.1",
    max_wait_s: float = 180.0,
    initial_delay_s: float = 0.5,
    max_delay_s: float = 8.0,
    sleep_fn: Callable[[float], None] = time.sleep,
    clock_fn: Callable[[], float] = time.monotonic,
) -> tuple[bool, str]:
    """Poll llama-server /health until HTTP 200 {'status': 'ok'} (retrying 503 & conn refused)."""
    deadline = clock_fn() + max_wait_s
    delay = initial_delay_s
    last_reason = "Model startup timed out"
    while True:
        remaining = deadline - clock_fn()
        if remaining <= 0:
            return False, last_reason
        try:
            status, body = http_json(host, port, "health", timeout=min(5.0, max(0.5, remaining)))
            if status == 200 and body.get("status") == "ok":
                return True, "ok"
            if status == 503:
                last_reason = "Model loading (HTTP 503)"
            else:
                last_reason = f"Model health HTTP {status}"
        except (OSError, urllib.error.URLError, ValueError, http.client.HTTPException) as exc:
            last_reason = sanitized_error(exc)
        remaining = deadline - clock_fn()
        if remaining <= 0:
            return False, last_reason
        sleep_fn(min(delay, remaining))
        delay = min(max_delay_s, delay * 2.0)


def run_llama_probe(
    port: int = 19653,
    host: str = "127.0.0.1",
    health_wait_s: float = 180.0,
    inference_timeout_s: float = 120.0,
    max_tokens: int = 24,
    sleep_fn: Callable[[float], None] = time.sleep,
) -> dict[str, Any]:
    """Wait for llama-server readiness (handling 503), then verify real token generation."""
    if not 1 <= max_tokens <= 40:
        raise ValueError("max_tokens must be 1..=40")
    ok, reason = wait_for_llama_health(
        port=port,
        host=host,
        max_wait_s=health_wait_s,
        sleep_fn=sleep_fn,
    )
    if not ok:
        return {"model_error": reason}
    try:
        status, models = http_json(host, port, "v1/models", timeout=min(30.0, inference_timeout_s))
        if status != 200 or not models.get("data"):
            return {"model_error": f"Models endpoint HTTP {status}"}
        model_id = models["data"][0]["id"]
        t0 = time.monotonic()
        status, answer = http_json(
            host,
            port,
            "v1/chat/completions",
            {
                "model": model_id,
                "messages": [{"role": "user", "content": "Write one short sentence about Nairobi, Kenya."}],
                "max_tokens": max_tokens,
                "temperature": 0,
            },
            timeout=inference_timeout_s,
        )
        elapsed = time.monotonic() - t0
        if status != 200:
            return {"model_error": f"Completions HTTP {status}"}
        text = answer["choices"][0]["message"]["content"]
        usage = answer["usage"]
        tokens = usage.get("completion_tokens", 0)
        if not isinstance(text, str) or not text.strip() or not isinstance(tokens, int) or tokens < 1:
            return {"model_error": "No generated tokens"}
        return {
            "model": model_id,
            "text": text,
            "usage": usage,
            "seconds": round(elapsed, 4),
            "timings": answer.get("timings", {}),
        }
    except Exception as exc:
        return {"model_error": sanitized_error(exc)}


class AsyncModelMonitor:
    """Non-blocking model probe that never stalls enrollment and retains slow successes.

    Matches Build 12/13 invariants:
    - Never blocks compute.job verification or CE-Net app-grant enrollment.
    - Atomically merges verified token output into compute-result.json when ready.
    - Never overwrites an already-succeeded model result with a transient error.
    """

    def __init__(
        self,
        result_path: Path,
        port: int = 19653,
        host: str = "127.0.0.1",
        health_wait_s: float = 180.0,
        inference_timeout_s: float = 120.0,
        on_ready: Optional[Callable[[dict[str, Any]], None]] = None,
    ) -> None:
        self.result_path = result_path
        self.port = port
        self.host = host
        self.health_wait_s = health_wait_s
        self.inference_timeout_s = inference_timeout_s
        self.on_ready = on_ready
        self._lock = threading.Lock()
        self._latest: Optional[dict[str, Any]] = None
        self._thread: Optional[threading.Thread] = None

    def start(self, base_report: dict[str, Any], quick_wait_s: float = 4.0) -> dict[str, Any]:
        """Start background probe; wait at most quick_wait_s before returning immediately."""
        done = threading.Event()

        def worker() -> None:
            outcome = run_llama_probe(
                port=self.port,
                host=self.host,
                health_wait_s=self.health_wait_s,
                inference_timeout_s=self.inference_timeout_s,
            )
            with self._lock:
                # Retain prior successful model result rather than regressing on transient error.
                if "model_error" in outcome and self._latest and "model_error" not in self._latest:
                    done.set()
                    return
                self._latest = outcome
                merged = self._merge_into_file(base_report, outcome)
            done.set()
            if self.on_ready and "model_error" not in outcome:
                self.on_ready(merged)

        t = threading.Thread(target=worker, name="defab-model-probe", daemon=True)
        self._thread = t
        t.start()
        done.wait(quick_wait_s)
        with self._lock:
            if self._latest is not None:
                merged = dict(base_report)
                if "model_error" not in self._latest:
                    merged.pop("model_error", None)
                merged.update(self._latest)
                return merged
            pending = dict(base_report)
            pending["model_error"] = "Model warming up in background"
            atomic_write(self.result_path, json.dumps(pending, sort_keys=True).encode("utf-8"))
            return pending

    def _merge_into_file(self, base_report: dict[str, Any], outcome: dict[str, Any]) -> dict[str, Any]:
        current = dict(base_report)
        if self.result_path.is_file() and not self.result_path.is_symlink():
            try:
                disk = json.loads(self.result_path.read_bytes())
                if disk.get("boot") == base_report.get("boot"):
                    current = disk
            except (OSError, ValueError):
                pass
        if "model_error" not in outcome:
            current.pop("model_error", None)
        current.update(outcome)
        atomic_write(self.result_path, json.dumps(current, sort_keys=True).encode("utf-8"))
        return current

    def join(self, timeout: Optional[float] = None) -> None:
        if self._thread is not None:
            self._thread.join(timeout)


def probe_compute_job(
    run_cmd: Callable[..., bytes],
    ce_bin: str = "/usr/local/bin/ce",
    attempts: int = 3,
    job_timeout_s: int = 30,
    call_timeout_s: int = 45,
    sleep_fn: Callable[[float], None] = time.sleep,
) -> dict[str, Any]:
    """Wait for compute.job readiness on cold boot and verify bwrap+scope SHA-256 execution."""
    last_report: dict[str, Any] = {"ok": False, "error": "NotRun"}
    for attempt in range(1, attempts + 1):
        try:
            # First ensure ce-door has started compute.job cleanly.
            health_raw = run_cmd(
                ce_bin, "cell", "call", "compute.job", "HealthOp", "null",
                "--on", "127.0.0.1", "--timeout", "15", timeout=20,
            )
            health = json.loads(health_raw)
            if health.get("ok") is not True:
                last_report = {"ok": False, "error": "HealthNotOk", "attempt": attempt}
                if attempt < attempts:
                    sleep_fn(2.0 * attempt)
                continue

            nonce = secrets.token_hex(24)
            expected = hashlib.sha256(nonce.encode("ascii")).hexdigest()
            task = json.dumps({"cmd": f"printf {nonce} | sha256sum", "timeout_s": job_timeout_s})
            raw = run_cmd(
                ce_bin, "cell", "call", "compute.job", "Run", task,
                "--on", "127.0.0.1", "--timeout", str(call_timeout_s),
                timeout=call_timeout_s + 10,
            )
            job = json.loads(raw)
            stdout_parts = job.get("stdout", "").split()
            sandbox = job.get("sandbox")
            passed = (
                job.get("exit") == 0
                and job.get("timed_out") is False
                and sandbox == "bwrap+scope"
                and stdout_parts == [expected, "-"]
            )
            last_report = {
                "ok": passed,
                "exit": job.get("exit"),
                "timed_out": job.get("timed_out"),
                "ms": job.get("ms"),
                "sandbox": sandbox,
                "id": job.get("id"),
                "attempt": attempt,
            }
            if passed:
                return last_report
        except Exception as exc:
            last_report = {"ok": False, "error": sanitized_error(exc), "attempt": attempt}
        if attempt < attempts:
            sleep_fn(2.0 * attempt)
    return last_report


def verify_signed_clock_proof(
    proof: dict[str, Any],
    expected_nonce: str,
    office_pem_path: Path,
    rtt_seconds: float,
    openssl_bin: str = "/usr/bin/openssl",
) -> int:
    """Verify a Defab office/mesh signed clock proof against pinned office.pem."""
    if rtt_seconds > CLOCK_MAX_RTT_S or rtt_seconds < 0:
        raise ValueError("Delayed clock proof")
    if proof.get("nonce") not in (None, expected_nonce):
        raise ValueError("Mismatched clock nonce")
    seconds = proof.get("seconds")
    if type(seconds) is not int or not (CLOCK_MIN_EPOCH <= seconds < CLOCK_MAX_EPOCH):
        raise ValueError("Invalid timestamp")
    sig_b64 = proof.get("signature")
    if not isinstance(sig_b64, str) or not sig_b64:
        raise ValueError("Missing clock signature")
    signature = base64.b64decode(sig_b64, validate=True)
    pub = subprocess.run(
        [openssl_bin, "x509", "-in", str(office_pem_path), "-pubkey", "-noout"],
        capture_output=True,
        check=True,
        timeout=5,
    ).stdout.strip()
    message = f"defab-clock-v1:{expected_nonce}:{seconds}".encode("ascii")
    with tempfile.TemporaryDirectory() as tmp:
        key_p = Path(tmp) / "office.pub"
        sig_p = Path(tmp) / "clock.sig"
        key_p.write_bytes(pub + b"\n")
        sig_p.write_bytes(signature)
        subprocess.run(
            [openssl_bin, "dgst", "-sha256", "-verify", str(key_p), "-signature", str(sig_p)],
            input=message,
            capture_output=True,
            check=True,
            timeout=5,
        )
    return seconds


def fetch_clock_with_mesh_fallback(
    office_json_path: Path,
    office_pem_path: Path,
    mesh_requester: Optional[Callable[[str, str, bytes], bytes]] = None,
    openssl_bin: str = "/usr/bin/openssl",
    allow_loopback_for_test: bool = False,
) -> tuple[int, str]:
    """Try LAN office HTTP clock first; fall back to authenticated CE-Net mesh clock."""
    cfg = json.loads(office_json_path.read_text())
    receiver = cfg["receiver"]
    controller = cfg["controller"]
    if not re.fullmatch(r"[0-9a-f]{64}", controller):
        raise ValueError("Invalid controller node id")

    # 1. Local LAN office HTTP clock (:18639/clock/<nonce>)
    if not isinstance(receiver, str):
        host = None
        url_port = None
        url_scheme = ""
        url_path = ""
    else:
        try:
            url = urllib.parse.urlsplit(receiver)
            url_port = url.port
            url_scheme = url.scheme
            url_path = url.path
            host = ipaddress.IPv4Address(url.hostname)
        except (ValueError, TypeError, AttributeError):
            host = None
            url_port = None
            url_scheme = ""
            url_path = ""

    lan_host_ok = host is not None and (
        (host.is_private and not host.is_link_local and not host.is_loopback)
        or (allow_loopback_for_test and host.is_loopback)
    )
    lan_port_ok = url_port == 18639 or (allow_loopback_for_test and url_port is not None and url_port > 0)
    if url_scheme == "http" and lan_port_ok and url_path == "/defab" and lan_host_ok:
        assert host is not None
        nonce = secrets.token_hex(16)
        t0 = time.monotonic()
        conn = http.client.HTTPConnection(str(host), url_port, timeout=4)
        try:
            conn.request("GET", "/clock/" + nonce)
            resp = conn.getresponse()
            if resp.status == 200:
                raw = resp.read(4097)
                if len(raw) <= 4096:
                    proof = json.loads(raw)
                    secs = verify_signed_clock_proof(
                        proof, nonce, office_pem_path, time.monotonic() - t0, openssl_bin
                    )
                    return secs, "office-lan"
        except (OSError, ValueError, KeyError, http.client.HTTPException, subprocess.SubprocessError):
            pass
        finally:
            conn.close()

    # 2. Authenticated CE-Net mesh clock fallback (no host HTTP exposure, no key export)
    if mesh_requester is None:
        raise RuntimeError("Office LAN clock unavailable and no CE-Net mesh clock fallback provided")
    nonce = secrets.token_hex(16)
    req_bytes = json.dumps({"nonce": nonce}).encode("utf-8")
    t0 = time.monotonic()
    raw_reply = mesh_requester(controller, CLOCK_TOPIC, req_bytes)
    rtt = time.monotonic() - t0
    if len(raw_reply) > 4096:
        raise ValueError("Oversized mesh clock proof")
    proof = json.loads(raw_reply)
    secs = verify_signed_clock_proof(proof, nonce, office_pem_path, rtt, openssl_bin)
    return secs, "office-ce-mesh"
