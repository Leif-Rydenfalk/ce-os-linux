# `economy.ledger` (.cell Reference Service) — Defab Compute Economy & Settlement

Runnable, fail-closed, capability-gated double-entry compute economy ledger for the 50-laptop CE-OS datacenter.

> **Transport note (honest architecture):** This directory ships a runnable Python reference service (`server.py`, HTTP/JSON-RPC on `127.0.0.1` gated by real `ce-iam` Ed25519 capability tokens + bound `ce-pop-v1` Proof-of-Possession) ready to be swapped behind a compiled Rust `ce-wire` cell under the same typed ops in `dna.json`.

## Core Invariants (All Enforced Fail-Closed)
1. **Fail-Closed Capability Auth:** Default authorizer is `deny-all` (never ambient allow). Production callers authenticate every op via `CeIamAuthorizer` (`ce-iam verify --json` requiring `authorized === true` + bound `ce-pop-v1` + full-chain cryptographic revocation).
2. **Real Ed25519 Receipts + Independent Host Attestation:** Work receipts require TWO distinct Ed25519 signatures bound directly to `ce-iam` node IDs:
   - `worker_sig` signed by `worker_node_id` (worker claim)
   - `attester_sig` signed by a registered trusted host/runtime `attester_node_id != worker_node_id` (independent isolation & metering attestation). Self-attested or unsandboxed receipts are refused.
3. **Zero Double-Spend:** Each canonical `receipt_hash` settles at most once (persisted across restarts).
4. **Durable Hash-Chained Journal + Locking:** Every mutation runs under `threading.RLock` + `fcntl.flock` with `fsync` to `ledger.jsonl` and replays/verifies the full hash chain on startup.
5. **Double-Entry Conservation:** `sum(all_accounts) == total_minted - total_paid_out` at every sequence number.
6. **Human Sign-Off on Real-Money Payouts:** Fiat/M-Pesa/Stripe disbursements require explicit `economy.payout:approve` capability.
