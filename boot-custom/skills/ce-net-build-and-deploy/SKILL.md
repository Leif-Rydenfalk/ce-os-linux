---
name: ce-net-build-and-deploy
description: Canonical ce-os build, host, and TLS-verify workflow using ce-deploy -> https://<slug>.ce-net.com and ce://site/<slug> (ZERO raw-IP/raw-port links).
---

# ce-net Build & Deploy Skill (Valid HTTPS Wildcard TLS + Canonical Capability URIs)

## Mandatory Hosting & TLS Rule (Zero Raw-IP / Raw-Port Links)
- **NEVER** host websites on raw HTTP ports (`python3 -m http.server`, `http://<ip>:<port>`) or emit `ce://web/<ip-or-host>:<port>/` (e.g., `ce://web/192.168.88.10:19714/`, `ce://web/localhost:3000/`). Raw ports cause `error performing TLS handshake` and are **hard-refused** by `ce-resolve` and `ce-browser`.
- **ALWAYS** deploy static sites and web apps with `ce-deploy`, which publishes to:
  - Public HTTPS with valid Cloudflare TLS: **`https://<slug>.ce-net.com/`**
  - Local/mesh capability URI: **`ce://site/<slug>`**
- Other canonical capability URIs:
  - Fleet Devices: `ce://devices`
  - Personal Cloud: `ce://cloud/personal`
  - Rust Build Farm: `ce://build/rust-farm`
  - Fast Rust Browser: `ce://browser/rust`
  - Waydroid Android: `ce://android/waydroid`
  - Ops Dashboard / Marketplace / Kindly Chat / Comms: `ce://ops`, `ce://market`, `ce://chat`, `ce://comms/hub`

## 1-Command Deploy & Mandatory TLS Verification Loop
1. Write a self-contained site into a folder containing `index.html` (inline CSS/JS, no external CDN dependencies).
2. Deploy to **`https://<slug>.ce-net.com/`** AND **`ce://site/<slug>`**:
   ```bash
   ce-deploy ./my-app --name my-app --comms
   # Add --replicas 2 for LAN sibling laptops, --bluetooth for nearby Bluetooth peers:
   ce-deploy ./my-app --name my-app --replicas 2 --bluetooth
   ```
3. **Verify BEFORE declaring done (mandatory):**
   ```bash
   # 1. Valid trusted TLS + HTTP 200 + non-empty HTML:
   curl -fsSI https://my-app.ce-net.com/
   curl -fsSL https://my-app.ce-net.com/ | head -n 20
   # 2. Capability resolution:
   ce-resolve ce://site/my-app
   ce-net-browser --resolve-only ce://site/my-app
   ```
4. Confirm visual/HTML render (valid `<title>`, visible body, zero 404/502/blank page) and open via:
   ```bash
   ce-browser ce://site/my-app
   ```
   Report BOTH **`https://my-app.ce-net.com/`** and **`ce://site/my-app`** to the user.

## Identity Separation (Kindly vs Leif)
- **Kindly** = AI & Foreman assistant helping users build, deploy, and discover open-source projects on `ce-net`.
- **Leif** = Human owner & founder. Never impersonate Leif in chat, commits, or deployed apps.
