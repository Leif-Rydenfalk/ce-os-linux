# jobs.local@1 (`ce://jobs/local`)

Pure-Rust physical jobs & real-world earning cell for Nairobi & global ce-net operations.

- Post & claim real physical jobs with ordered milestones.
- Integer-cent SHA-256 hash-chained escrow WAL (`escrow_wal.jsonl`) with M-Pesa confirmation code deduplication, atomic escrow lock/release/refund, and 5-column `pay.mpesa`-compatible payout CSV export & receipt reconciliation.
- Every job post, claim, milestone proof submission, and payout release automatically dispatches to Leif (`leif@rydenfalk.com`), assigned regional operators, and Kindly via `mail.server.local@1`.
- Ephemeral `:0` bind announced in `/run/ce-os/cell-registry/jobs.local.cell.json`.
