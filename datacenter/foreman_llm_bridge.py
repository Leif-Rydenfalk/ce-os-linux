#!/usr/bin/env python3
"""Multi-Laptop Distributed Qwen4 / Local-LLM Cluster Gateway & Foreman UI Bridge (w28).

Exposes live cluster status, Kenyan technician diagnostics (EN/SW), and OpenAI-compatible
chat routing with automatic worker failover to Foreman UI (`foreman-ui-mesh-neon`).

Honesty & safety invariants:
- Never fabricates LLM completions: forwards `/v1/chat/completions` to real registered worker
  or local backends (`llama-server`, `mesh-llm`, `ollama`, or `ce-pod-node`) and explicitly
  reports `backend_kind` and `ring_probe_only` so UI never mistakes ring transport probes for
  real weight inference.
- Follows `mesh-llm/PLAN-30-LAPTOPS.md`: replicates small models (<= 4 GB) whole per laptop
  for offline resilience, and computes redundant N+1 pipeline stages for large MoE models.
- Optional fail-closed `ce-iam` auth for worker registration; loopback bind by default;
  thread-safe under `threading.RLock`; bounded request sizes; zero bare `assert`s.
"""

from __future__ import annotations

import argparse
import hashlib
import hmac
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import ipaddress
import json
import math
import os
from pathlib import Path
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import Any, Callable, Iterable, Optional

NO_PROXY = urllib.request.build_opener(urllib.request.ProxyHandler({}))
MAX_BODY_BYTES = 262144
MAX_WORKERS = 512
HEARTBEAT_TTL_S = 120.0
DEFAULT_BRIDGE_PORT = 18955
DEFAULT_ALLOWED_WORKER_PORTS: frozenset[int] = frozenset({8080, 8081, 8790, 11434, 19653})
ALLOWED_BACKEND_KINDS: frozenset[str] = frozenset(
    {"llama-server", "mesh-llm-gateway", "ollama", "ce-pod-node-ring"}
)
DEFAULT_ALLOWED_WORKER_NETS = (
    ipaddress.ip_network("127.0.0.0/8"),
    ipaddress.ip_network("::1/128"),
    ipaddress.ip_network("100.64.0.0/10"),  # Tailscale / CGNAT mesh
    ipaddress.ip_network("10.77.0.0/16"),   # CE-Net private mesh
)


def _reject_non_finite_json(token: str) -> Any:
    raise ValueError(f"Non-finite JSON constant not allowed: {token}")


def _loads_strict_json(raw: bytes | str) -> Any:
    text = raw.decode("utf-8") if isinstance(raw, (bytes, bytearray)) else raw
    return json.loads(text, parse_constant=_reject_non_finite_json)


def _dumps_strict_json(obj: Any, *, sort_keys: bool = False) -> str:
    return json.dumps(obj, sort_keys=sort_keys, allow_nan=False)


def _deny_register(_headers: dict[str, str], _body: dict[str, Any]) -> bool:
    return False


def make_bearer_register_authorizer(secret: str) -> Callable[[dict[str, str], dict[str, Any]], bool]:
    """Constant-time bearer token authorizer for /api/cluster/register."""
    expected = secret.strip()
    if not expected:
        return _deny_register

    def _auth(headers: dict[str, str], _body: dict[str, Any]) -> bool:
        norm = {k.lower(): v.strip() for k, v in headers.items()}
        auth_hdr = norm.get("authorization", "")
        token = ""
        if auth_hdr.lower().startswith("bearer "):
            token = auth_hdr[7:].strip()
        elif "x-ce-register-token" in norm:
            token = norm["x-ce-register-token"]
        return bool(token) and hmac.compare_digest(token, expected)

    return _auth


