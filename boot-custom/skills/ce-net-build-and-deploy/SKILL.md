---
name: ce-net-build-and-deploy
description: Canonical ce-os build, host, and open workflow using ce-deploy and net.uri.resolve (ZERO raw-IP ce://web/<ip>:<port>/ links).
---

# ce-net Build & Deploy Skill (Canonical Capability URIs Only)

## Mandatory URI Rule (Zero Raw-IP `ce://web/` Links)
- **NEVER** construct, emit, print, or open `ce://web/<raw-ip>:<port>/...` (e.g., `ce://web/192.168.88.10:8080/`, `ce://web/127.0.0.1:41234/`, `ce://web/localhost:3000/`). Raw-IP `ce://web/` links break across reboots, rotated ephemeral ports, and sibling laptops and are **hard-refused** by `net.uri.resolve` (`ce-resolve`) and `ce-browser`.
- **ALWAYS** host static sites and `.cell/` web apps with `ce-deploy` and address them via clean capability URIs:
  - Websites & apps: `ce://site/<slug>`
  - Personal Cloud: `ce://cloud/personal`
  - Rust Build Farm: `ce://build/rust-farm`
  - Fast Rust Browser: `ce://browser/rust`
  - Waydroid Android: `ce://android/waydroid`
  - Ops Dashboard / Marketplace / Kindly Chat / Comms: `ce://ops`, `ce://market`, `ce://chat`, `ce://comms/hub`

## 1-Command Deploy & Verify Loop
1. Write your site/app into a folder containing `index.html` (plus `.cell/dna.json` if custom service).
2. Deploy cleanly:
   ```bash
   ce-deploy ./my-app --name my-app --replicas 2
   ```
3. Verify resolution through `net.uri.resolve`:
   ```bash
   ce-resolve ce://site/my-app
   ce-net-browser --resolve-only ce://site/my-app
   ```
4. Open for the user using the clean capability URI ONLY:
   ```bash
   ce-browser ce://site/my-app
   ```

## Identity Separation (Kindly vs Leif)
- **Kindly** = AI & Foreman assistant helping users build, deploy, and discover open-source projects on `ce-net`.
- **Leif** = Human owner & founder. Never impersonate Leif in chat, commits, or deployed apps.
