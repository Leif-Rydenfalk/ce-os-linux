#!/usr/bin/env python3
"""[neon] 1:1 Rust (`ce-datacenter-cell`) vs Python (`datacenter/{foreman_llm_bridge,cluster_llm}.py`)
differential parity & benchmark suite.
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time
import unittest

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "datacenter"))

import cluster_llm as py_cluster  # noqa: E402
import foreman_llm_bridge as py_bridge  # noqa: E402


def _find_rust_bin() -> str:
    env = os.environ.get("CE_DATACENTER_CELL_BIN")
    if env and Path(env).is_file():
        return env
    local_rel = ROOT / "datacenter" / "target" / "release" / "ce-datacenter-cell"
    if local_rel.is_file():
        return str(local_rel)
    installed = Path.home() / ".local" / "bin" / "ce-datacenter-cell"
    if installed.is_file():
        return str(installed)
    found = shutil.which("ce-datacenter-cell")
    if found:
        return found
    raise FileNotFoundError("ce-datacenter-cell binary not found; build datacenter/Cargo.toml first")


class _RustRpcClient:
    def __init__(self, bin_path: str) -> None:
        self.proc = subprocess.Popen(
            [bin_path, "rpc"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

    def call(self, payload: dict) -> dict:
        assert self.proc.stdin is not None and self.proc.stdout is not None
        self.proc.stdin.write(json.dumps(payload) + "\n")
        self.proc.stdin.flush()
        line = self.proc.stdout.readline()
        if not line:
            err = self.proc.stderr.read() if self.proc.stderr else ""
            raise RuntimeError(f"ce-datacenter-cell rpc exited: {err}")
        return json.loads(line)

    def close(self) -> None:
        if self.proc.stdin:
            self.proc.stdin.close()
        self.proc.wait(timeout=5)


class TestDatacenterRustParity(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.rpc = _RustRpcClient(_find_rust_bin())

    @classmethod
    def tearDownClass(cls) -> None:
        cls.rpc.close()

    def test_validate_worker_url_1to1_parity(self) -> None:
        cases = [
            ("http://127.0.0.1:8080", "llama-server"),
            ("http://127.0.0.1:8081", "ce-pod-node-ring"),
            ("http://127.0.0.1:8081", "llama-server"),  # spoof blocked
            ("http://10.77.5.12:19653", "llama-server"),
            ("http://100.100.2.9:8790", "mesh-llm-gateway"),
            ("http://[::1]:11434", "ollama"),
            ("http://169.254.169.254:8080", "llama-server"),  # cloud metadata SSRF
            ("http://8.8.8.8:8080", "llama-server"),  # public IP
            ("http://user:pass@127.0.0.1:8080", "llama-server"),
            ("http://127.0.0.1:8080/v1/chat", "llama-server"),
            ("http://127.0.0.1:9999", "llama-server"),
            ("ftp://127.0.0.1:8080", "llama-server"),
            ("http://127.0.0.1:8080?x=1", "llama-server"),
            ("http://0.0.0.0:8080", "llama-server"),
        ]
        for url, kind in cases:
            try:
                py_canon, py_port = py_bridge.validate_worker_base_url(url, backend_kind=kind)
                py_ok = True
            except ValueError:
                py_canon, py_port = None, None
                py_ok = False
            rs = self.rpc.call({"op": "validate_worker_url", "url": url, "backend_kind": kind})
            self.assertEqual(rs["ok"], py_ok, f"Parity mismatch for {url} ({kind}): rs={rs}")
            if py_ok:
                self.assertEqual(rs["canonical"], py_canon)
                self.assertEqual(rs["port"], py_port)

    def test_plan_qwen4_fleet_1to1_parity(self) -> None:
        for n, ram in [(0, 8.0), (1, 4.0), (1, 8.0), (4, 8.0), (24, 16.0), (50, 16.0)]:
            workers = [
                {"node_id": f"lap-{i}", "ram_gb": ram, "cores": 8, "healthy": True}
                for i in range(n)
            ]
            py_plan = py_bridge.plan_qwen4_fleet(workers)
            rs = self.rpc.call({"op": "plan_qwen4_fleet", "workers": workers})
            self.assertTrue(rs["ok"], rs)
            self.assertEqual(rs["plan"], py_plan, f"Fleet plan mismatch for n={n}, ram={ram}")

    def test_plan_datacenter_1to1_parity(self) -> None:
        for n, ram, cores in [(1, 8.0, 4), (4, 8.0, 4), (24, 16.0, 8), (100, 16.0, 8), (500, 16.0, 8)]:
            py_p = py_cluster.plan_datacenter(n, ram, cores)
            rs = self.rpc.call({
                "op": "plan_datacenter",
                "laptop_count": n,
                "ram_per_laptop_gb": ram,
                "cores_per_laptop": cores,
            })
            self.assertTrue(rs["ok"], rs)
            rp = rs["plan"]
            for k in (
                "laptop_count",
                "total_ram_gb",
                "usable_ram_gb",
                "total_cpu_cores",
                "estimated_power_kw",
                "nodes_per_ring",
                "parallel_rings",
                "est_tok_s_per_ring",
                "est_aggregate_tok_s",
                "concurrent_7b_agent_slots",
                "alice_diloco_training_tier",
                "recommended_topology",
            ):
                self.assertEqual(rp[k], py_p[k], f"Mismatch on {k} for ({n},{ram},{cores})")
            self.assertEqual(rp["biggest_runnable_llm"]["id"], py_p["biggest_runnable_llm"]["id"])

    def test_ce_uri_canonical_and_ce_disc1_beacon(self) -> None:
        r1 = self.rpc.call({"op": "normalize_ce_llm_uri", "uri": "cell://llm/qwen4-35b"})
        self.assertTrue(r1["ok"])
        self.assertEqual(r1["uri"], "ce://llm/qwen4-35b")
        r2 = self.rpc.call({"op": "normalize_ce_llm_uri", "uri": "ce://llm/../secret"})
        self.assertFalse(r2["ok"])
        r3 = self.rpc.call({"op": "sign_verify_beacon", "ce_uri": "cell://llm/auto"})
        self.assertTrue(r3["ok"] and r3["verified"], r3)
        self.assertEqual(r3["beacon"]["ce_uri"], "ce://llm/auto")

    def test_benchmark_rust_beats_python(self) -> None:
        iters = 500
        rs_b = self.rpc.call({"op": "bench", "iterations": iters})
        workers = [{"node_id": f"nairobi-lap-{i}", "ram_gb": 16.0, "cores": 8, "healthy": True} for i in range(50)]
        t0 = time.perf_counter()
        for _ in range(iters):
            py_bridge.plan_qwen4_fleet(workers)
        py_plan_ops = iters / (time.perf_counter() - t0)

        t1 = time.perf_counter()
        for _ in range(iters):
            py_bridge.validate_worker_base_url("http://10.77.12.34:19653", backend_kind="llama-server")
            try:
                py_bridge.validate_worker_base_url("http://169.254.169.254:8080", backend_kind="llama-server")
            except ValueError:
                pass
        py_url_ops = iters / (time.perf_counter() - t1)

        rs_plan_ops = rs_b["plan_qwen4_fleet_50_laptops"]["ops_per_s"]
        rs_url_ops = rs_b["validate_worker_url_pair"]["ops_per_s"]
        print(
            f"\n[bench:datacenter] plan_qwen4_fleet(50): Rust={rs_plan_ops:.1f} vs Python={py_plan_ops:.1f} ops/s ({rs_plan_ops/py_plan_ops:.2f}x); "
            f"validate_url: Rust={rs_url_ops:.1f} vs Python={py_url_ops:.1f} ops/s ({rs_url_ops/py_url_ops:.2f}x)"
        )
        self.assertGreater(rs_plan_ops, py_plan_ops)
        self.assertGreater(rs_url_ops, py_url_ops)


if __name__ == "__main__":
    unittest.main()
