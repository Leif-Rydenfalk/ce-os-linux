# Super-App Fulfillment & Wallet Cells

> **Not for real money yet (23 December 2026).** Wallet balances and escrow here are entries in this program's own list. It does not move or hold money. A deposit is accepted with any receipt reference of 6 or more letters or digits; nobody checks that the money arrived. Do not pay anyone from its cashout list.

Single cohesive pure-Rust daemon (`ce-fulfill`) serving and registering all 4 real fulfillment capabilities plus a wallet and escrow list for trials (no link to Alipay or M-Pesa) in `/run/ce-os/cell-registry/`:

- `fulfill.food@1` (`ce://fulfill/food`) — Meituan-style food & grocery delivery orders
- `fulfill.ride@1` (`ce://fulfill/ride`) — Taxi, Boda-Boda, and courier ride dispatch
- `fulfill.shop@1` (`ce://fulfill/shop`) — Taobao-style local merchant marketplace & cart orders
- `human.fulfill@1` (`ce://human/fulfill`) — Universal ce-net human capability bridge: whenever an AI or app needs a real-world human step, it submits a tracked fulfillment request that locks escrow (optional), emails Leif (`leif@rydenfalk.com`) + matching regional operators via `mail.server.local@1`, notifies Kindly, and can spawn a claimable physical job on `jobs.local@1`.
- `wallet.superapp@1` (`ce://wallet/superapp`) — Integer-cent SHA-256 hash-chained wallet + escrow list; it refuses a repeated receipt code but does not check that the code is real, delivery-confirmed escrow release, cancellation refund, and cashout queue.
