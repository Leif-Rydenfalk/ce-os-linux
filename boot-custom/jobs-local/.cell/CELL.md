# jobs.local@1 (`ce://jobs/local`)

> **Not for real money yet (23 December 2026).** Balances and escrow here are entries in this program's own list. It does not move or hold money. Two faults must be fixed before anyone uses it for real jobs:
>
> 1. A deposit is accepted with any receipt reference of 6 or more letters or digits. Nobody checks that the money arrived; only a repeated reference is refused.
> 2. Releasing a milestone sends a mail that asks a person to pay out from the list. Together with fault 1, that person could pay real money for a balance that never existed.
>
> Until both are fixed: do not pay anyone from its payout list.

Pure-Rust physical jobs & real-world earning cell for Nairobi & global ce-net operations.

- Post & claim real physical jobs with ordered milestones.
- Integer-cent SHA-256 hash-chained escrow list (`escrow_wal.jsonl`) for trials; it refuses a repeated receipt code but does not check that the code is real; lock/release/refund change only this list, and 5-column `pay.mpesa`-compatible payout CSV export & receipt reconciliation.
- Every job post, claim, milestone proof submission, and payout release automatically dispatches to Leif (`leif@rydenfalk.com`), assigned regional operators, and Kindly via `mail.server.local@1`.
- Ephemeral `:0` bind announced in `/run/ce-os/cell-registry/jobs.local.cell.json`.
