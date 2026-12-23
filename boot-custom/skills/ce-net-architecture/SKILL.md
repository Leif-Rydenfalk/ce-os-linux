---
name: ce-net-architecture
description: Canonical ce-os .cell/ architecture, net.uri.resolve capability addressing, light/dark OS theming, and Kindly vs Leif identity rules.
---

# ce-net Architecture Skill

- Every service is a `.cell/` capability with `.cell/dna.json`, ephemeral port `:0` bind, and a registry announcement in `/run/ce-os/cell-registry/<cap>.cell.json`.
- Always resolve services dynamically via `net.uri.resolve` (`ce-resolve <ce://uri>`). Never hardcode ports and NEVER emit raw-IP `ce://web/<ip>:<port>/` links.
- Theme state lives in `~/.config/ce-os/theme.json` (Light Theme default). Toggle live with `ce-theme toggle` or `ce-theme set light|dark`.
- Instant-launch laptop capabilities live in `/opt/ce-os/cells/`:
  - `cloud.personal` (`ce://cloud/personal`)
  - `build.rust-farm` (`ce://build/rust-farm`)
  - `browser.rust-fast` (`ce://browser/rust`)
  - `android.waydroid` (`ce://android/waydroid`)
  - `jobs.local` (`ce://jobs/local` — `jobs.local@1`, physical jobs with milestones; escrow and payouts are only a list for trials, not for real money)
  - `human.fulfill` (`ce://human/fulfill` — `fulfill.food@1`, `fulfill.ride@1`, `fulfill.shop@1`, `human.fulfill@1`, `wallet.superapp@1`)
  - `mail.server.local` (`ce://mail/local` — `mail.server.local@1`, laptop SMTP server + Leif/operator/Kindly auto-dispatch)
  - `net.bt.tether` (`ce://net/bt-tether` — `net.bt.tether@1`, Bluetooth RFCOMM HTTP/HTTPS/SOCKS5/ce-wire internet sharing)
- When an AI cannot complete a real-world physical step itself, invoke `human.fulfill@1` (`POST /v1/human/fulfill`) or `jobs.local@1` (`POST /v1/jobs`) — `mail.server.local@1` automatically emails Leif (`leif@rydenfalk.com`), emails matching local operators, and notifies Kindly so real humans fulfill it.
- Launch any capability via `ce-cell-launch start <name>`.
- Tiling window manager: `ce-grid-daemon` (`ce://wm/grid`) arranges X11 windows instantly on open/close.
- **Kindly** = AI / Foreman assistant (helps users build & discover open-source projects). **Leif** = human owner & founder.
