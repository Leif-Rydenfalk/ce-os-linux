"""Unit and adversarial tests for the `.cell` Compute Economy & Finance Ledger."""

from __future__ import annotations

from pathlib import Path
import secrets
import tempfile
import unittest

from ledger import ComputeEconomyLedger, LedgerError, sign_work_receipt


class TestComputeEconomyLedger(unittest.TestCase):
    def _make_ledger(self, journal: Path | None = None):
        rights = {
            "treasury-admin": {"economy.treasury:mint"},
            "app-scheduler": {"economy.escrow:lock", "economy.receipt:settle", "economy.escrow:slash"},
            "human-leif": {"economy.payout:approve"},
            "stranger-app": {"economy.balance:read"},
        }
        return ComputeEconomyLedger(
            journal_path=journal,
            authorizer=lambda caller, right: right in rights.get(caller, set()),
        )

    def test_full_escrow_settle_commons_split_and_human_payout(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            jpath = Path(td) / "ledger.jsonl"
            led = self._make_ledger(jpath)
            worker = "a" * 64
            wkey = secrets.token_bytes(32)
            led.register_worker(worker, wkey)

            led.mint_credits("treasury-admin", "client:acme", 10_000, "invoice-001")
            led.lock_escrow("app-scheduler", "client:acme", "job-1", 500)
            self.assertEqual(led.balance_of("client:acme"), 9_500)
            self.assertEqual(led.balance_of("escrow:job-1"), 500)

            receipt = sign_work_receipt(
                {
                    "job_id": "job-1",
                    "worker_node_id": worker,
                    "isolation": "W",
                    "fuel_units": 100,
                    "cpu_ms": 0,
                    "completion_tokens": 0,
                    "ok": True,
                },
                wkey,
            )
            row = led.settle_receipt("app-scheduler", receipt)
            self.assertEqual(row["meta"]["charged"], 100)
            self.assertEqual(row["meta"]["worker_pay"], 85)
            self.assertEqual(row["meta"]["commons_fee"], 15)
            self.assertEqual(row["meta"]["refund"], 400)
            self.assertEqual(led.balance_of("client:acme"), 9_900)
            self.assertEqual(led.balance_of(f"laptop:{worker}"), 85)
            self.assertEqual(led.balance_of("commons:stewardship"), 15)

            # Stranger app cannot approve fiat/M-Pesa payout!
            with self.assertRaises(LedgerError) as ctx:
                led.approve_payout("stranger-app", worker, 50)
            self.assertEqual(ctx.exception.code, "CapabilityDenied")

            # Authorized human approver succeeds
            payout = led.approve_payout("human-leif", worker, 50, rail="mpesa-kes")
            self.assertEqual(payout["meta"]["rail"], "mpesa-kes")
            self.assertEqual(led.balance_of(f"laptop:{worker}"), 35)

            integrity = led.verify_integrity()
            self.assertTrue(integrity["ok"], integrity)
            self.assertEqual(integrity["rows"], 4)
            self.assertTrue(jpath.is_file())

    def test_adversarial_double_spend_tamper_unsandboxed_overdraft_and_slash(self) -> None:
        led = self._make_ledger()
        worker = "b" * 64
        wkey = secrets.token_bytes(32)
        led.register_worker(worker, wkey)
        led.mint_credits("treasury-admin", "client:beta", 200)

        # Overdraft refused
        with self.assertRaises(LedgerError) as ctx:
            led.lock_escrow("app-scheduler", "client:beta", "job-over", 201)
        self.assertEqual(ctx.exception.code, "InsufficientFunds")

        led.lock_escrow("app-scheduler", "client:beta", "job-2", 100)
        # Unsandboxed job refused fail-closed!
        unsandboxed = sign_work_receipt(
            {"job_id": "job-2", "worker_node_id": worker, "isolation": "none", "cpu_ms": 500, "ok": True},
            wkey,
        )
        with self.assertRaises(LedgerError) as ctx:
            led.settle_receipt("app-scheduler", unsandboxed)
        self.assertEqual(ctx.exception.code, "UnsandboxedRefused")

        # Tampered receipt refused fail-closed!
        valid = sign_work_receipt(
            {"job_id": "job-2", "worker_node_id": worker, "isolation": "bwrap+scope", "cpu_ms": 500, "ok": True},
            wkey,
        )
        tampered = dict(valid, cpu_ms=999_999)
        with self.assertRaises(LedgerError) as ctx:
            led.settle_receipt("app-scheduler", tampered)
        self.assertEqual(ctx.exception.code, "TamperedReceipt")

        # Valid receipt settles once; replay refused!
        led.settle_receipt("app-scheduler", valid)
        led.lock_escrow("app-scheduler", "client:beta", "job-3", 100)
        with self.assertRaises(LedgerError) as ctx:
            led.settle_receipt("app-scheduler", valid)
        self.assertEqual(ctx.exception.code, "EscrowClosed")

        # SLA slash & full client refund on bad worker
        led.slash_and_refund("app-scheduler", "job-3", worker, reason="off-contract")
        self.assertEqual(led.worker_strikes[worker], 1)
        self.assertTrue(led.verify_integrity()["ok"])

        # Tampering with historical chain row is detected!
        led.chain[1]["meta"]["job_id"] = "job-forged"
        check = led.verify_integrity()
        self.assertFalse(check["ok"])
        self.assertEqual(check["reason"], "hash_tampered")


if __name__ == "__main__":
    unittest.main()