def make_ce_iam_register_authorizer(
    ce_iam_authorizer: Any,
    right: str = "llm.cluster:register",
) -> Callable[[dict[str, str], dict[str, Any]], bool]:
    """Adapter wrapping `economy-cell/ledger.py:CeIamAuthorizer` for fail-closed worker registration."""

    def _auth(headers: dict[str, str], ctx: dict[str, Any]) -> bool:
        norm = {k.lower(): v.strip() for k, v in headers.items()}
        token = norm.get("x-ce-token", "").lower()
        requester = norm.get("x-ce-requester", "").lower()
        pop_msg = norm.get("x-ce-pop-msg", "").lower()
        pop_sig = norm.get("x-ce-pop-sig", "").lower()
        if not (token and requester and pop_msg and pop_sig):
            return False
        raw_body = ctx.get("_raw_body")
        if not isinstance(raw_body, (bytes, bytearray)):
            raw_body = _dumps_strict_json(
                {k: v for k, v in ctx.items() if not str(k).startswith("_")}
            ).encode("utf-8")
        pop = {
            "pop_msg": pop_msg,
            "pop_sig": pop_sig,
            "method": str(ctx.get("_method", "POST")),
            "path": str(ctx.get("_path", "/api/cluster/register")),
            "body_sha256": hashlib.sha256(bytes(raw_body)).hexdigest(),
        }
        try:
            return bool(
                ce_iam_authorizer.authorize_request(
                    token=token,
                    requester_node_id=requester,
                    action=right,
                    pop=pop,
                    require_pop=True,
                )
            )
        except Exception:
            return False

    return _auth


def validate_worker_base_url(
    raw_url: str,
    *,
    backend_kind: str,
    allowed_ports: Optional[Iterable[int]] = None,
    allowed_hosts: Optional[Iterable[str]] = None,
) -> tuple[str, int]:
    """Strictly validate and canonicalize a worker base_url (anti-SSRF & anti-ring-probe spoofing)."""
    if not isinstance(raw_url, str):
        raise ValueError("base_url must be a string")
    cleaned = raw_url.strip()
    if not cleaned or any(ch.isspace() or ord(ch) < 32 for ch in cleaned):
        raise ValueError("base_url contains whitespace or control characters")
    parsed = urllib.parse.urlsplit(cleaned)
    if parsed.scheme not in ("http", "https"):
        raise ValueError("base_url scheme must be http or https")
    if parsed.username is not None or parsed.password is not None:
        raise ValueError("base_url must not contain credentials")
    if parsed.path not in ("", "/") or parsed.query or parsed.fragment:
        raise ValueError("base_url must have empty path, query, and fragment")
    hostname = parsed.hostname
    if not hostname:
        raise ValueError("base_url missing hostname")
    try:
        port = parsed.port
    except ValueError as exc:
        raise ValueError(f"Invalid port in base_url: {exc}") from exc
    if port is None:
        port = 443 if parsed.scheme == "https" else 80
    if not (1 <= port <= 65535):
        raise ValueError("base_url port out of range")

    port_allowlist = frozenset(allowed_ports) if allowed_ports is not None else DEFAULT_ALLOWED_WORKER_PORTS
    if port not in port_allowlist:
        raise ValueError(f"Worker port {port} is not in allowlisted worker ports")

    # Host allowlist check: reject cloud metadata / link-local / unspecified / arbitrary public hosts
    host_lower = hostname.lower()
    explicit_hosts = {h.strip().lower() for h in (allowed_hosts or ())}
    host_allowed = host_lower in explicit_hosts
    if not host_allowed:
        if host_lower == "localhost":
            host_allowed = True
        else:
            try:
                ip_obj = ipaddress.ip_address(host_lower)
            except ValueError as exc:
                raise ValueError(f"Unallowlisted worker hostname: {hostname}") from exc
            if (
                ip_obj.is_link_local
                or ip_obj.is_multicast
                or ip_obj.is_unspecified
                or str(ip_obj) == "100.100.100.200"
            ):
                raise ValueError(f"Disallowed IP address for worker: {hostname}")
            host_allowed = any(ip_obj in net for net in DEFAULT_ALLOWED_WORKER_NETS)
    if not host_allowed:
        raise ValueError(f"Worker host {hostname} is outside allowlisted loopback/mesh networks")

    # Prevent ring_probe_only spoofing: port 8081 is reserved for ce-pod-node-ring
    if port == 8081 and backend_kind != "ce-pod-node-ring":
        raise ValueError("Port 8081 is reserved for ce-pod-node-ring and cannot claim another backend_kind")

    host_fmt = f"[{host_lower}]" if ":" in host_lower else host_lower
    canonical = f"{parsed.scheme}://{host_fmt}:{port}"
    return canonical, port

