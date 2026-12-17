# `ce-os` Native Windows 10/11 App & 1-Command Mesh Joiner

Join any existing Windows 10/11 laptop or desktop to **ce-net** without wiping Windows, without Administrator rights, and without pre-installing Python or OpenSSL.

## 1-Command Windows Joiner

Run in Windows PowerShell:

```powershell
irm https://ce-net.com/win | iex
```

Or plug in a **`CEPAYLOAD` USB-C stick** and double-click **`CE-Net-Setup.exe`**.

What happens automatically:
1. Refuses symlinks / reparse points on every ancestor and destination path.
2. Verifies SHA-256 checksums from `SHA256SUMS` (fail-closed on mismatch).
3. Generates an RFC 8410 Ed25519 keypair (`~/.ce-net/identity/{node.key,node.pub,node-id}`) in pure Rust (`ed25519-dalek`) and restricts permissions strictly to the current user SID via `icacls`.
4. Registers the machine in `ce://devices` (`~/.ce-net/devices/self.json` + signed Ed25519 proof-of-possession sync; queues cleanly offline for village USB installs).
5. Installs `ce-os-windows.exe` + `ce-net-setup.exe` into `%LOCALAPPDATA%\ce-os\bin`, registers the `ce://` protocol handler in `HKCU\Software\Classes\ce`, creates Start Menu / Desktop shortcuts, and launches `ce-os-windows.exe`.

## Native Rust Windows Desktop App (`ce-os-windows.exe`)

Cross-compiled to PE32+ `x86_64-pc-windows-gnu` with embedded Win10/11 PerMonitorV2 DPI manifest and Win32 subsystem (`windows_subsystem = "windows"`):

- **Win11 Fluent Light-Theme + ce-net Digital Twin** (Light default + instant Dark toggle synced to Win11 DWM `DwmSetWindowAttribute` + `theme.json`).
- **Always-On Bottom-Right System Tray (`Shell_NotifyIconW`) + Corner Island**: live `KES/hr` & `USD/hr` earnings from durable ledger, smooth live compute throttle slider (`100% / 75% / 50% / 25% / Pause`), dedicated **1-Click Stop**, and instant **Quick Search**.
- **5 Built-In Tabs**:
  1. **Ops** — Fleet telemetry (Win32 `GlobalMemoryStatusEx`, `GetSystemTimes`, `GetSystemPowerStatus`), verified KES/USD earnings, and safe isolated compute controls.
  2. **AI** — 1-click **OpenClaw** onboarding + 3-tier zero-fail router (**Local** Ollama/Qwen4 -> **Mesh** `ce://llm/auto` -> **Cloud API**) + live **M-Pesa QR & STK Push** top-up via `pay.mpesa` (pure-Rust ISO 18004 QR renderer on `iced` canvas).
  3. **Comms** — **Kindly** Markdown thread renderer + clickable Action Buttons + zero-token Ed25519 `ce://comms/send`.
  4. **Mesh** — `ce://devices` registration card + live LAN UDP multicast (`239.255.77.77:5359`) & Windows Bluetooth peer discovery.
  5. **App Store** — 1-click open-source Windows apps installed cleanly via `winget` (**LibreOffice, GIMP, Inkscape, Krita, qBittorrent, VLC, VSCodium**) with strict package-ID allowlist validation.
- **Safe Isolated Compute Sharing on Windows**:
  - **Native Windows Job Objects** (`CreateJobObjectW` + `SetInformationJobObject` hard CPU rate cap, hard RAM cap, UI/clipboard restrictions, `TerminateJobObject` on 1-click Stop).
  - **Docker Desktop** (`--network=none` default-deny egress, `--cpus`, `--memory`, `--read-only`, `--cap-drop=ALL`, `--security-opt=no-new-privileges:true`).
  - **WSL2 Sandbox** (bounded `.wslconfig` CPU/RAM caps + `wsl --terminate ce-net-worker` on Stop).

## Build & Test (from Linux / `ops-1`)

```bash
# Run unit tests
cargo test

# Cross-compile verified PE32+ x86_64 Windows binaries
./scripts/build-windows.sh

# Stage a CEPAYLOAD USB-C bundle
./scripts/stage-cepayload-win.sh /path/to/CEPAYLOAD
```
