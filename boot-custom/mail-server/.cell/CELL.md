# mail.server.local@1 (`ce://mail/local`)

Pure-Rust laptop local RFC 5321 SMTP server, durable Maildir + SHA-256 WAL spool, outbound SMTP relay/MX client, and automatic human/operator + Kindly dispatcher.

- Every order, physical job, or `human.fulfill@1` request invokes `POST /v1/dispatch` on `ce://mail/local`.
- Automatically dispatches real RFC 5322 email to Leif (`leif@rydenfalk.com`) and matching regional/category operators, and delivers a real inbox notification to Kindly (`/var/lib/ce-os/messages/inbox.jsonl` + local `ce-comms` if live).
- Zero hardcoded ports: binds ephemeral `:0` for both HTTP control/dispatch API and local SMTP receiver and announces itself in `/run/ce-os/cell-registry/mail.server.local.cell.json`.
- Offline-resilient: queues unsent outbound mail durably in `outbox/pending/` and retries automatically without ever faking delivery status.
