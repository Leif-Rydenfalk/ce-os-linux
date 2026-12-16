"""Fail-closed, multi-instance-safe, Ed25519-signed `.cell` Compute Economy Ledger (w16).

Hardened against all w8 scrutiny defects (Items 3 & 4):
- Fail-closed authorization: `authorizer=None` denies EVERYTHING (zero ambient allow).
- `CeIamAuthorizer`: reloads `AppMeshBroker` revocations under `flock` on EVERY auth check AND
  enforces a durable, `flock`-locked `PopReplayCache` (TTL 600s > 300s `ce-pop-v1` max age)
  so replaying any signed POST raises `LedgerError("PopReplay")` -> HTTP 409.
- Real dual-Ed25519 receipts (`worker_sig` + independent host `attester_sig`, self-attestation
  refused) bound directly to `ce-iam` `node_id`s.
- Multi-instance concurrency & tamper/truncation resistance:
  - Every read/mutation runs under `RLock` + `fcntl.flock` and calls `_sync_from_journal_locked()`
    to replay any new rows written by other processes before validating/mutating (preventing
    two-instance double-spend and journal seq/prev forks).
  - Every journal row is Ed25519-signed by the ledger's persistent signing key (`ledger_node_id`,
    `ledger_sig`), and `<journal>.checkpoint.json` stores an Ed25519-signed `{seq, head}`
    checkpoint so BOTH truncation rollbacks AND forged-row appends fail closed!
"""

from __future__ import annotations

from contextlib import contextmanager
import fcntl
import hashlib
import hmac
import json
import math
import os
from pathlib import Path
import re
import sys
import threading
import time
from typing import Any, Callable, Iterator, Optional

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT / "app-mesh") not in sys.path:
    sys.path.insert(0, str(_ROOT / "app-mesh"))

from app_cap_mesh import (  # noqa: E402
    AppIdentity,
    AppMeshBroker,
    atomic_write_json,
    verify_ed25519_sig,
)

HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
ALLOWED_ISOLATION = frozenset({"W", "I2", "I3", "bwrap+scope"})
WORKER_SHARE_BPS = 8500
COMMONS_SHARE_BPS = 1500
CREDIT_USD_MICROS = 100   # 1 credit = $0.0001 (10,000 credits = $1.00)
KES_PER_USD = 129         # Indicative Nairobi KES/USD conversion for reporting

WORKER_DOMAIN = b"defab-work-receipt-v2:"
ATTESTER_DOMAIN = b"defab-isolation-attestation-v2:"
LEDGER_ROW_DOMAIN = b"defab-ledger-row-v2:"
LEDGER_CHECKPOINT_DOMAIN = b"defab-ledger-checkpoint-v2:"


class LedgerError(Exception):
    """Typed fail-closed ledger error."""

    def __init__(self, code: str, message: str) -> None:
        super().__init__(f"{code}: {message}")
        self.code = code
        self.message = message


def canonical_json(obj: Any) -> bytes:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), allow_nan=False).encode("utf-8")


def sign_work_receipt(receipt_body: dict[str, Any], worker: AppIdentity) -> dict[str, Any]:
    """Sign a work claim with the worker's real Ed25519 `ce-iam` identity key."""
    body = {
        k: v
        for k, v in receipt_body.items()
        if k not in ("receipt_hash", "worker_sig", "attester_node_id", "attester_sig")
    }
    if body.get("worker_node_id") != worker.node_id:
        raise LedgerError("WorkerMismatch", "receipt worker_node_id must match signing worker identity")
    raw = canonical_json(body)
    rh = hashlib.sha256(raw).hexdigest()
    worker_sig = worker.sign_ed25519(WORKER_DOMAIN + raw)
    return {**body, "receipt_hash": rh, "worker_sig": worker_sig}


