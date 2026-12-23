# jobs.local@1 (`ce://jobs/local`)

> **Not for real money yet (23 December 2026).** Wallet balances and escrow here are entries in this program's own list. It does not move or hold money. A deposit is accepted with any receipt reference of 6 or more letters or digits; nobody checks that the money arrived. Do not pay anyone from its payout list.

Pure-Rust physical jobs & real-world earning cell for Nairobi & global ce-net operations.

- Post & claim real physical jobs with ordered milestones.
- Integer-cent SHA-256 hash-chained escrow list (`escrow_wal.jsonl`) for trials; it refuses a repeated receipt code but does not check that the code is real; lock/release/refund change only this list, and 5-column `pay.mpesa`-compatible payout CSV export & receipt reconciliation.
- Every job post, claim, milestone proof submission, and payout release automatically dispatches to Leif (`leif@rydenfalk.com`), assigned regional operators, and Kindly via `mail.server.local@1`.
- Ephemeral `:0` bind announced in `/run/ce-os/cell-registry/jobs.local.cell.json`.
