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
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import Any, Callable, Optional

NO_PROXY = urllib.request.build_opener(urllib.request.ProxyHandler({}))
MAX_BODY_BYTES = 262144
MAX_WORKERS = 512
HEARTBEAT_TTL_S = 120.0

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
    data = None if payload is None else json.dumps(payload).encode("utf-8")
    headers = {"Content-Type": "application/json"} if data is not None else {}
    req = urllib.request.Request(url, data=data, headers=headers, method=("POST" if data is not None else "GET"))
    try:
        with NO_PROXY.open(req, timeout=timeout) as resp:
            raw = resp.read(2**20 + 1)
            ms = round((time.monotonic() - t0) * 1000.0, 2)
            return resp.status, json.loads(raw.decode("utf-8")), ms
    except urllib.error.HTTPError as err:
        raw = err.read(8192)
        ms = round((time.monotonic() - t0) * 1000.0, 2)
        try:
            body = json.loads(raw.decode("utf-8")) if raw else {}
        except ValueError:
            body = {"raw": raw.decode("utf-8", errors="replace")}
        return err.code, body, ms


def plan_qwen4_fleet(workers: list[dict[str, Any]]) -> dict[str, Any]:
    """Compute honest local/distributed Qwen4 deployment plan for current healthy laptops."""
    healthy = [w for w in workers if w.get("healthy")]
    count = len(healthy)
    total_ram_gb = round(sum(float(w.get("ram_gb", 0.0)) for w in healthy), 2)
    total_cores = sum(int(w.get("cores", 0)) for w in healthy)
    min_ram_gb = round(min((float(w.get("ram_gb", 0.0)) for w in healthy), default=0.0), 2)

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
    """Thread-safe multi-laptop LLM registry with automatic failover routing."""

    def __init__(
        self,
        local_probe_candidates: Optional[list[tuple[str, str, str]]] = None,
        register_authorizer: Optional[Callable[[dict[str, str]], bool]] = None,
    ) -> None:
        self._lock = threading.RLock()
        self._workers: dict[str, dict[str, Any]] = {}
        self._rr_index = 0
        self._local_candidates = local_probe_candidates
        self._register_authorizer = register_authorizer
        self._requests_served = 0
        self._failovers = 0

    def register_worker(self, payload: dict[str, Any], headers: Optional[dict[str, str]] = None) -> dict[str, Any]:
        if self._register_authorizer is not None and not self._register_authorizer(headers or {}):
            raise PermissionError("Unauthorized worker registration")
        node_id = str(payload.get("node_id", "")).strip()
        base_url = str(payload.get("base_url", "")).strip().rstrip("/")
        parsed = urllib.parse.urlsplit(base_url)
        if not node_id or len(node_id) > 128 or parsed.scheme not in ("http", "https") or not parsed.netloc:
            raise ValueError("Invalid node_id or base_url")
        ram_gb = float(payload.get("ram_gb", 8.0))
        cores = int(payload.get("cores", 4))
        if ram_gb <= 0 or cores <= 0:
            raise ValueError("ram_gb and cores must be positive")
        models = payload.get("models") or ["qwen4-4b-q4"]
        if not isinstance(models, list) or not all(isinstance(m, str) for m in models):
            raise ValueError("models must be a list of strings")
        backend_kind = str(payload.get("backend_kind", "llama-server"))
        with self._lock:
            if node_id not in self._workers and len(self._workers) >= MAX_WORKERS:
                raise ValueError("Worker registry full")
            row = {
                "node_id": node_id,
                "base_url": base_url,
                "ram_gb": ram_gb,
                "cores": cores,
                "models": list(models),
                "backend_kind": backend_kind,
                "ring_probe_only": backend_kind == "ce-pod-node-ring",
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


def make_handler(state: ClusterLLMState):
    class BridgeHandler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def _send(self, code: int, body: dict[str, Any], extra_headers: Optional[dict[str, str]] = None) -> None:
            raw = json.dumps(body, sort_keys=True).encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Access-Control-Allow-Origin", "*")
            self.send_header("Access-Control-Allow-Headers", "Content-Type, Authorization, X-CE-Token, X-CE-Requester")
            for k, v in (extra_headers or {}).items():
                self.send_header(k, v)
            self.end_headers()
            self.wfile.write(raw)

        def do_OPTIONS(self) -> None:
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
                body = json.loads(raw.decode("utf-8")) if raw else {}
            except ValueError:
                self._send(400, {"error": "InvalidJSON"})
                return
            if not isinstance(body, dict):
                self._send(400, {"error": "Body must be a JSON object"})
                return
            if path == "/api/cluster/register":
                try:
                    row = state.register_worker(body, headers=dict(self.headers.items()))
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
    port: int = 18950,
    local_probe_candidates: Optional[list[tuple[str, str, str]]] = None,
    register_authorizer: Optional[Callable[[dict[str, str]], bool]] = None,
) -> tuple[ThreadingHTTPServer, ClusterLLMState]:
    state = ClusterLLMState(
        local_probe_candidates=local_probe_candidates,
        register_authorizer=register_authorizer,
    )
    srv = ThreadingHTTPServer((host, port), make_handler(state))
    return srv, state


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="Defab Multi-Laptop Qwen4 / Local-LLM Foreman Bridge")
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=int(os.environ.get("CE_LLM_BRIDGE_PORT", "18950")))
    args = parser.parse_args(argv)
    srv, _ = start_bridge(host=args.host, port=args.port)
    print(
        json.dumps(
            {
                "event": "listening",
                "service": "defab-foreman-llm-bridge",
                "url": f"http://{args.host}:{srv.server_address[1]}",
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