def attest_work_receipt(receipt: dict[str, Any], attester: AppIdentity) -> dict[str, Any]:
    """Attach an independent host/runtime Ed25519 isolation & metering attestation."""
    if receipt.get("worker_node_id") == attester.node_id:
        raise LedgerError("SelfAttestationRefused", "worker cannot self-attest its own isolation")
    rh = receipt.get("receipt_hash")
    if not isinstance(rh, str) or not HEX64_RE.fullmatch(rh):
        raise LedgerError("InvalidReceipt", "missing receipt_hash before attestation")
    att_payload = canonical_json(
        {
            "receipt_hash": rh,
            "worker_node_id": receipt.get("worker_node_id"),
            "job_id": receipt.get("job_id"),
            "isolation": receipt.get("isolation"),
            "fuel_units": int(receipt.get("fuel_units", 0)),
            "cpu_ms": int(receipt.get("cpu_ms", 0)),
            "completion_tokens": int(receipt.get("completion_tokens", 0)),
            "ok": receipt.get("ok"),
            "attester_node_id": attester.node_id,
        }
    )
    attester_sig = attester.sign_ed25519(ATTESTER_DOMAIN + att_payload)
    return {**receipt, "attester_node_id": attester.node_id, "attester_sig": attester_sig}


def verify_attested_receipt(
    receipt: dict[str, Any],
    trusted_attesters: set[str],
    registered_workers: set[str],
) -> str:
    """Cryptographically verify BOTH worker Ed25519 signature AND independent host attestation."""
    if not isinstance(receipt, dict):
        raise LedgerError("InvalidReceipt", "receipt must be a JSON object")
    rh = receipt.get("receipt_hash")
    worker_id = receipt.get("worker_node_id")
    worker_sig = receipt.get("worker_sig")
    attester_id = receipt.get("attester_node_id")
    attester_sig = receipt.get("attester_sig")

    if not isinstance(rh, str) or not HEX64_RE.fullmatch(rh):
        raise LedgerError("InvalidReceipt", "missing or malformed receipt_hash")
    if not isinstance(worker_id, str) or worker_id not in registered_workers:
        raise LedgerError("UnknownWorker", f"unregistered worker {worker_id!r}")
    if not isinstance(attester_id, str) or attester_id not in trusted_attesters:
        raise LedgerError("UntrustedAttester", f"untrusted isolation attester {attester_id!r}")
    if attester_id == worker_id:
        raise LedgerError("SelfAttestationRefused", "worker cannot self-attest isolation")

    body = {
        k: v
        for k, v in receipt.items()
        if k not in ("receipt_hash", "worker_sig", "attester_node_id", "attester_sig")
    }
    raw = canonical_json(body)
    expected_rh = hashlib.sha256(raw).hexdigest()
    if not hmac.compare_digest(expected_rh, rh):
        raise LedgerError("TamperedReceipt", "receipt_hash mismatch")

    if not isinstance(worker_sig, str) or not verify_ed25519_sig(worker_id, WORKER_DOMAIN + raw, worker_sig):
        raise LedgerError("BadWorkerSignature", "worker Ed25519 signature invalid")

    att_payload = canonical_json(
        {
            "receipt_hash": rh,
            "worker_node_id": worker_id,
            "job_id": receipt.get("job_id"),
            "isolation": receipt.get("isolation"),
            "fuel_units": int(receipt.get("fuel_units", 0)),
            "cpu_ms": int(receipt.get("cpu_ms", 0)),
            "completion_tokens": int(receipt.get("completion_tokens", 0)),
            "ok": receipt.get("ok"),
            "attester_node_id": attester_id,
        }
    )
    if not isinstance(attester_sig, str) or not verify_ed25519_sig(
        attester_id, ATTESTER_DOMAIN + att_payload, attester_sig
    ):
        raise LedgerError("BadAttesterSignature", "host attester Ed25519 signature invalid")

    return rh


