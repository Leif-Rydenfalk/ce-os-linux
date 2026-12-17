# Super-App Fulfillment & Wallet/Escrow Cells

Single cohesive pure-Rust daemon (`ce-fulfill`) serving and registering all 4 real fulfillment capabilities plus the Alipay/M-Pesa wallet & escrow engine in `/run/ce-os/cell-registry/`:

- `fulfill.food@1` (`ce://fulfill/food`) — Meituan-style food & grocery delivery orders
- `fulfill.ride@1` (`ce://fulfill/ride`) — Taxi, Boda-Boda, and courier ride dispatch
- `fulfill.shop@1` (`ce://fulfill/shop`) — Taobao-style local merchant marketplace & cart orders
- `human.fulfill@1` (`ce://human/fulfill`) — Universal ce-net human capability bridge: whenever an AI or app needs a real-world human step, it submits a tracked fulfillment request that locks escrow (optional), emails Leif (`leif@rydenfalk.com`) + matching regional operators via `mail.server.local@1`, notifies Kindly, and can spawn a claimable physical job on `jobs.local@1`.
- `wallet.superapp@1` (`ce://wallet/superapp`) — Integer-cent SHA-256 hash-chained wallet + escrow ledger with M-Pesa confirmation code deduplication, delivery-confirmed escrow release, cancellation refund, and cashout queue.
