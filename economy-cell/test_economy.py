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
            finally:
                srv.shutdown()
                srv.server_close()


if __name__ == "__main__":
    unittest.main()