QWEN_FLEET_CATALOG: list[dict[str, Any]] = [
    {
        "id": "smollm2-1.7b-q4",
        "name": "SmolLM2-1.7B Q4_0 (Whole-Copy Per Laptop)",
        "mode": "whole-copy-replicated",
        "ram_gb_per_copy": 1.4,
        "min_laptops": 1,
        "notes": "Fits 4GB laptops offline; zero cross-laptop failure domain.",
    },
    {
        "id": "qwen4-4b-q4",
        "name": "Qwen4-4B / Qwen2.5-Coder-7B Q4_K_M (Whole-Copy Per 8GB Laptop)",
        "mode": "whole-copy-replicated",
        "ram_gb_per_copy": 4.8,
        "min_laptops": 1,
        "notes": "High-quality coding + Swahili/English local assistant replicated per 8GB+ laptop.",
    },
    {
        "id": "qwen4-30b-a3b-q4",
        "name": "Qwen4 / Qwen3-30B-A3B MoE (3B active, Pipeline/Replicated)",
        "mode": "pipeline-parallel-redundant",
        "ram_gb_total": 22.0,
        "stages": 3,
        "min_laptops": 4,
        "notes": "Fast CPU MoE across 4+ 8GB laptops with N+1 stage failover.",
    },
    {
        "id": "qwen4-235b-a22b-q4",
        "name": "Qwen4 / Qwen3-235B-A22B MoE (22B active, 24+ Laptop Ring)",
        "mode": "pipeline-parallel-redundant",
        "ram_gb_total": 164.0,
        "stages": 12,
        "min_laptops": 24,
        "notes": "Frontier reasoning & engineering across 24-50 refurbished 16GB laptops.",
    },
]


def _http_json(
    url: str,
    payload: Optional[dict[str, Any]] = None,
    timeout: float = 10.0,
) -> tuple[int, Any, float]:
    t0 = time.monotonic()
    data = None if payload is None else _dumps_strict_json(payload).encode("utf-8")
    headers = {"Content-Type": "application/json"} if data is not None else {}
    req = urllib.request.Request(url, data=data, headers=headers, method=("POST" if data is not None else "GET"))
    try:
        with NO_PROXY.open(req, timeout=timeout) as resp:
            raw = resp.read(2**20 + 1)
            ms = round((time.monotonic() - t0) * 1000.0, 2)
            return resp.status, _loads_strict_json(raw), ms
    except urllib.error.HTTPError as err:
        raw = err.read(8192)
        ms = round((time.monotonic() - t0) * 1000.0, 2)
        try:
            body = _loads_strict_json(raw) if raw else {}
        except ValueError:
            body = {"raw": raw.decode("utf-8", errors="replace")}
        return err.code, body, ms


def plan_qwen4_fleet(workers: list[dict[str, Any]]) -> dict[str, Any]:
    """Compute honest local/distributed Qwen4 deployment plan for current healthy laptops."""
    healthy = [w for w in workers if w.get("healthy")]
    count = len(healthy)

    def _safe_ram(w: dict[str, Any]) -> float:
        val = float(w.get("ram_gb", 0.0))
        return val if math.isfinite(val) and val > 0 else 0.0

    total_ram_gb = round(sum(_safe_ram(w) for w in healthy), 2)
    total_cores = sum(max(0, int(w.get("cores", 0))) for w in healthy)
    min_ram_gb = round(min((_safe_ram(w) for w in healthy), default=0.0), 2)

    recommended = QWEN_FLEET_CATALOG[0]
    for entry in reversed(QWEN_FLEET_CATALOG):
        if count >= entry["min_laptops"]:
            if entry["mode"] == "whole-copy-replicated":
                if min_ram_gb >= entry["ram_gb_per_copy"]:
                    recommended = entry
                    break
            else:
                if total_ram_gb >= entry["ram_gb_total"] * 1.25:
                    recommended = entry
                    break

    stages_plan: list[dict[str, Any]] = []
    if recommended["mode"] == "pipeline-parallel-redundant" and count > 0:
        n_stages = min(int(recommended["stages"]), count)
        for s in range(n_stages):
            assigned = [healthy[i]["node_id"] for i in range(count) if i % n_stages == s]
            stages_plan.append({"stage": s, "workers": assigned, "redundant": len(assigned) >= 2})
    else:
        stages_plan = [{"stage": 0, "mode": "whole-copy", "workers": [w["node_id"] for w in healthy]}]

    return {
        "healthy_laptops": count,
        "total_ram_gb": total_ram_gb,
        "total_cores": total_cores,
        "min_laptop_ram_gb": min_ram_gb,
        "recommended_model": recommended,
        "stages": stages_plan,
        "kenya_technician_summary": {
            "en": (
                f"{count} healthy laptop(s), {total_ram_gb:.1f} GB RAM, {total_cores} CPU threads. "
                f"Recommended: {recommended['name']}."
            ),
            "sw": (
                f"Kompyuta {count} ziko tayari, RAM {total_ram_gb:.1f} GB, nyuzi {total_cores}. "
                f"Modeli inayopendekezwa: {recommended['name']}."
            ),
        },
    }