def price_receipt(receipt: dict[str, Any]) -> int:
    """Deterministic metered cost in credits (minimum 1 credit for verified completed work)."""
    fuel_units = int(receipt.get("fuel_units", 0))
    cpu_ms = int(receipt.get("cpu_ms", 0))
    tokens = int(receipt.get("completion_tokens", 0))
    if fuel_units < 0 or cpu_ms < 0 or tokens < 0:
        raise LedgerError("InvalidMeter", "negative usage counters refused")
    cost = fuel_units + ((cpu_ms + 99) // 100 if cpu_ms > 0 else 0) + tokens
    return max(1, cost)


class PopReplayCache:
    """Durable, `flock`-locked `ce-pop-v1` replay cache (TTL > 300s max PoP age)."""

    def __init__(self, cache_path: Optional[Path] = None, ttl_s: int = 600) -> None:
        self.cache_path = Path(cache_path) if cache_path is not None else None
        self.ttl_s = ttl_s
        self._lock = threading.RLock()
        self._lock_path = (
            self.cache_path.with_suffix(self.cache_path.suffix + ".lock")
            if self.cache_path is not None
            else None
        )
        self._seen: dict[str, float] = {}

    @contextmanager
    def _locked(self) -> Iterator[None]:
        with self._lock:
            if self._lock_path is not None:
                self._lock_path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
                with self._lock_path.open("a+") as lf:
                    fcntl.flock(lf.fileno(), fcntl.LOCK_EX)
                    try:
                        yield
                    finally:
                        fcntl.flock(lf.fileno(), fcntl.LOCK_UN)
            else:
                yield

    def check_and_consume(self, requester: str, pop: dict[str, str]) -> bool:
        """Atomically record canonical hex PoP key. Returns True if fresh, False if replayed."""
        if not isinstance(requester, str) or not isinstance(pop, dict):
            raise LedgerError("InvalidPop", "requester and pop must be valid")
        try:
            req_norm = bytes.fromhex(requester.strip()).hex()
            msg_norm = bytes.fromhex(str(pop.get("pop_msg", "")).strip()).hex()
            sig_norm = bytes.fromhex(str(pop.get("pop_sig", "")).strip()).hex()
        except ValueError as exc:
            raise LedgerError("InvalidPop", f"non-hex PoP field: {exc}") from exc
        if not req_norm or not msg_norm or not sig_norm:
            raise LedgerError("InvalidPop", "empty PoP field")
        key = hashlib.sha256(f"{req_norm}|{msg_norm}|{sig_norm}".encode("ascii")).hexdigest()
        now = time.time()
        with self._locked():
            if self.cache_path is not None and self.cache_path.is_file():
                try:
                    disk = json.loads(self.cache_path.read_text(encoding="utf-8"))
                except (OSError, ValueError) as exc:
                    raise LedgerError("CorruptedReplayCache", f"unreadable replay cache: {exc}") from exc
                if not isinstance(disk, dict):
                    raise LedgerError("CorruptedReplayCache", "replay cache must be a JSON object")
                parsed_seen: dict[str, float] = {}
                for k, v in disk.items():
                    if isinstance(v, bool) or not isinstance(v, (int, float)):
                        raise LedgerError(
                            "CorruptedReplayCache", f"invalid timestamp type in replay cache for {k!r}"
                        )
                    fv = float(v)
                    if not math.isfinite(fv) or fv < 0.0:
                        raise LedgerError(
                            "CorruptedReplayCache", f"non-finite or negative timestamp in replay cache for {k!r}"
                        )
                    parsed_seen[str(k)] = fv
                self._seen = parsed_seen
            cutoff = now - self.ttl_s
            self._seen = {k: ts for k, ts in self._seen.items() if ts >= cutoff}
            if key in self._seen:
                return False
            self._seen[key] = now
            if self.cache_path is not None:
                atomic_write_json(self.cache_path, self._seen)
            return True


class CeIamAuthorizer:
    """Real `ce-iam` capability + bound `ce-pop-v1` + live revocation + PoP replay cache."""

    def __init__(
        self,
        ledger_identity: AppIdentity,
        broker: Optional[AppMeshBroker] = None,
        replay_cache: Optional[PopReplayCache] = None,
        allow_offline_local_revocation: bool = False,
    ) -> None:
        self.ledger_identity = ledger_identity
        self.broker = broker
        self.replay_cache = replay_cache if replay_cache is not None else PopReplayCache()
        self.allow_offline_local_revocation = allow_offline_local_revocation

    def authorize_request(
        self,
        token: str,
        requester_node_id: str,
        action: str,
        pop: Optional[dict[str, str]],
        require_pop: bool = True,
    ) -> bool:
        if not token or not requester_node_id or (require_pop and pop is None):
            return False
        token_norm = token.strip().lower()
        req_norm = requester_node_id.strip().lower()
        pop_norm = None
        if pop is not None:
            try:
                pop_norm = {
                    **pop,
                    "pop_msg": bytes.fromhex(str(pop.get("pop_msg", "")).strip()).hex(),
                    "pop_sig": bytes.fromhex(str(pop.get("pop_sig", "")).strip()).hex(),
                }
            except ValueError:
                return False
        revoked = self.broker.current_revocations() if self.broker is not None else None
        res = self.ledger_identity.verify_grant(
            token=token_norm,
            requester_node_id=req_norm,
            action=action,
            on_node=self.ledger_identity.node_id,
            pop=pop_norm,
            revoked_entries=revoked,
            allow_offline_local_revocation=self.allow_offline_local_revocation,
        )
        if res.get("allowed") is not True:
            return False
        if require_pop and pop_norm is not None:
            if not self.replay_cache.check_and_consume(req_norm, pop_norm):
                raise LedgerError("PopReplay", "ce-pop-v1 proof already consumed")
        return True

    def __call__(self, caller: Any, right: str) -> bool:
        """Callable adapter: `caller` must be a dict `{requester, token, pop}`."""
        if not isinstance(caller, dict):
            return False
        return self.authorize_request(
            token=caller.get("token", ""),
            requester_node_id=caller.get("requester", ""),
            action=right,
            pop=caller.get("pop"),
            require_pop=True,
        )


def _deny_all(_caller: Any, _right: str) -> bool:
    return False


class ComputeEconomyLedger:
    """Fail-closed, multi-instance-safe, Ed25519-signed double-entry compute economy ledger."""

    def __init__(
        self,
        journal_path: Optional[Path] = None,
        authorizer: Optional[Callable[[Any, str], bool]] = None,
        ledger_identity: Optional[AppIdentity] = None,
    ) -> None:
        self.journal_path = Path(journal_path) if journal_path is not None else None
        self.authorizer: Callable[[Any, str], bool] = authorizer if authorizer is not None else _deny_all
        self._lock = threading.RLock()
        self._lock_path = (
            self.journal_path.with_suffix(self.journal_path.suffix + ".lock")
            if self.journal_path is not None
            else None
        )
        self._checkpoint_path = (
            self.journal_path.with_suffix(self.journal_path.suffix + ".checkpoint.json")
            if self.journal_path is not None
            else None
        )
        if ledger_identity is not None:
            self._signer: Optional[AppIdentity] = ledger_identity
        elif self.journal_path is not None:
            signer_dir = self.journal_path.parent / f".{self.journal_path.name}.signer"
            self._signer = AppIdentity("ledger-journal-signer", signer_dir)
        else:
            self._signer = None

        self.balances: dict[str, int] = {"commons:stewardship": 0}
        self.escrows: dict[str, dict[str, Any]] = {}
        self.settled_receipts: set[str] = set()
        self.worker_strikes: dict[str, int] = {}
        self.registered_workers: set[str] = set()
        self.trusted_attesters: set[str] = set()
        self.total_minted: int = 0
        self.total_paid_out: int = 0
        self.chain: list[dict[str, Any]] = []
        self._head_hash: str = "0" * 64
        if self.journal_path is not None:
            with self._locked():
                self._sync_from_journal_locked()

    @contextmanager
    def _locked(self) -> Iterator[None]:
        with self._lock:
            if self._lock_path is not None:
                self._lock_path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
                with self._lock_path.open("a+") as lf:
                    fcntl.flock(lf.fileno(), fcntl.LOCK_EX)
                    try:
                        yield
                    finally:
                        fcntl.flock(lf.fileno(), fcntl.LOCK_UN)
            else:
                yield

    def _actor_label(self, caller: Any) -> str:
        if isinstance(caller, dict):
            return str(caller.get("requester", "unknown"))
        return str(caller)

    def _require(self, caller: Any, right: str) -> str:
        if not caller:
            raise LedgerError("Unauthorized", f"empty caller for {right}")
        if not self.authorizer(caller, right):
            raise LedgerError("CapabilityDenied", f"caller {self._actor_label(caller)} lacks {right}")
        return self._actor_label(caller)

    def _verify_checkpoint_locked(self) -> Optional[dict[str, Any]]:
        if self._checkpoint_path is None or not self._checkpoint_path.is_file():
            return None
        try:
            cp = json.loads(self._checkpoint_path.read_text(encoding="utf-8"))
        except (OSError, ValueError) as exc:
            raise LedgerError("CorruptedCheckpoint", f"invalid checkpoint JSON: {exc}") from exc
        if not isinstance(cp, dict):
            raise LedgerError("CorruptedCheckpoint", "checkpoint must be an object")
        seq = cp.get("seq")
        head = cp.get("head")
        signer_id = cp.get("ledger_node_id")
        sig = cp.get("checkpoint_sig")
        if self._signer is not None and signer_id != self._signer.node_id:
            raise LedgerError("BadCheckpointSignature", "checkpoint signer mismatch")
        if type(seq) is not int or seq < 0 or not isinstance(head, str) or not HEX64_RE.fullmatch(head):
            raise LedgerError("CorruptedCheckpoint", "malformed checkpoint seq/head")
        payload = canonical_json({"seq": seq, "head": head, "ledger_node_id": signer_id})
        if not isinstance(sig, str) or not verify_ed25519_sig(signer_id, LEDGER_CHECKPOINT_DOMAIN + payload, sig):
            raise LedgerError("BadCheckpointSignature", "Ed25519 checkpoint signature invalid")
        return cp

    def _write_checkpoint_locked(self) -> None:
        if self._checkpoint_path is None or self._signer is None:
            return
        body = {
            "seq": len(self.chain),
            "head": self._head_hash,
            "ledger_node_id": self._signer.node_id,
        }
        sig = self._signer.sign_ed25519(LEDGER_CHECKPOINT_DOMAIN + canonical_json(body))
        atomic_write_json(self._checkpoint_path, {**body, "checkpoint_sig": sig})

    def _verify_row_hash_and_sig(self, row: Any, expected_seq: int, expected_prev: str) -> str:
        if not isinstance(row, dict):
            raise LedgerError("CorruptedJournal", f"row at seq {expected_seq} must be a JSON object")
        if row.get("seq") != expected_seq or row.get("prev") != expected_prev:
            raise LedgerError("CorruptedJournal", f"sequence/prev mismatch at seq {expected_seq}")
        kind = row.get("kind")
        entries = row.get("entries")
        meta = row.get("meta")
        if not isinstance(kind, str) or not isinstance(entries, list) or not isinstance(meta, dict):
            raise LedgerError("CorruptedJournal", f"malformed row structure at seq {expected_seq}")
        for entry in entries:
            if (
                not isinstance(entry, dict)
                or not isinstance(entry.get("account"), str)
                or isinstance(entry.get("delta"), bool)
                or type(entry.get("delta")) is not int
            ):
                raise LedgerError("CorruptedJournal", f"malformed entry in row at seq {expected_seq}")
        body = {k: v for k, v in row.items() if k not in ("hash", "ledger_node_id", "ledger_sig")}
        try:
            expected_hash = hashlib.sha256(canonical_json(body)).hexdigest()
        except (TypeError, ValueError) as exc:
            raise LedgerError("CorruptedJournal", f"non-canonical row at seq {expected_seq}: {exc}") from exc
        if expected_hash != row.get("hash"):
            raise LedgerError("CorruptedJournal", f"hash mismatch at seq {expected_seq}")
        if self._signer is not None:
            row_signer = row.get("ledger_node_id")
            row_sig = row.get("ledger_sig")
            if row_signer != self._signer.node_id:
                raise LedgerError("BadRowSignature", f"row signer mismatch at seq {expected_seq}")
            if not isinstance(row_sig, str) or not verify_ed25519_sig(
                row_signer, LEDGER_ROW_DOMAIN + expected_hash.encode("ascii"), row_sig
            ):
                raise LedgerError("BadRowSignature", f"invalid Ed25519 row signature at seq {expected_seq}")
        if kind not in ("mint", "payout", "register_worker", "register_attester"):
            if sum(e["delta"] for e in entries) != 0:
                raise LedgerError("CorruptedJournal", f"unbalanced entries at seq {expected_seq}")
        return expected_hash

    def _apply_row_to_dicts(
        self,
        row: dict[str, Any],
        balances: dict[str, int],
        escrows: dict[str, dict[str, Any]],
        settled_receipts: set[str],
        worker_strikes: dict[str, int],
        registered_workers: set[str],
        trusted_attesters: set[str],
        totals: list[int],
    ) -> None:
        kind = row["kind"]
        entries = row["entries"]
        meta = row["meta"]
        for entry in entries:
            acct = entry["account"]
            delta = entry["delta"]
            balances[acct] = balances.get(acct, 0) + delta
        if kind == "register_worker":
            nid = meta["worker_node_id"]
            registered_workers.add(nid)
            balances.setdefault(f"laptop:{nid}", 0)
        elif kind == "register_attester":
            trusted_attesters.add(meta["attester_node_id"])
        elif kind == "mint":
            totals[0] += sum(e["delta"] for e in entries)
        elif kind == "escrow_lock":
            job_id = meta["job_id"]
            escrows[job_id] = {
                "job_id": job_id,
                "client": meta["client"],
                "escrow_account": f"escrow:{job_id}",
                "locked": meta["locked"],
                "state": "locked",
            }
        elif kind == "settle":
            job_id = meta["job_id"]
            rh = meta["receipt_hash"]
            esc = escrows[job_id]
            esc["state"] = "settled"
            esc["receipt_hash"] = rh
            esc["charged"] = meta["charged"]
            esc["worker_pay"] = meta["worker_pay"]
            esc["commons_fee"] = meta["commons_fee"]
            esc["refund"] = meta["refund"]
            settled_receipts.add(rh)
        elif kind == "sla_slash_refund":
            job_id = meta["job_id"]
            escrows[job_id]["state"] = "refunded"
            w = meta["worker_node_id"]
            worker_strikes[w] = worker_strikes.get(w, 0) + 1
        elif kind == "payout":
            totals[1] += sum(-e["delta"] for e in entries)
        else:
            raise LedgerError("CorruptedJournal", f"unknown journal row kind {kind!r}")

    def _sync_from_journal_locked(self, full_disk_verify: bool = False) -> None:
        """Atomically stage & verify journal rows from disk under flock before updating memory."""
        if self.journal_path is None:
            return
        cp = self._verify_checkpoint_locked()
        if not self.journal_path.is_file():
            if cp is not None and cp["seq"] > 0:
                raise LedgerError("JournalTruncated", f"journal deleted while checkpoint expects seq {cp['seq']}")
            return
        lines = [ln for ln in self.journal_path.read_text(encoding="utf-8").splitlines() if ln.strip()]
        if len(lines) < len(self.chain):
            raise LedgerError("JournalTruncated", f"journal shrank on disk ({len(lines)} < {len(self.chain)})")
        if cp is not None:
            if len(lines) < cp["seq"]:
                raise LedgerError(
                    "JournalTruncated",
                    f"journal truncated to {len(lines)} rows; signed checkpoint requires seq {cp['seq']}",
                )
            if len(lines) > cp["seq"]:
                raise LedgerError(
                    "CorruptedJournal",
                    f"uncheckpointed/forged rows beyond signed checkpoint ({len(lines)} > {cp['seq']})",
                )
        elif len(lines) > 0 and self._signer is not None:
            raise LedgerError("CorruptedCheckpoint", "missing signed checkpoint for non-empty journal")

        if full_disk_verify:
            # Re-verify EVERY row from disk (detects in-place tampering of historical rows!)
            staged_balances: dict[str, int] = {"commons:stewardship": 0}
            staged_escrows: dict[str, dict[str, Any]] = {}
            staged_settled: set[str] = set()
            staged_strikes: dict[str, int] = {}
            staged_workers: set[str] = set()
            staged_attesters: set[str] = set()
            staged_totals = [0, 0]
            staged_chain: list[dict[str, Any]] = []
            prev = "0" * 64
            start_offset = 0
        else:
            if len(lines) == len(self.chain):
                if cp is not None and (len(self.chain) != cp["seq"] or self._head_hash != cp["head"]):
                    raise LedgerError("JournalTruncated", "journal head does not match signed checkpoint")
                return
            staged_balances = dict(self.balances)
            staged_escrows = {k: dict(v) for k, v in self.escrows.items()}
            staged_settled = set(self.settled_receipts)
            staged_strikes = dict(self.worker_strikes)
            staged_workers = set(self.registered_workers)
            staged_attesters = set(self.trusted_attesters)
            staged_totals = [self.total_minted, self.total_paid_out]
            staged_chain = list(self.chain)
            prev = self._head_hash
            start_offset = len(self.chain)

        for offset, line in enumerate(lines[start_offset:]):
            seq = start_offset + offset + 1
            try:
                row = json.loads(line)
            except ValueError as exc:
                raise LedgerError("CorruptedJournal", f"invalid JSON at seq {seq}: {exc}") from exc
            digest = self._verify_row_hash_and_sig(row, seq, prev)
            self._apply_row_to_dicts(
                row,
                staged_balances,
                staged_escrows,
                staged_settled,
                staged_strikes,
                staged_workers,
                staged_attesters,
                staged_totals,
            )
            staged_chain.append(row)
            prev = digest

        if cp is not None and (len(staged_chain) != cp["seq"] or prev != cp["head"]):
            raise LedgerError("JournalTruncated", "journal head does not match signed checkpoint")

        total_balances = sum(staged_balances.values())
        if total_balances != staged_totals[0] - staged_totals[1]:
            raise LedgerError("CorruptedJournal", "conservation invariant failed on sync")

        # Atomic commit to in-memory state ONLY after full verification succeeds!
        self.balances = staged_balances
        self.escrows = staged_escrows
        self.settled_receipts = staged_settled
        self.worker_strikes = staged_strikes
        self.registered_workers = staged_workers
        self.trusted_attesters = staged_attesters
        self.total_minted = staged_totals[0]
        self.total_paid_out = staged_totals[1]
        self.chain = staged_chain
        self._head_hash = prev

    def _append_locked(
        self, kind: str, actor: str, entries: list[dict[str, Any]], meta: dict[str, Any]
    ) -> dict[str, Any]:
        row: dict[str, Any] = {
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
        if self._signer is not None:
            row["ledger_node_id"] = self._signer.node_id
            row["ledger_sig"] = self._signer.sign_ed25519(LEDGER_ROW_DOMAIN + digest.encode("ascii"))
        if self.journal_path is not None:
            self.journal_path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
            with self.journal_path.open("a", encoding="utf-8") as f:
                f.write(json.dumps(row, sort_keys=True) + "\n")
                f.flush()
                os.fsync(f.fileno())
        self._head_hash = digest
        self.chain.append(row)
        self._write_checkpoint_locked()
        return row

    def balance_of(self, account: str) -> int:
        with self._locked():
            self._sync_from_journal_locked()
            return self.balances.get(account, 0)

    def register_worker(self, caller: Any, node_id: str) -> dict[str, Any]:
        actor = self._require(caller, "economy.admin:register")
        if not isinstance(node_id, str) or not HEX64_RE.fullmatch(node_id):
            raise LedgerError("InvalidWorker", "worker node_id must be 64-hex Ed25519 public key")
        with self._locked():
            self._sync_from_journal_locked()
            self.registered_workers.add(node_id)
            self.balances.setdefault(f"laptop:{node_id}", 0)
            return self._append_locked("register_worker", actor, [], {"worker_node_id": node_id})

    def register_attester(self, caller: Any, node_id: str) -> dict[str, Any]:
        actor = self._require(caller, "economy.admin:register")
        if not isinstance(node_id, str) or not HEX64_RE.fullmatch(node_id):
            raise LedgerError("InvalidAttester", "attester node_id must be 64-hex Ed25519 public key")
        with self._locked():
            self._sync_from_journal_locked()
            self.trusted_attesters.add(node_id)
            return self._append_locked("register_attester", actor, [], {"attester_node_id": node_id})

    def mint_credits(self, caller: Any, account: str, amount: int, reason: str = "deposit") -> dict[str, Any]:
        actor = self._require(caller, "economy.treasury:mint")
        if type(amount) is not int or amount <= 0:
            raise LedgerError("InvalidAmount", "mint amount must be positive int")
        with self._locked():
            self._sync_from_journal_locked()
            self.balances[account] = self.balances.get(account, 0) + amount
            self.total_minted += amount
            return self._append_locked("mint", actor, [{"account": account, "delta": amount}], {"reason": reason})

    def lock_escrow(self, caller: Any, client_account: str, job_id: str, max_credits: int) -> dict[str, Any]:
        actor = self._require(caller, "economy.escrow:lock")
        if type(max_credits) is not int or max_credits <= 0:
            raise LedgerError("InvalidAmount", "escrow max_credits must be positive int")
        with self._locked():
            self._sync_from_journal_locked()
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
            return self._append_locked(
                "escrow_lock",
                actor,
                [
                    {"account": client_account, "delta": -max_credits},
                    {"account": escrow_acct, "delta": max_credits},
                ],
                {"job_id": job_id, "client": client_account, "locked": max_credits},
            )

    def settle_receipt(self, caller: Any, receipt: dict[str, Any]) -> dict[str, Any]:
        actor = self._require(caller, "economy.receipt:settle")
        if not isinstance(receipt, dict):
            raise LedgerError("InvalidReceipt", "receipt must be a JSON object")
        job_id = receipt.get("job_id")
        worker_id = receipt.get("worker_node_id")
        isolation = receipt.get("isolation")
        if isolation not in ALLOWED_ISOLATION:
            raise LedgerError("UnsandboxedRefused", f"isolation {isolation!r} not in {sorted(ALLOWED_ISOLATION)}")
        if receipt.get("ok") is not True:
            raise LedgerError("FailedJobRefused", "cannot settle a failed job; use slash_and_refund")
        with self._locked():
            self._sync_from_journal_locked()
            if not isinstance(job_id, str) or job_id not in self.escrows:
                raise LedgerError("NoEscrow", f"unknown escrow for job {job_id!r}")
            esc = self.escrows[job_id]
            if esc["state"] != "locked":
                raise LedgerError("EscrowClosed", f"escrow for {job_id} already {esc['state']}")

            rh = verify_attested_receipt(receipt, self.trusted_attesters, self.registered_workers)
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

            return self._append_locked(
                "settle",
                actor,
                entries,
                {
                    "job_id": job_id,
                    "worker_node_id": worker_id,
                    "attester_node_id": receipt["attester_node_id"],
                    "isolation": isolation,
                    "receipt_hash": rh,
                    "charged": charged,
                    "worker_pay": worker_pay,
                    "commons_fee": commons_fee,
                    "refund": refund,
                },
            )

    def slash_and_refund(self, caller: Any, job_id: str, worker_node_id: str, reason: str) -> dict[str, Any]:
        actor = self._require(caller, "economy.escrow:slash")
        with self._locked():
            self._sync_from_journal_locked()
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

            return self._append_locked(
                "sla_slash_refund",
                actor,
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
        human_approver: Any,
        worker_node_id: str,
        credits: int,
        rail: str = "mpesa-kes",
    ) -> dict[str, Any]:
        actor = self._require(human_approver, "economy.payout:approve")
        if type(credits) is not int or credits <= 0:
            raise LedgerError("InvalidAmount", "payout credits must be positive int")
        with self._locked():
            self._sync_from_journal_locked()
            acct = f"laptop:{worker_node_id}"
            avail = self.balances.get(acct, 0)
            if avail < credits:
                raise LedgerError("InsufficientFunds", f"{acct} has {avail} < {credits}")
            self.balances[acct] = avail - credits
            self.total_paid_out += credits
            usd = (credits * CREDIT_USD_MICROS) / 1_000_000.0
            kes = round(usd * KES_PER_USD, 2)
            return self._append_locked(
                "payout",
                actor,
                [{"account": acct, "delta": -credits}],
                {"worker_node_id": worker_node_id, "rail": rail, "usd": round(usd, 4), "kes": kes},
            )

    def verify_integrity(self) -> dict[str, Any]:
        with self._locked():
            try:
                # Re-verify the FULL disk journal from row 1 to catch in-place historical tampering!
                self._sync_from_journal_locked(full_disk_verify=True)
            except LedgerError as exc:
                return {"ok": False, "broken_at": len(self.chain), "reason": f"{exc.code}:{exc.message}"}

            prev = "0" * 64
            for idx, row in enumerate(self.chain, start=1):
                try:
                    prev = self._verify_row_hash_and_sig(row, idx, prev)
                except LedgerError as exc:
                    return {"ok": False, "broken_at": idx, "reason": f"{exc.code}:{exc.message}"}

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
                "signed_journal": self._signer is not None,
                "total_minted": self.total_minted,
                "total_paid_out": self.total_paid_out,
                "circulating_credits": total_balances,
                "settled_receipts": len(self.settled_receipts),
            }
