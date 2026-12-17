---
name: ce-net-compute-fleet
description: Multi-laptop LAN cluster compute, Rust build farm, personal cloud, and peer artifact sync on ce-os.
---

# ce-net Compute Fleet Skill

- Discover sibling laptops: inspect `/run/ce-os/cluster-peers.json` or run `ce-resolve list`.
- Sync models/cells/skills over LAN (zero duplicate downloads): `ce-peer-sync discover` / `ce-peer-sync pull`.
- Distributed local Rust builds across laptops: `ce-cell-launch start build.rust-farm` (`ce://build/rust-farm`).
- Free Personal Cloud container on laptops: `ce-cell-launch start cloud.personal` (`ce://cloud/personal`).
- Respect `ce-thermald` thermal/battery limits on all laptops.
