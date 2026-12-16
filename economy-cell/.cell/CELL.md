# `economy.ledger` (.cell) — Defab Compute Economy & Settlement Cell

Capability-gated, double-entry compute economy ledger for the 50-laptop CE-OS datacenter.

## Core Invariants
1. **Capability-Gated Ops:** Every mutation requires a verified `ce-iam` capability for its exact op (`economy.escrow:lock`, `economy.receipt:settle`, `economy.payout:approve`). No ambient authority.
2. **Isolation-Proof Required for Settlement:** Work receipts MUST carry verified isolation (`sandbox == "bwrap+scope"` or CES-4 `class in {"W", "I2", "I3"}`) and a valid cryptographic signature. Unsandboxed or tampered receipts are refused fail-closed.
3. **Zero Double-Spend:** Each canonical `receipt_hash` may settle at most once.
4. **Conservation (Double-Entry):** `sum(all_accounts) == total_minted - total_settled_payouts` at every sequence number.
5. **Human Sign-Off on Real-Money Payouts:** Fiat/M-Pesa/Stripe disbursements require an explicit `economy.payout:approve` capability from an authorized human approver key.
6. **Tamper-Evident Hash Chain:** Every journal row links `prev -> sha256(canonical_row)`.
