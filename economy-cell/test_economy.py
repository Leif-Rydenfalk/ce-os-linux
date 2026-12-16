"""Comprehensive unit, adversarial, persistence, concurrency & HTTP tests for `economy.ledger`."""

from __future__ import annotations

import concurrent.futures
import json
from pathlib import Path
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request

_HERE = Path(__file__).resolve().parent
_ROOT = _HERE.parent
for p in (str(_HERE), str(_ROOT / "app-mesh")):
    if p not in sys.path:
        sys.path.insert(0, p)

from app_cap_mesh import AppIdentity, AppMeshBroker  # noqa: E402
from ledger import (  # noqa: E402
    CeIamAuthorizer,
    ComputeEconomyLedger,
    LedgerError,
    attest_work_receipt,
    sign_work_receipt,
)
from server import start_server  # noqa: E402

NO_PROXY = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def _http_call(
    port: int,
    method: str,
    path: str,
    payload: dict | None = None,
    signer: AppIdentity | None = None,
    ledger_node_id: str | None = None,
    token: str | None = None,
    action: str | None = None,
) -> tuple[int, dict]:
    raw = b"" if payload is None else json.dumps(payload).encode("utf-8")
    headers: dict[str, str] = {}
    if payload is not None:
        headers["Content-Type"] = "application/json"
    if signer and ledger_node_id and token and action:
        pop = signer.sign_pop(action=action, target_node_id=ledger_node_id, method=method, path=path, body=raw)
        headers["X-CE-Token"] = token
        headers["X-CE-Requester"] = signer.node_id
        headers["X-CE-Pop-Msg"] = pop["pop_msg"]
        headers["X-CE-Pop-Sig"] = pop["pop_sig"]
    req = urllib.request.Request(f"http://127.0.0.1:{port}{path}", data=(raw if method == "POST" else None), headers=headers, method=method)
    try:
        with NO_PROXY.open(req, timeout=15) as r:
            return r.status, json.loads(r.read())
    except urllib.error.HTTPError as err:
        return err.code, json.loads(err.read())