def probe_local_backends(
    candidates: Optional[list[tuple[str, str, str]]] = None,
) -> list[dict[str, Any]]:
    """Probe live loopback inference services honestly reporting backend_kind."""
    targets = (
        candidates
        if candidates is not None
        else [
            ("local-llama-server", "llama-server", "http://127.0.0.1:19653"),
            ("local-mesh-llm", "mesh-llm-gateway", "http://127.0.0.1:8790"),
            ("local-ce-pod-node", "ce-pod-node-ring", "http://127.0.0.1:8081"),
        ]
    )
    found: list[dict[str, Any]] = []
    for name, kind, base_url in targets:
        try:
            st, body, ms = _http_json(f"{base_url}/v1/models", timeout=2.0)
            if st == 200 and isinstance(body, dict) and isinstance(body.get("data"), list):
                models = [str(m.get("id")) for m in body["data"] if isinstance(m, dict) and m.get("id")]
                found.append(
                    {
                        "node_id": name,
                        "backend_kind": kind,
                        "base_url": base_url,
                        "models": models,
                        "healthy": True,
                        "latency_ms": ms,
                        "ring_probe_only": kind == "ce-pod-node-ring",
                    }
                )
        except (OSError, ValueError, urllib.error.URLError):
            continue
    return found


class ClusterLLMState:
    """Thread-safe, fail-closed multi-laptop LLM registry with automatic failover routing."""

    def __init__(
        self,
        local_probe_candidates: Optional[list[tuple[str, str, str]]] = None,
        register_authorizer: Optional[Callable[..., bool]] = None,
        register_secret: Optional[str] = None,
        allowed_worker_ports: Optional[Iterable[int]] = None,
        allowed_worker_hosts: Optional[Iterable[str]] = None,
    ) -> None:
        self._lock = threading.RLock()
        self._workers: dict[str, dict[str, Any]] = {}
        self._rr_index = 0
        self._local_candidates = local_probe_candidates
        if register_authorizer is not None:
            self._register_authorizer: Callable[..., bool] = register_authorizer
        elif register_secret is not None and register_secret.strip():
            self._register_authorizer = make_bearer_register_authorizer(register_secret)
        else:
            # Fail-closed by default: never allow unauthenticated open worker registration!
            self._register_authorizer = _deny_register
        self._allowed_worker_ports = (
            frozenset(allowed_worker_ports) if allowed_worker_ports is not None else DEFAULT_ALLOWED_WORKER_PORTS
        )
        self._allowed_worker_hosts = (
            frozenset(h.strip().lower() for h in allowed_worker_hosts) if allowed_worker_hosts is not None else None
        )
        self._requests_served = 0
        self._failovers = 0

    def _authorize_registration(self, headers: dict[str, str], payload: dict[str, Any]) -> bool:
        try:
            return bool(self._register_authorizer(headers, payload))
        except TypeError:
            # Backward-compatible support for 1-arg authorizer(headers)
            return bool(self._register_authorizer(headers))

    def register_worker(
        self,
        payload: dict[str, Any],
        headers: Optional[dict[str, str]] = None,
        *,
        raw_body: Optional[bytes] = None,
        request_path: str = "/api/cluster/register",
    ) -> dict[str, Any]:
        auth_ctx = dict(payload)
        if raw_body is not None:
            auth_ctx["_raw_body"] = raw_body
        auth_ctx["_method"] = "POST"
        auth_ctx["_path"] = request_path
        if not self._authorize_registration(headers or {}, auth_ctx):
            raise PermissionError("Unauthorized worker registration")
        node_id_raw = payload.get("node_id", "")
        if not isinstance(node_id_raw, str):
            raise ValueError("node_id must be a string")
        node_id = node_id_raw.strip()
        if not node_id or len(node_id) > 128 or any(ch.isspace() or ord(ch) < 32 for ch in node_id):
            raise ValueError("Invalid node_id")

        backend_kind_raw = payload.get("backend_kind", "llama-server")
        if not isinstance(backend_kind_raw, str) or backend_kind_raw not in ALLOWED_BACKEND_KINDS:
            raise ValueError(f"Unsupported backend_kind: {backend_kind_raw!r}")
        backend_kind = backend_kind_raw

        canonical_url, port = validate_worker_base_url(
            payload.get("base_url", ""),
            backend_kind=backend_kind,
            allowed_ports=self._allowed_worker_ports,
            allowed_hosts=self._allowed_worker_hosts,
        )

        # Refuse ring_probe_only spoofing
        is_ring_probe = backend_kind == "ce-pod-node-ring" or port == 8081
        if is_ring_probe and payload.get("ring_probe_only") is False:
            raise ValueError("Cannot override ring_probe_only=false for ce-pod-node-ring / port 8081")

        ram_raw = payload.get("ram_gb", 8.0)
        cores_raw = payload.get("cores", 4)
        if isinstance(ram_raw, bool) or not isinstance(ram_raw, (int, float)):
            raise ValueError("ram_gb must be a finite positive number")
        ram_gb = float(ram_raw)
        if not math.isfinite(ram_gb) or ram_gb <= 0.0 or ram_gb > 16384.0:
            raise ValueError("ram_gb must be finite and in (0, 16384]")
        if isinstance(cores_raw, bool) or not isinstance(cores_raw, int):
            raise ValueError("cores must be a positive integer")
        cores = int(cores_raw)
        if cores <= 0 or cores > 4096:
            raise ValueError("cores must be in [1, 4096]")

        models = payload.get("models") if "models" in payload else ["qwen4-4b-q4"]
        if (
            not isinstance(models, list)
            or not models
            or len(models) > 64
            or not all(isinstance(m, str) and m.strip() and len(m) <= 128 for m in models)
        ):
            raise ValueError("models must be a non-empty list of valid model ID strings")

        with self._lock:
            if node_id not in self._workers and len(self._workers) >= MAX_WORKERS:
                raise ValueError("Worker registry full")
            row = {
                "node_id": node_id,
                "base_url": canonical_url,
                "ram_gb": ram_gb,
                "cores": cores,
                "models": [m.strip() for m in models],
                "backend_kind": backend_kind,
                "ring_probe_only": is_ring_probe,
                "last_seen": time.time(),
                "healthy": True,
                "consecutive_errors": 0,
            }
            self._workers[node_id] = row
            return dict(row)

    def _active_workers_locked(self) -> list[dict[str, Any]]:
        now = time.time()
        out: list[dict[str, Any]] = []
        for row in self._workers.values():
            alive = (now - row["last_seen"]) <= HEARTBEAT_TTL_S and row["consecutive_errors"] < 3
            row["healthy"] = alive
            out.append(dict(row))
        return out

    def snapshot(self) -> dict[str, Any]:
        with self._lock:
            workers = self._active_workers_locked()
            served = self._requests_served
            failovers = self._failovers
        local_backends = probe_local_backends(self._local_candidates)
        all_nodes = workers + [
            {**b, "ram_gb": 8.0, "cores": 4}
            for b in local_backends
            if b["node_id"] not in {w["node_id"] for w in workers}
        ]
        plan = plan_qwen4_fleet(all_nodes)
        all_models: dict[str, dict[str, Any]] = {}
        for n in all_nodes:
            if not n.get("healthy"):
                continue
            for m in n.get("models", []):
                all_models.setdefault(
                    m,
                    {
                        "id": m,
                        "object": "model",
                        "owned_by": n["backend_kind"],
                        "ring_probe_only": bool(n.get("ring_probe_only")),
                        "serving_nodes": [],
                    },
                )["serving_nodes"].append(n["node_id"])
        return {
            "ok": True,
            "service": "defab-foreman-llm-bridge",
            "timestamp": int(time.time()),
            "registered_workers": workers,
            "live_local_backends": local_backends,
            "models": list(all_models.values()),
            "placement_plan": plan,
            "metrics": {"requests_served": served, "failovers": failovers},
        }

    def route_chat(self, body: dict[str, Any], timeout: float = 30.0) -> tuple[int, dict[str, Any], str]:
        """Forward OpenAI-compatible chat request with automatic failover across healthy workers."""
        if not isinstance(body, dict) or not isinstance(body.get("messages"), list) or not body["messages"]:
            return 400, {"error": "messages must be a non-empty list"}, "none"

        with self._lock:
            candidates = [w for w in self._active_workers_locked() if w["healthy"]]
            if candidates:
                start = self._rr_index % len(candidates)
                self._rr_index += 1
                ordered = candidates[start:] + candidates[:start]
            else:
                ordered = []

        if not ordered:
            ordered = probe_local_backends(self._local_candidates)
        if not ordered:
            return 503, {"error": "No healthy LLM worker or local backend available"}, "none"

        req_model = body.get("model")
        # Prefer workers advertising the requested model first, then remaining healthy workers
        if isinstance(req_model, str) and req_model:
            preferred = [w for w in ordered if req_model in w.get("models", [])]
            others = [w for w in ordered if w not in preferred]
            ordered = preferred + others

        attempts = 0
        last_err = "unknown"
        for worker in ordered:
            attempts += 1
            nid = worker["node_id"]
            try:
                st, resp, ms = _http_json(f"{worker['base_url']}/v1/chat/completions", payload=body, timeout=timeout)
                if st == 200 and isinstance(resp, dict):
                    with self._lock:
                        self._requests_served += 1
                        if attempts > 1:
                            self._failovers += 1
                        if nid in self._workers:
                            self._workers[nid]["consecutive_errors"] = 0
                            self._workers[nid]["last_seen"] = time.time()
                    resp = dict(resp)
                    resp["defab_routing"] = {
                        "served_by": nid,
                        "backend_kind": worker["backend_kind"],
                        "ring_probe_only": bool(worker.get("ring_probe_only")),
                        "latency_ms": ms,
                        "attempts": attempts,
                        "failover_used": attempts > 1,
                    }
                    return 200, resp, nid
                last_err = f"{nid}: HTTP {st}"
            except (OSError, ValueError, urllib.error.URLError) as exc:
                last_err = f"{nid}: {type(exc).__name__}"
            with self._lock:
                if nid in self._workers:
                    self._workers[nid]["consecutive_errors"] += 1

        return 503, {"error": f"All LLM workers failed ({attempts} tried): {last_err}"}, "none"


