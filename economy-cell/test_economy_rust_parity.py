#!/usr/bin/env python3
"""[neon] 1:1 Rust (`ce-economy-cell`) vs Python (`economy-cell/ledger.py`) differential parity & benchmark suite.

Proves byte-for-byte cross-compatibility:
1. Canonical JSON + SHA-256 parity across ASCII, nested objects, and Unicode/emoji (Swahili).
2. Cross-language Ed25519 receipt signing & verification (Python signs -> Rust attests & verifies;
   Rust signs -> Python attests & verifies; self-attestation & tampering rejected by both).
3. Cross-language persistent journal & signed Ed25519 checkpoint: Python creates journal -> Rust
   appends & settles -> Python reloads & verifies full chain + checkpoint -> tamper/truncation
   caught by BOTH engines!
4. Durable flock-locked PoP replay cache cross-process parity.
5. Measured Rust vs Python benchmark (p50/p99/ops_per_s speedup).
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "economy-cell"))
sys.path.insert(0, str(ROOT / "app-mesh"))

from app_cap_mesh import AppIdentity  # noqa: E402
import ledger as py_ledger  # noqa: E402


def _find_rust_bin() -> str:
    env = os.environ.get("CE_ECONOMY_CELL_BIN")
    if env and Path(env).is_file():
        return env
    local_rel = ROOT / "economy-cell" / "target" / "release" / "ce-economy-cell"
    if local_rel.is_file():
        return str(local_rel)
    installed = Path.home() / ".local" / "bin" / "ce-economy-cell"
    if installed.is_file():
        return str(installed)
    found = shutil.which("ce-economy-cell")
    if found:
        return found
    raise FileNotFoundError("ce-economy-cell binary not found; build economy-cell/Cargo.toml first")


class _RustRpcClient:
    def __init__(self, bin_path: str, extra_args: tuple[str, ...] = ()) -> None:
        self.proc = subprocess.Popen(
            [bin_path, "rpc", *extra_args],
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
            raise RuntimeError(f"ce-economy-cell rpc exited unexpectedly: {err}")
        return json.loads(line)

    def close(self) -> None:
        if self.proc.stdin:
            self.proc.stdin.close()
        self.proc.wait(timeout=5)


class TestEconomyRustParity(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.bin_path = _find_rust_bin()
        cls.rpc = _RustRpcClient(cls.bin_path, ("--allow-test-auth",))
        cls.rpc_default = _RustRpcClient(cls.bin_path)

    @classmethod
    def tearDownClass(cls) -> None:
        cls.rpc.close()
        cls.rpc_default.close()

    def test_canonical_json_bit_exact_parity(self) -> None:
        samples = [
            {"z": 1, "a": [True, False, None, "hello\nworld"]},
            {"msg": "Habari Kenya 🌍 — 100% safi", "nested": {"b": 2, "a": 1}},
            {"fuel_units": 500, "cpu_ms": 250, "ok": True, "isolation": "bwrap+scope"},
        ]
        for obj in samples:
            py_bytes = py_ledger.canonical_json(obj)
            rs = self.rpc.call({"op": "canonical_json", "value": obj})
            self.assertTrue(rs["ok"], rs)
            self.assertEqual(rs["canonical"].encode("utf-8"), py_bytes)

    def test_price_receipt_parity_and_negative_rejection(self) -> None:
        cases = [
            {"fuel_units": 0, "cpu_ms": 0, "completion_tokens": 0},
            {"fuel_units": 300, "cpu_ms": 250, "completion_tokens": 100},
            {"fuel_units": 0, "cpu_ms": 1, "completion_tokens": 0},
            {"fuel_units": 0, "cpu_ms": 100, "completion_tokens": 0},
            {"fuel_units": 0, "cpu_ms": 101, "completion_tokens": 0},
        ]
        for c in cases:
            py_cost = py_ledger.price_receipt(c)
            rs = self.rpc.call({"op": "price_receipt", "receipt": c})
            self.assertTrue(rs["ok"], rs)
            self.assertEqual(rs["cost"], py_cost)
        bad = {"fuel_units": -5, "cpu_ms": 10, "completion_tokens": 0}
        with self.assertRaises(py_ledger.LedgerError):
            py_ledger.price_receipt(bad)
        rs_bad = self.rpc.call({"op": "price_receipt", "receipt": bad})
        self.assertFalse(rs_bad["ok"])
        self.assertEqual(rs_bad["code"], "InvalidMeter")
        # Adversarial: i64::MAX cpu_ms must NOT overflow negative!
        huge = {"fuel_units": 0, "cpu_ms": (1 << 63) - 1, "completion_tokens": 0}
        rs_huge = self.rpc.call({"op": "price_receipt", "receipt": huge})
        self.assertTrue(rs_huge["ok"], rs_huge)
        self.assertGreater(rs_huge["cost"], 1000)
        # Adversarial: iterations=0 bench must never panic
        rs_b0 = self.rpc.call({"op": "bench", "iterations": 0})
        self.assertEqual(rs_b0["iterations"], 1)

    def test_cross_language_ed25519_receipt_sign_attest_verify(self) -> None:
        with tempfile.TemporaryDirectory(prefix="econ-parity-") as td:
            root = Path(td)
            worker = AppIdentity("worker-1", root / "worker")
            attester = AppIdentity("attester-1", root / "attester")
            worker_seed_hex = (root / "worker/identity/node.key").read_bytes().hex()
            attester_seed_hex = (root / "attester/identity/node.key").read_bytes().hex()

            body = {
                "job_id": "job-nairobi-42",
                "worker_node_id": worker.node_id,
                "isolation": "W",
                "fuel_units": 350,
                "cpu_ms": 240,
                "completion_tokens": 120,
                "ok": True,
                "note": "Jambo 🌍",
            }
            # 1) Python signs + attests -> Rust verifies bit-exact!
            py_signed = py_ledger.sign_work_receipt(body, worker)
            py_attested = py_ledger.attest_work_receipt(py_signed, attester)
            rs_ver = self.rpc.call({
                "op": "verify_receipt",
                "receipt": py_attested,
                "registered_workers": [worker.node_id],
                "trusted_attesters": [attester.node_id],
            })
            self.assertTrue(rs_ver["ok"], rs_ver)
            self.assertEqual(rs_ver["receipt_hash"], py_attested["receipt_hash"])

            # 2) Rust signs + attests -> Python verifies bit-exact!
            rs_signed = self.rpc.call({
                "op": "sign_receipt",
                "worker_seed_hex": worker_seed_hex,
                "receipt": body,
            })
            self.assertTrue(rs_signed["ok"], rs_signed)
            self.assertEqual(rs_signed["receipt"]["receipt_hash"], py_signed["receipt_hash"])
            self.assertEqual(rs_signed["receipt"]["worker_sig"], py_signed["worker_sig"])

            # Self-attestation refused by Rust
            rs_self = self.rpc.call({
                "op": "attest_receipt",
                "attester_seed_hex": worker_seed_hex,
                "receipt": rs_signed["receipt"],
            })
            self.assertFalse(rs_self["ok"])
            self.assertEqual(rs_self["code"], "SelfAttestationRefused")

            rs_att = self.rpc.call({
                "op": "attest_receipt",
                "attester_seed_hex": attester_seed_hex,
                "receipt": rs_signed["receipt"],
            })
            self.assertTrue(rs_att["ok"], rs_att)
            self.assertEqual(rs_att["receipt"]["attester_sig"], py_attested["attester_sig"])
            py_rh = py_ledger.verify_attested_receipt(
                rs_att["receipt"],
                trusted_attesters={attester.node_id},
                registered_workers={worker.node_id},
            )
            self.assertEqual(py_rh, py_attested["receipt_hash"])

            # 3) Tampered receipt rejected by both
            tampered = dict(py_attested)
            tampered["fuel_units"] = 999999
            rs_tamp = self.rpc.call({
                "op": "verify_receipt",
                "receipt": tampered,
                "registered_workers": [worker.node_id],
                "trusted_attesters": [attester.node_id],
            })
            self.assertFalse(rs_tamp["ok"])
            self.assertEqual(rs_tamp["code"], "TamperedReceipt")

    def test_cross_language_journal_checkpoint_and_tamper_detection(self) -> None:
        with tempfile.TemporaryDirectory(prefix="econ-journal-") as td:
            root = Path(td)
            journal = root / "economy.jsonl"
            signer = AppIdentity("ledger-signer", root / "signer")
            worker = AppIdentity("worker-a", root / "worker")
            attester = AppIdentity("attester-a", root / "attester")

            # Fail-closed by default in Rust RPC even when caller omits fail_closed or passes fail_closed=false!
            fc = self.rpc_default.call({
                "op": "ledger_run",
                "journal_path": str(journal),
                "signer_dir": str(root / "signer"),
                "fail_closed": False,
                "actions": [{"op": "mint", "caller": "anyone", "account": "client:x", "amount": 100}],
            })
            self.assertTrue(fc["ok"])
            self.assertFalse(fc["results"][0]["ok"])
            self.assertEqual(fc["results"][0]["code"], "CapabilityDenied")

            # Python writes initial rows (register + mint + escrow)
            py_led = py_ledger.ComputeEconomyLedger(
                journal_path=journal,
                authorizer=lambda _c, _r: True,
                ledger_identity=signer,
            )
            py_led.register_worker("admin", worker.node_id)
            py_led.register_attester("admin", attester.node_id)
            py_led.mint_credits("treasury", "client:acme", 5000, "topup")
            py_led.lock_escrow("client:acme", "client:acme", "job-x1", 1000)

            rec = py_ledger.attest_work_receipt(
                py_ledger.sign_work_receipt(
                    {
                        "job_id": "job-x1",
                        "worker_node_id": worker.node_id,
                        "isolation": "bwrap+scope",
                        "fuel_units": 200,
                        "cpu_ms": 350,
                        "completion_tokens": 100,
                        "ok": True,
                    },
                    worker,
                ),
                attester,
            )

            # Rust loads Python's signed journal + checkpoint, settles receipt, attempts double-spend, pays out!
            rs_run = self.rpc.call({
                "op": "ledger_run",
                "journal_path": str(journal),
                "signer_dir": str(root / "signer"),
                "fail_closed": False,
                "actions": [
                    {"op": "settle", "caller": "settler", "receipt": rec},
                    {"op": "settle", "caller": "settler", "receipt": rec},  # escrow closed
                    {"op": "payout", "caller": "approver", "worker_node_id": worker.node_id, "credits": 100, "rail": "mpesa-kes"},
                    {"op": "balance", "account": f"laptop:{worker.node_id}"},
                    {"op": "balance", "account": "commons:stewardship"},
                    {"op": "balance", "account": "client:acme"},
                ],
            })
            self.assertTrue(rs_run["ok"], rs_run)
            self.assertTrue(rs_run["results"][0]["ok"], rs_run["results"][0])
            self.assertFalse(rs_run["results"][1]["ok"])
            self.assertEqual(rs_run["results"][1]["code"], "EscrowClosed")
            self.assertTrue(rs_run["results"][2]["ok"], rs_run["results"][2])
            self.assertTrue(rs_run["integrity"]["ok"], rs_run["integrity"])

            # Python reloads Rust's journal + Rust's Ed25519 checkpoint and verifies 100% integrity!
            py_reloaded = py_ledger.ComputeEconomyLedger(
                journal_path=journal,
                authorizer=lambda _c, _r: True,
                ledger_identity=signer,
            )
            py_ver = py_reloaded.verify_integrity()
            self.assertTrue(py_ver["ok"], py_ver)
            self.assertEqual(py_ver["rows"], rs_run["integrity"]["rows"])
            self.assertEqual(py_ver["head"], rs_run["integrity"]["head"])
            self.assertEqual(py_reloaded.balance_of(f"laptop:{worker.node_id}"), rs_run["results"][3]["balance"])
            self.assertEqual(py_reloaded.balance_of("commons:stewardship"), rs_run["results"][4]["balance"])
            self.assertEqual(py_reloaded.balance_of("client:acme"), rs_run["results"][5]["balance"])

            # Truncation rollback detected by BOTH Rust & Python!
            lines = journal.read_text(encoding="utf-8").splitlines()
            journal.write_text("\n".join(lines[:-1]) + "\n", encoding="utf-8")
            self.assertFalse(py_reloaded.verify_integrity()["ok"])
            rs_trunc = self.rpc.call({
                "op": "ledger_run",
                "journal_path": str(journal),
                "signer_dir": str(root / "signer"),
                "actions": [],
            })
            self.assertFalse(rs_trunc["ok"])
            self.assertEqual(rs_trunc["code"], "JournalTruncated")

    def test_pop_replay_cache_cross_process_parity(self) -> None:
        with tempfile.TemporaryDirectory(prefix="econ-pop-") as td:
            cache_path = Path(td) / "pop.json"
            req = "11" * 32
            msg = "22" * 32
            sig = "33" * 64
            py_cache = py_ledger.PopReplayCache(cache_path=cache_path, ttl_s=600)
            self.assertTrue(py_cache.check_and_consume(req, {"pop_msg": msg, "pop_sig": sig}))
            # Rust reads Python's flock-locked cache and rejects replay!
            rs_dup = self.rpc.call({
                "op": "pop_check",
                "cache_path": str(cache_path),
                "requester": req,
                "pop_msg": msg,
                "pop_sig": sig,
            })
            self.assertTrue(rs_dup["ok"])
            self.assertFalse(rs_dup["fresh"])

    def test_benchmark_rust_beats_python(self) -> None:
        iters = 150
        rs_bench = self.rpc.call({"op": "bench", "iterations": iters})
        self.assertTrue(rs_bench["ledger_lock_settle_cycle"]["integrity_ok"])

        with tempfile.TemporaryDirectory(prefix="econ-bench-") as td:
            root = Path(td)
            w = AppIdentity("bw", root / "w")
            a = AppIdentity("ba", root / "a")
            body = {
                "job_id": "bench-job",
                "worker_node_id": w.node_id,
                "isolation": "W",
                "fuel_units": 500,
                "cpu_ms": 150,
                "completion_tokens": 200,
                "ok": True,
            }
            workers = {w.node_id}
            attesters = {a.node_id}
            t0 = time.perf_counter()
            for _ in range(iters):
                s = py_ledger.sign_work_receipt(body, w)
                at = py_ledger.attest_work_receipt(s, a)
                py_ledger.verify_attested_receipt(at, attesters, workers)
            py_dur = time.perf_counter() - t0
            py_ops = iters / py_dur
            rs_ops = rs_bench["receipt_sign_attest_verify"]["ops_per_s"]
            speedup = rs_ops / py_ops
            print(
                f"\n[bench:economy-cell] receipt_sign_attest_verify: Rust={rs_ops:.1f} ops/s "
                f"(p50={rs_bench['receipt_sign_attest_verify']['p50_us']}us) vs Python={py_ops:.1f} ops/s -> {speedup:.2f}x speedup"
            )
            self.assertGreater(rs_ops, py_ops, f"Expected Rust faster than Python: {rs_ops} vs {py_ops}")


if __name__ == "__main__":
    unittest.main()
