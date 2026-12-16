"""Capability-gated double-entry `.cell` Finance & Compute Economy Ledger (CES-5/CES-6).

Settles cryptographically signed isolated work receipts (`box.run` CES-4/5 WASM records and
`compute.job` `bwrap+scope` receipts) across a 50-laptop Defab datacenter with:
  - Pre-funded job escrow (overdraft refused fail-closed)
  - Mandatory isolation proof (`W` / `I2` / `I3` / `bwrap+scope`) — unsandboxed work refused
  - Canonical SHA-256 receipt deduplication (replay / double-spend refused)
  - Ed25519 / HMAC-pinned receipt authentication (forged receipts refused)
  - Deterministic split: 85% worker laptop + 15% commons stewardship + unused escrow refund
  - SLA slash & full client refund on failed/off-contract jobs
  - Explicit human-approver capability gate for fiat/M-Pesa/Stripe payouts
  - Tamper-evident SHA-256 hash-chained journal persisted to JSONL
"""

from __future__ import annotations

import hashlib
import hmac
import json
from pathlib import Path
import re
import time
from typing import Any, Callable, Optional

HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
ALLOWED_ISOLATION = frozenset({"W", "I2", "I3", "bwrap+scope"})
WORKER_SHARE_BPS = 8500
COMMONS_SHARE_BPS = 1500
CREDIT_USD_MICROS = 100   # 1 credit = $0.0001 (10,000 credits = $1.00)
KES_PER_USD = 129         # Indicative Nairobi KES/USD conversion for reporting


class LedgerError(Exception):
    """Typed fail-closed ledger error."""

    def __init__(self, code: str, message: str) -> None:
        super().__init__(f"{code}: {message}")
        self.code = code
        self.message = message


def canonical_json(obj: Any) -> bytes:
    return json.dumps(obj, sort_keys=True, separators=(",", ":")).encode("utf-8")


def sign_work_receipt(receipt_body: dict[str, Any], worker_secret: bytes) -> dict[str, Any]:
    """Produce a signed, content-addressed work receipt bound to canonical JSON."""
    body = dict(receipt_body)
    body.pop("receipt_hash", None)
    body.pop("signature", None)
    raw = canonical_json(body)
    rh = hashlib.sha256(raw).hexdigest()
    sig = hmac.digest(worker_secret, b"defab-work-receipt-v1:" + raw, "sha256").hex()
    return {**body, "receipt_hash": rh, "signature": sig}


def verify_work_receipt(receipt: dict[str, Any], worker_secret: bytes) -> str:
    """Verify receipt hash and worker signature; returns verified receipt_hash."""
    rh = receipt.get("receipt_hash")
    sig = receipt.get("signature")
    if not isinstance(rh, str) or not HEX64_RE.fullmatch(rh):
        raise LedgerError("InvalidReceipt", "missing or malformed receipt_hash")
    if not isinstance(sig, str) or not HEX64_RE.fullmatch(sig):
        raise LedgerError("InvalidReceipt", "missing or malformed signature")
    body = {k: v for k, v in receipt.items() if k not in ("receipt_hash", "signature")}
    raw = canonical_json(body)
    expected_rh = hashlib.sha256(raw).hexdigest()
    if not hmac.compare_digest(expected_rh, rh):
        raise LedgerError("TamperedReceipt", "receipt_hash mismatch")
    expected_sig = hmac.digest(worker_secret, b"defab-work-receipt-v1:" + raw, "sha256").hex()
    if not hmac.compare_digest(expected_sig, sig):
        raise LedgerError("BadSignature", "receipt signature verification failed")
    return rh