def make_handler(
    state: ClusterLLMState,
    allowed_origins: Optional[Iterable[str]] = None,
):
    origin_allowlist = frozenset(
        o.strip().rstrip("/") for o in (allowed_origins or ()) if isinstance(o, str) and o.strip() and o.strip() != "*"
    )

    class BridgeHandler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def _is_origin_allowed(self, origin: str) -> bool:
            norm = origin.strip().rstrip("/")
            if norm in origin_allowlist:
                return True
            host = (self.headers.get("Host") or "").strip()
            if host and norm in (f"http://{host}", f"https://{host}"):
                return True
            return False

        def _send(self, code: int, body: dict[str, Any], extra_headers: Optional[dict[str, str]] = None) -> None:
            raw = _dumps_strict_json(body, sort_keys=True).encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Vary", "Origin")
            origin = (self.headers.get("Origin") or "").strip()
            if origin and self._is_origin_allowed(origin):
                self.send_header("Access-Control-Allow-Origin", origin)
                self.send_header(
                    "Access-Control-Allow-Headers",
                    "Content-Type, Authorization, X-CE-Token, X-CE-Requester, X-CE-Pop-Msg, X-CE-Pop-Sig, X-CE-Register-Token",
                )
                self.send_header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
            for k, v in (extra_headers or {}).items():
                self.send_header(k, v)
            self.end_headers()
            self.wfile.write(raw)

        def do_OPTIONS(self) -> None:
            origin = (self.headers.get("Origin") or "").strip()
            if origin and not self._is_origin_allowed(origin):
                self._send(403, {"error": "OriginNotAllowed"})
                return
            self._send(200, {"ok": True})

        def do_GET(self) -> None:
            path = urllib.parse.urlsplit(self.path).path
            if path == "/health":
                snap = state.snapshot()
                self._send(
                    200,
                    {
                        "ok": True,
                        "service": snap["service"],
                        "healthy_laptops": snap["placement_plan"]["healthy_laptops"],
                        "live_local_backends": len(snap["live_local_backends"]),
                    },
                )
                return
            if path == "/api/cluster/status":
                self._send(200, state.snapshot())
                return
            if path == "/v1/models":
                snap = state.snapshot()
                self._send(200, {"object": "list", "data": snap["models"]})
                return
            self._send(404, {"error": "NotFound"})

        def do_POST(self) -> None:
            origin = (self.headers.get("Origin") or "").strip()
            if origin and not self._is_origin_allowed(origin):
                self._send(403, {"error": "OriginNotAllowed"})
                return
            path = urllib.parse.urlsplit(self.path).path
            try:
                length = int(self.headers.get("Content-Length", "0"))
            except ValueError:
                self._send(400, {"error": "InvalidContentLength"})
                return
            if length < 0 or length > MAX_BODY_BYTES:
                self._send(413, {"error": "PayloadTooLarge"})
                return
            raw = self.rfile.read(length)
            try:
                body = _loads_strict_json(raw) if raw else {}
            except ValueError:
                self._send(400, {"error": "InvalidJSON"})
                return
            if not isinstance(body, dict):
                self._send(400, {"error": "Body must be a JSON object"})
                return
            if path == "/api/cluster/register":
                try:
                    row = state.register_worker(
                        body,
                        headers=dict(self.headers.items()),
                        raw_body=raw,
                        request_path=self.path,
                    )
                    self._send(200, {"ok": True, "worker": row})
                except PermissionError as exc:
                    self._send(403, {"error": str(exc)})
                except (ValueError, TypeError) as exc:
                    self._send(400, {"error": str(exc)})
                return
            if path == "/v1/chat/completions":
                code, resp, served_by = state.route_chat(body)
                self._send(code, resp, extra_headers={"X-Defab-Backend": served_by})
                return
            self._send(404, {"error": "NotFound"})

    return BridgeHandler


