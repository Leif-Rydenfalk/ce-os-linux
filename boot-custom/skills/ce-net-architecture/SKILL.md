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
- Launch any capability via `ce-cell-launch start <name>`.
- Tiling window manager: `ce-grid-daemon` (`ce://wm/grid`) arranges X11 windows instantly on open/close.
- **Kindly** = AI / Foreman assistant (helps users build & discover open-source projects). **Leif** = human owner & founder.