class TestComputeEconomyLedgerHardened(unittest.TestCase):
    def test_default_authorizer_fails_closed_zero_ambient_mint(self) -> None:
        led = ComputeEconomyLedger()
        with self.assertRaises(LedgerError) as ctx:
            led.mint_credits("anyone", "attacker", 1_000_000)
        self.assertEqual(ctx.exception.code, "CapabilityDenied")
        self.assertEqual(led.balance_of("attacker"), 0)

    def test_real_ce_iam_ed25519_receipts_attestation_and_restart_persistence(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            led_id = AppIdentity("ledger", root / "ledger-iam")
            admin_id = AppIdentity("admin", root / "admin-iam")
            sched_id = AppIdentity("scheduler", root / "sched-iam")
            human_id = AppIdentity("human-leif", root / "human-iam")
            worker_id = AppIdentity("laptop-01", root / "worker-iam")
            attester_id = AppIdentity("host-attester", root / "attester-iam")
            stranger_id = AppIdentity("stranger", root / "stranger-iam")

            broker = AppMeshBroker(led_id, state_dir=root / "broker", allow_offline_local_revocation=True)
            auth = CeIamAuthorizer(led_id, broker=broker, allow_offline_local_revocation=True)
            jpath = root / "ledger.jsonl"
            led = ComputeEconomyLedger(journal_path=jpath, authorizer=auth)

            admin_g = led_id.mint_app_grant(
                admin_id.node_id, ["economy.admin:register", "economy.treasury:mint"], led_id.node_id
            )
            sched_g = led_id.mint_app_grant(
                sched_id.node_id,
                ["economy.escrow:lock", "economy.receipt:settle", "economy.escrow:slash"],
                led_id.node_id,
            )
            human_g = led_id.mint_app_grant(human_id.node_id, ["economy.payout:approve"], led_id.node_id)
            stranger_g = led_id.mint_app_grant(stranger_id.node_id, ["economy.balance:read"], led_id.node_id)

            def cap(actor: AppIdentity, grant: dict, action: str) -> dict:
                return {
                    "requester": actor.node_id,
                    "token": grant["token"],
                    "pop": actor.sign_pop(action=action, target_node_id=led_id.node_id),
                }

            led.register_worker(cap(admin_id, admin_g, "economy.admin:register"), worker_id.node_id)
            led.register_attester(cap(admin_id, admin_g, "economy.admin:register"), attester_id.node_id)
            led.mint_credits(cap(admin_id, admin_g, "economy.treasury:mint"), "client:acme", 10_000)
            led.lock_escrow(cap(sched_id, sched_g, "economy.escrow:lock"), "client:acme", "job-1", 500)

            # Worker self-attestation MUST be refused!
            claim = sign_work_receipt(
                {
                    "job_id": "job-1",
                    "worker_node_id": worker_id.node_id,
                    "isolation": "bwrap+scope",
                    "cpu_ms": 500,
                    "fuel_units": 95,
                    "completion_tokens": 0,
                    "ok": True,
                },
                worker_id,
            )
            with self.assertRaises(LedgerError) as ctx:
                attest_work_receipt(claim, worker_id)
            self.assertEqual(ctx.exception.code, "SelfAttestationRefused")

            # Unattested receipt MUST be refused by ledger!
            with self.assertRaises(LedgerError) as ctx:
                led.settle_receipt(cap(sched_id, sched_g, "economy.receipt:settle"), claim)
            self.assertEqual(ctx.exception.code, "UntrustedAttester")

            # Independent host attester signs -> settles cleanly with 85/15 split + refund!
            attested = attest_work_receipt(claim, attester_id)
            # Tampering after attestation MUST be refused!
            tampered = dict(attested, fuel_units=99999)
            with self.assertRaises(LedgerError) as ctx:
                led.settle_receipt(cap(sched_id, sched_g, "economy.receipt:settle"), tampered)
            self.assertEqual(ctx.exception.code, "TamperedReceipt")

            row = led.settle_receipt(cap(sched_id, sched_g, "economy.receipt:settle"), attested)
            self.assertEqual(row["meta"]["charged"], 100)
            self.assertEqual(row["meta"]["worker_pay"], 85)
            self.assertEqual(row["meta"]["commons_fee"], 15)
            self.assertEqual(row["meta"]["refund"], 400)

            # Stranger app with read-only grant CANNOT approve payout!
            with self.assertRaises(LedgerError) as ctx:
                led.approve_payout(cap(stranger_id, stranger_g, "economy.payout:approve"), worker_id.node_id, 50)
            self.assertEqual(ctx.exception.code, "CapabilityDenied")

            # Authorized human approver pays out 50 credits
            led.approve_payout(cap(human_id, human_g, "economy.payout:approve"), worker_id.node_id, 50)
            before_seq = len(led.chain)
            before_head = led.verify_integrity()["head"]

            # --- RESTART PERSISTENCE TEST ---
            led2 = ComputeEconomyLedger(journal_path=jpath, authorizer=auth)
            self.assertEqual(len(led2.chain), before_seq)
            self.assertEqual(led2.balance_of("client:acme"), 9_900)
            self.assertEqual(led2.balance_of(f"laptop:{worker_id.node_id}"), 35)
            self.assertEqual(led2.balance_of("commons:stewardship"), 15)
            self.assertEqual(led2.verify_integrity()["head"], before_head)

            # Replay of old settled receipt after restart MUST still fail closed!
            with self.assertRaises(LedgerError) as ctx:
                led2.settle_receipt(cap(sched_id, sched_g, "economy.receipt:settle"), attested)
            self.assertEqual(ctx.exception.code, "EscrowClosed")

            # New transaction after restart continues at seq = before_seq + 1 without corrupting chain!
            new_row = led2.lock_escrow(cap(sched_id, sched_g, "economy.escrow:lock"), "client:acme", "job-after-restart", 100)
            self.assertEqual(new_row["seq"], before_seq + 1)
            self.assertTrue(led2.verify_integrity()["ok"])

            # Reload a third time to prove unbroken chain on disk
            led3 = ComputeEconomyLedger(journal_path=jpath, authorizer=auth)
            self.assertEqual(len(led3.chain), before_seq + 1)
            self.assertTrue(led3.verify_integrity()["ok"])

    def test_multithreaded_concurrency_preserves_conservation_and_chain(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            worker = AppIdentity("w1", root / "w1")
            attester = AppIdentity("a1", root / "a1")
            rights = {
                "admin": {"economy.admin:register", "economy.treasury:mint"},
                "sched": {"economy.escrow:lock", "economy.receipt:settle"},
            }
            jpath = root / "concurrent.jsonl"
            led = ComputeEconomyLedger(
                journal_path=jpath,
                authorizer=lambda caller, right: right in rights.get(caller, set()),
            )
            led.register_worker("admin", worker.node_id)
            led.register_attester("admin", attester.node_id)
            led.mint_credits("admin", "client:pool", 1_000_000)

            def run_job(i: int) -> None:
                jid = f"cjob-{i}"
                led.lock_escrow("sched", "client:pool", jid, 50)
                rec = attest_work_receipt(
                    sign_work_receipt(
                        {"job_id": jid, "worker_node_id": worker.node_id, "isolation": "W", "fuel_units": 20, "ok": True},
                        worker,
                    ),
                    attester,
                )
                led.settle_receipt("sched", rec)

            with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
                list(pool.map(run_job, range(80)))

            check = led.verify_integrity()
            self.assertTrue(check["ok"], check)
            self.assertEqual(check["settled_receipts"], 80)
            self.assertEqual(led.balance_of(f"laptop:{worker.node_id}"), 80 * 17)  # 85% of 20 = 17
            self.assertEqual(led.balance_of("commons:stewardship"), 80 * 3)
            self.assertEqual(led.balance_of("client:pool"), 1_000_000 - 80 * 20)

            # Verify full journal reloads cleanly from disk after concurrent writes!
            reloaded = ComputeEconomyLedger(
                journal_path=jpath,
                authorizer=lambda caller, right: right in rights.get(caller, set()),
            )
            self.assertTrue(reloaded.verify_integrity()["ok"])
            self.assertEqual(reloaded.balance_of(f"laptop:{worker.node_id}"), 80 * 17)

    def test_runnable_http_server_enforces_ce_iam_pop_and_persists(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            srv, led_id, _, _ = start_server(root / "svc", port=0, allow_offline_local_revocation=True)
            port = srv.server_address[1]
            t = threading.Thread(target=srv.serve_forever, daemon=True)
            t.start()
            try:
                status, health = _http_call(port, "GET", "/health")
                self.assertEqual(status, 200)
                self.assertTrue(health["ok"])

                # Unauthenticated mint MUST return 403!
                status, err = _http_call(port, "POST", "/ops/mint", {"account": "client:x", "amount": 500})
                self.assertEqual(status, 403, err)

                # Mint with real ce-iam token + bound PoP MUST return 200!
                admin = AppIdentity("http-admin", root / "http-admin")
                grant = led_id.mint_app_grant(
                    admin.node_id, ["economy.treasury:mint", "economy.balance:read"], led_id.node_id
                )
                status, res = _http_call(
                    port, "POST", "/ops/mint", {"account": "client:x", "amount": 500},
                    signer=admin, ledger_node_id=led_id.node_id, token=grant["token"], action="economy.treasury:mint",
                )
                self.assertEqual(status, 200, res)

                status, bal = _http_call(
                    port, "GET", "/ops/balance?account=client:x",
                    signer=admin, ledger_node_id=led_id.node_id, token=grant["token"], action="economy.balance:read",
                )
                self.assertEqual(status, 200, bal)
                self.assertEqual(bal["balance"], 500)

                # Replay of the exact same signed POST /ops/mint MUST return 409 Conflict!
                raw_mint = json.dumps({"account": "client:replay", "amount": 500}).encode()
                pop_r = admin.sign_pop(
                    action="economy.treasury:mint", target_node_id=led_id.node_id,
                    method="POST", path="/ops/mint", body=raw_mint,
                )
                hdr_r = {
                    "Content-Type": "application/json",
                    "X-CE-Token": grant["token"],
                    "X-CE-Requester": admin.node_id,
                    "X-CE-Pop-Msg": pop_r["pop_msg"],
                    "X-CE-Pop-Sig": pop_r["pop_sig"],
                }
                req1 = urllib.request.Request(f"http://127.0.0.1:{port}/ops/mint", data=raw_mint, headers=hdr_r, method="POST")
                with NO_PROXY.open(req1, timeout=10) as r:
                    self.assertEqual(r.status, 200)
                for _ in range(3):
                    req_dup = urllib.request.Request(f"http://127.0.0.1:{port}/ops/mint", data=raw_mint, headers=hdr_r, method="POST")
                    with self.assertRaises(urllib.error.HTTPError) as ctx:
                        NO_PROXY.open(req_dup, timeout=10)
                    self.assertEqual(ctx.exception.code, 409)

                # Mixed/uppercase hex replay of X-CE-Pop-Sig / X-CE-Pop-Msg / X-CE-Requester MUST ALSO return 409!
                for mutated in (
                    dict(hdr_r, **{"X-CE-Pop-Sig": pop_r["pop_sig"].upper()}),
                    dict(hdr_r, **{"X-CE-Pop-Msg": pop_r["pop_msg"].upper()}),
                    dict(hdr_r, **{"X-CE-Requester": admin.node_id.upper()}),
                    dict(hdr_r, **{"X-CE-Pop-Sig": pop_r["pop_sig"][0].swapcase() + pop_r["pop_sig"][1:]}),
                ):
                    req_case = urllib.request.Request(f"http://127.0.0.1:{port}/ops/mint", data=raw_mint, headers=mutated, method="POST")
                    with self.assertRaises(urllib.error.HTTPError) as ctx:
                        NO_PROXY.open(req_case, timeout=10)
                    self.assertEqual(ctx.exception.code, 409, f"Hex-case replay bypassed cache!")

                # Corrupted pop-replay.json (invalid JSON, NaN, Infinity, boolean) MUST fail closed!
                from ledger import PopReplayCache
                for payload in ("{corrupt json", '{"abc": NaN}', '{"abc": Infinity}', '{"abc": true}', '{"abc": -1}'):
                    bad_cache_file = root / "bad-replay.json"
                    bad_cache_file.write_text(payload, encoding="utf-8")
                    bad_cache = PopReplayCache(cache_path=bad_cache_file)
                    with self.assertRaises(LedgerError) as ctx_c:
                        bad_cache.check_and_consume(admin.node_id, pop_r)
                    self.assertEqual(ctx_c.exception.code, "CorruptedReplayCache", f"Failed on {payload}")

                # Malformed non-dict receipt returns 400 cleanly (never crashes!)
                status_bad, _ = _http_call(
                    port, "POST", "/ops/receipt/settle", {"receipt": 5},
                    signer=admin, ledger_node_id=led_id.node_id, token=grant["token"], action="economy.receipt:settle",
                )
                self.assertEqual(status_bad, 400)

                # Cross-instance revocation via separate broker immediately blocks server!
                op_broker = AppMeshBroker(led_id, state_dir=root / "svc" / "broker", allow_offline_local_revocation=True)
                op_broker.revoke_grant(grant["token"], reason="compromised-admin")
                status_rev, _ = _http_call(
                    port, "POST", "/ops/mint", {"account": "client:after-rev", "amount": 7},
                    signer=admin, ledger_node_id=led_id.node_id, token=grant["token"], action="economy.treasury:mint",
                )
                self.assertEqual(status_rev, 403)
            finally:
                srv.shutdown()
                srv.server_close()

    def test_multi_instance_double_spend_truncation_and_forged_append_rejected(self) -> None:
        import hashlib
        from ledger import canonical_json
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            w = AppIdentity("w", root / "w")
            att = AppIdentity("att", root / "att")
            allow = lambda c, r: True
            jp = root / "multi.jsonl"

            l1 = ComputeEconomyLedger(journal_path=jp, authorizer=allow)
            l1.register_worker("c", w.node_id)
            l1.register_attester("c", att.node_id)
            l1.mint_credits("c", "client:a", 1000)
            l1.lock_escrow("c", "client:a", "job1", 100)

            l2 = ComputeEconomyLedger(journal_path=jp, authorizer=allow)
            rc = attest_work_receipt(
                sign_work_receipt({"job_id": "job1", "worker_node_id": w.node_id, "isolation": "W", "ok": True, "fuel_units": 90}, w),
                att,
            )
            l1.settle_receipt("c", rc)
            with self.assertRaises(LedgerError) as ctx:
                l2.settle_receipt("c", rc)
            self.assertEqual(ctx.exception.code, "EscrowClosed")
            self.assertEqual(l1.balance_of(f"laptop:{w.node_id}"), l2.balance_of(f"laptop:{w.node_id}"))
            reloaded = ComputeEconomyLedger(journal_path=jp, authorizer=allow)
            self.assertTrue(reloaded.verify_integrity()["ok"])

            # Truncation rollback (dropping last row) MUST fail closed on reload!
            lines = jp.read_text().splitlines()
            jp.write_text("\n".join(lines[:-1]) + "\n")
            with self.assertRaises(LedgerError) as ctx:
                ComputeEconomyLedger(journal_path=jp, authorizer=allow)
            self.assertEqual(ctx.exception.code, "JournalTruncated")

            # Restore full journal, then append forged row with recomputed SHA-256 -> MUST fail closed!
            jp.write_text("\n".join(lines) + "\n")
            last = json.loads(lines[-1])
            forged = {
                "seq": len(lines) + 1, "at": 1, "kind": "mint", "actor": "nobody",
                "entries": [{"account": "attacker", "delta": 10**9}], "meta": {"reason": "forged"},
                "prev": last["hash"],
            }
            forged["hash"] = hashlib.sha256(canonical_json(forged)).hexdigest()
            with jp.open("a") as f:
                f.write(json.dumps(forged, sort_keys=True) + "\n")
            with self.assertRaises(LedgerError):
                ComputeEconomyLedger(journal_path=jp, authorizer=allow)

            # In-place disk tampering of row 1 on a RUNNING ledger MUST be caught by verify_integrity()!
            jp.write_text("\n".join(lines) + "\n")
            running = ComputeEconomyLedger(journal_path=jp, authorizer=allow)
            self.assertTrue(running.verify_integrity()["ok"])
            tampered_lines = list(lines)
            row0 = json.loads(tampered_lines[0])
            row0["actor"] = "evil-actor"
            tampered_lines[0] = json.dumps(row0, sort_keys=True)
            jp.write_text("\n".join(tampered_lines) + "\n")
            res_tamper = running.verify_integrity()
            self.assertFalse(res_tamper["ok"], "Running ledger failed to detect in-place disk tamper of row 1!")

            # Non-dict JSON row (`[]`) in journal MUST raise LedgerError("CorruptedJournal"), never AttributeError!
            bad_lines = list(lines)
            bad_lines[0] = "[]"
            jp.write_text("\n".join(bad_lines) + "\n")
            with self.assertRaises(LedgerError) as ctx_nondict:
                ComputeEconomyLedger(journal_path=jp, authorizer=allow)
            self.assertEqual(ctx_nondict.exception.code, "CorruptedJournal")


if __name__ == "__main__":
    unittest.main()