def start_bridge(
    host: str = "127.0.0.1",
    port: int = DEFAULT_BRIDGE_PORT,
    local_probe_candidates: Optional[list[tuple[str, str, str]]] = None,
    register_authorizer: Optional[Callable[..., bool]] = None,
    register_secret: Optional[str] = None,
    allowed_origins: Optional[Iterable[str]] = None,
    allowed_worker_ports: Optional[Iterable[int]] = None,
    allowed_worker_hosts: Optional[Iterable[str]] = None,
) -> tuple[ThreadingHTTPServer, ClusterLLMState]:
    state = ClusterLLMState(
        local_probe_candidates=local_probe_candidates,
        register_authorizer=register_authorizer,
        register_secret=register_secret,
        allowed_worker_ports=allowed_worker_ports,
        allowed_worker_hosts=allowed_worker_hosts,
    )
    srv = ThreadingHTTPServer((host, port), make_handler(state, allowed_origins=allowed_origins))
    return srv, state


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="Defab Multi-Laptop Qwen4 / Local-LLM Foreman Bridge")
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument(
        "--port",
        type=int,
        default=int(os.environ.get("CE_LLM_BRIDGE_PORT", str(DEFAULT_BRIDGE_PORT))),
    )
    parser.add_argument(
        "--register-secret",
        default=os.environ.get("CE_LLM_BRIDGE_REGISTER_SECRET", ""),
        help="Shared secret for Bearer/X-CE-Register-Token auth on /api/cluster/register (fail-closed if unset)",
    )
    parser.add_argument(
        "--allowed-origins",
        default=os.environ.get("CE_LLM_BRIDGE_ALLOWED_ORIGINS", ""),
        help="Comma-separated explicit CORS origins (never '*'; same-origin only if unset)",
    )
    args = parser.parse_args(argv)
    origins = [o.strip() for o in args.allowed_origins.split(",") if o.strip()]
    srv, _ = start_bridge(
        host=args.host,
        port=args.port,
        register_secret=args.register_secret or None,
        allowed_origins=origins,
    )
    print(
        _dumps_strict_json(
            {
                "event": "listening",
                "service": "defab-foreman-llm-bridge",
                "url": f"http://{args.host}:{srv.server_address[1]}",
                "registration_auth": "bearer-secret" if bool(args.register_secret.strip()) else "fail-closed-deny",
                "allowed_origins": origins,
            }
        ),
        flush=True,
    )
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        srv.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