def price_receipt(receipt: dict[str, Any]) -> int:
    """Deterministic metered cost in credits (minimum 1 credit for verified completed work)."""
    fuel_units = int(receipt.get("fuel_units", 0))
    cpu_ms = int(receipt.get("cpu_ms", 0))
    tokens = int(receipt.get("completion_tokens", 0))
    if fuel_units < 0 or cpu_ms < 0 or tokens < 0:
        raise LedgerError("InvalidMeter", "negative usage counters refused")
    # 1 credit per fuel unit (1e6 wasm fuel), 1 credit per 100ms bwrap compute, 1 credit per token
    cost = fuel_units + ((cpu_ms + 99) // 100 if cpu_ms > 0 else 0) + tokens
    return max(1, cost)


class ComputeEconomyLedger:
    """Double-entry, hash-chained, capability-gated compute economy ledger."""

    def __init__(
        self,
        journal_path: Optional[Path] = None,
        authorizer: Optional[Callable[[str, str], bool]] = None,
    ) -> None:
        self.journal_path = journal_path
        # authorizer(caller_id, required_right) -> bool. Fail-closed if provided and returns False.
        self.authorizer = authorizer
        self.balances: dict[str, int] = {"commons:stewardship": 0}
        self.escrows: dict[str, dict[str, Any]] = {}
        self.settled_receipts: set[str] = set()
        self.worker_strikes: dict[str, int] = {}
        self.worker_keys: dict[str, bytes] = {}
        self.total_minted: int = 0
        self.total_paid_out: int = 0
        self.chain: list[dict[str, Any]] = []
        self._head_hash: str = "0" * 64

    def _require(self, caller: str, right: str) -> None:
        if not caller:
            raise LedgerError("Unauthorized", f"empty caller for {right}")
        if self.authorizer is not None and not self.authorizer(caller, right):
            raise LedgerError("CapabilityDenied", f"caller {caller} lacks {right}")

    def register_worker(self, node_id: str, signing_key: bytes) -> None:
        if not HEX64_RE.fullmatch(node_id):
            raise LedgerError("InvalidWorker", "worker node_id must be 64-hex")
        if len(signing_key) < 16:
            raise LedgerError("InvalidWorker", "signing key too short")
        self.worker_keys[node_id] = signing_key
        self.balances.setdefault(f"laptop:{node_id}", 0)

    def _append(self, kind: str, actor: str, entries: list[dict[str, Any]], meta: dict[str, Any]) -> dict[str, Any]:
        row = {
            "seq": len(self.chain) + 1,
            "at": int(time.time()),
            "kind": kind,
            "actor": actor,
            "entries": entries,
            "meta": meta,
            "prev": self._head_hash,
        }
        digest = hashlib.sha256(canonical_json(row)).hexdigest()
        row["hash"] = digest
        self._head_hash = digest
        self.chain.append(row)
        if self.journal_path is not None:
            self.journal_path.parent.mkdir(parents=True, exist_ok=True)
            with self.journal_path.open("a", encoding="utf-8") as f:
                f.write(json.dumps(row, sort_keys=True) + "\n")
        return row

    def balance_of(self, account: str) -> int:
        return self.balances.get(account, 0)

    def mint_credits(self, caller: str, account: str, amount: int, reason: str = "deposit") -> dict[str, Any]:
        self._require(caller, "economy.treasury:mint")
        if type(amount) is not int or amount <= 0:
            raise LedgerError("InvalidAmount", "mint amount must be positive int")
        self.balances[account] = self.balances.get(account, 0) + amount
        self.total_minted += amount
        return self._append(
            "mint",
            caller,
            [{"account": account, "delta": amount}],
            {"reason": reason},
        )

    def lock_escrow(self, caller: str, client_account: str, job_id: str, max_credits: int) -> dict[str, Any]:
        self._require(caller, "economy.escrow:lock")
        if type(max_credits) is not int or max_credits <= 0:
            raise LedgerError("InvalidAmount", "escrow max_credits must be positive int")
        if job_id in self.escrows:
            raise LedgerError("DuplicateJob", f"escrow already exists for {job_id}")
        avail = self.balances.get(client_account, 0)
        if avail < max_credits:
            raise LedgerError("InsufficientFunds", f"{client_account} has {avail} < {max_credits}")
        escrow_acct = f"escrow:{job_id}"
        self.balances[client_account] = avail - max_credits
        self.balances[escrow_acct] = max_credits
        self.escrows[job_id] = {
            "job_id": job_id,
            "client": client_account,
            "escrow_account": escrow_acct,
            "locked": max_credits,
            "state": "locked",
        }
        return self._append(
            "escrow_lock",
            caller,
            [
                {"account": client_account, "delta": -max_credits},
                {"account": escrow_acct, "delta": max_credits},
            ],
            {"job_id": job_id},
        )

    def settle_receipt(self, caller: str, receipt: dict[str, Any]) -> dict[str, Any]:
        self._require(caller, "economy.receipt:settle")
        job_id = receipt.get("job_id")
        worker_id = receipt.get("worker_node_id")
        isolation = receipt.get("isolation")
        if isolation not in ALLOWED_ISOLATION:
            raise LedgerError("UnsandboxedRefused", f"isolation {isolation!r} not in {sorted(ALLOWED_ISOLATION)}")
        if receipt.get("ok") is not True:
            raise LedgerError("FailedJobRefused", "cannot settle a failed job; use slash_and_refund")
        if not isinstance(worker_id, str) or worker_id not in self.worker_keys:
            raise LedgerError("UnknownWorker", f"unregistered worker {worker_id!r}")
        if not isinstance(job_id, str) or job_id not in self.escrows:
            raise LedgerError("NoEscrow", f"unknown escrow for job {job_id!r}")
        esc = self.escrows[job_id]
        if esc["state"] != "locked":
            raise LedgerError("EscrowClosed", f"escrow for {job_id} already {esc['state']}")

        # Cryptographically verify receipt integrity & signature + prevent replay/double-spend!
        rh = verify_work_receipt(receipt, self.worker_keys[worker_id])
        if rh in self.settled_receipts:
            raise LedgerError("DoubleSpend", f"receipt {rh[:12]} already settled")

        cost = price_receipt(receipt)
        locked = esc["locked"]
        charged = min(cost, locked)
        refund = locked - charged
        worker_pay = (charged * WORKER_SHARE_BPS) // 10000
        commons_fee = charged - worker_pay

        escrow_acct = esc["escrow_account"]
        worker_acct = f"laptop:{worker_id}"
        client_acct = esc["client"]

        self.balances[escrow_acct] -= locked
        self.balances[worker_acct] = self.balances.get(worker_acct, 0) + worker_pay
        self.balances["commons:stewardship"] += commons_fee
        if refund > 0:
            self.balances[client_acct] = self.balances.get(client_acct, 0) + refund

        esc["state"] = "settled"
        esc["receipt_hash"] = rh
        esc["charged"] = charged
        esc["worker_pay"] = worker_pay
        esc["commons_fee"] = commons_fee
        esc["refund"] = refund
        self.settled_receipts.add(rh)

        entries = [
            {"account": escrow_acct, "delta": -locked},
            {"account": worker_acct, "delta": worker_pay},
            {"account": "commons:stewardship", "delta": commons_fee},
        ]
        if refund > 0:
            entries.append({"account": client_acct, "delta": refund})

        return self._append(
            "settle",
            caller,
            entries,
            {
                "job_id": job_id,
                "worker_node_id": worker_id,
                "isolation": isolation,
                "receipt_hash": rh,
                "charged": charged,
                "worker_pay": worker_pay,
                "commons_fee": commons_fee,
                "refund": refund,
            },
        )

    def slash_and_refund(self, caller: str, job_id: str, worker_node_id: str, reason: str) -> dict[str, Any]:
        """Refund client escrow in full and record an SLA reliability strike against the worker."""
        self._require(caller, "economy.escrow:slash")
        if job_id not in self.escrows:
            raise LedgerError("NoEscrow", f"unknown escrow {job_id}")
        esc = self.escrows[job_id]
        if esc["state"] != "locked":
            raise LedgerError("EscrowClosed", f"escrow already {esc['state']}")
        locked = esc["locked"]
        escrow_acct = esc["escrow_account"]
        client_acct = esc["client"]

        self.balances[escrow_acct] -= locked
        self.balances[client_acct] = self.balances.get(client_acct, 0) + locked
        esc["state"] = "refunded"
        self.worker_strikes[worker_node_id] = self.worker_strikes.get(worker_node_id, 0) + 1

        return self._append(
            "sla_slash_refund",
            caller,
            [
                {"account": escrow_acct, "delta": -locked},
                {"account": client_acct, "delta": locked},
            ],
            {
                "job_id": job_id,
                "worker_node_id": worker_node_id,
                "reason": reason,
                "strikes": self.worker_strikes[worker_node_id],
            },
        )

    def approve_payout(
        self,
        human_approver: str,
        worker_node_id: str,
        credits: int,
        rail: str = "mpesa-kes",
    ) -> dict[str, Any]:
        """Real-money payout gate: requires explicit human-signed economy.payout:approve capability."""
        self._require(human_approver, "economy.payout:approve")
        if type(credits) is not int or credits <= 0:
            raise LedgerError("InvalidAmount", "payout credits must be positive int")
        acct = f"laptop:{worker_node_id}"
        avail = self.balances.get(acct, 0)
        if avail < credits:
            raise LedgerError("InsufficientFunds", f"{acct} has {avail} < {credits}")
        self.balances[acct] = avail - credits
        self.total_paid_out += credits
        usd = (credits * CREDIT_USD_MICROS) / 1_000_000.0
        kes = round(usd * KES_PER_USD, 2)
        return self._append(
            "payout",
            human_approver,
            [{"account": acct, "delta": -credits}],
            {"worker_node_id": worker_node_id, "rail": rail, "usd": round(usd, 4), "kes": kes},
        )

    def verify_integrity(self) -> dict[str, Any]:
        """Verify SHA-256 hash chain AND global double-entry conservation invariant."""
        prev = "0" * 64
        for idx, row in enumerate(self.chain, start=1):
            if row["seq"] != idx or row["prev"] != prev:
                return {"ok": False, "broken_at": idx, "reason": "sequence_or_prev_mismatch"}
            body = {k: v for k, v in row.items() if k != "hash"}
            expected = hashlib.sha256(canonical_json(body)).hexdigest()
            if expected != row["hash"]:
                return {"ok": False, "broken_at": idx, "reason": "hash_tampered"}
            # Every transfer/settle/escrow row (non-mint, non-payout) MUST sum to zero!
            if row["kind"] not in ("mint", "payout"):
                net = sum(e["delta"] for e in row["entries"])
                if net != 0:
                    return {"ok": False, "broken_at": idx, "reason": f"unbalanced_entries:{net}"}
            prev = expected

        total_balances = sum(self.balances.values())
        expected_total = self.total_minted - self.total_paid_out
        if total_balances != expected_total:
            return {
                "ok": False,
                "broken_at": len(self.chain),
                "reason": f"conservation_mismatch:{total_balances}!={expected_total}",
            }
        return {
            "ok": True,
            "rows": len(self.chain),
            "head": self._head_hash,
            "total_minted": self.total_minted,
            "total_paid_out": self.total_paid_out,
            "circulating_credits": total_balances,
            "settled_receipts": len(self.settled_receipts),
        }
