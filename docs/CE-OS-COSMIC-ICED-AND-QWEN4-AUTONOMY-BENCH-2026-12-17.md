# CE-OS Desktop Overhaul: COSMIC + `iced` Native Rust OS & Qwen4 Bluetooth-Site Autonomy Benchmark

**Date:** 2026-12-17  
**Trigger:** Leif's direct architectural review of XFCE + `wmctrl` hacks, Chrome-hosted dashboards, low-FPS HTML Observatory app, and true AI autonomy testing.

---

## 1. Root Cause of Lag & Why We Are Replacing XFCE + `wmctrl` + HTML Wrappers
1. **Hardware GPU Starvation on Laptop 1:** `nouveau.modeset=0` + missing `nvidia-driver` forced Xorg onto CPU software `fbdev` at 4K (`3840×2160`), burning ~54% CPU just compositing desktop frames while WebKitGTK HTML apps (`ce-ops`, `ce-market-app`) ran at ~5–10 FPS.
   - **Fix:** Enable Debian `contrib non-free` + install `nvidia-driver` (unlocks 4 GB GTX 1650 Ti Mobile hardware OpenGL/Vulkan/CUDA on both ThinkPads).
2. **No More Hacky `wmctrl` Polling Scripts:** A 450ms polling script is NOT a real tiling window manager (no smooth drag-to-reorder, no fluid animations, no cohesive OS feel).
3. **No More "Observatory HTML App" (`ce-ops` with fake `QWEN4 / GAMES / MKT` tabs):** Those are real operating-system apps & capabilities, NOT tabs jammed into a sluggish HTML wrapper!
4. **No More Chrome Tabs for `http://127.0.0.1:7795/` on Mac:** The CE-Net Personal Mesh Digital Twin MUST be a **true native Rust GUI application** (macOS `.app` bundle + native Linux binary) styled in **Palantir Digital-Twin Light-Theme Default** with an OS-wide Light/Dark switcher.

---

## 2. Selected Production-Grade Open-Source Linux Stack (100% Rust Core)
| Layer | Chosen Real System | Why It Beats Hacks & Electron/XFCE |
|---|---|---|
| **Desktop & Dynamic Tiling Grid** | **System76 `COSMIC` Desktop** (`cosmic-comp` Smithay Wayland + `cosmic-panel` + `cosmic-launcher` App Library + `cosmic-settings`) via Debian 13 `cosmic-trixie` packages *(with **`niri`** scrollable Rust Wayland compositor as optional power-user layout)* | 100% pure Rust, GPU-accelerated, **built-in native auto-tiling grid with smooth drag-to-swap/reorder**, zero manual resizing needed, **dedicated App Library Launchpad on the dock**, zero desktop icons, **native Light/Dark OS theme switcher**, macOS-grade polish & fractional/physical scaling. |
| **Native Cross-Platform Rust UI Toolkit** | **`iced`** (`wgpu` GPU-accelerated — the exact toolkit COSMIC itself is built on!) | Single pure-Rust codebase compiles to **native 60–120 FPS macOS `.app` AND native COSMIC Linux apps** (zero Chrome, zero Electron, zero WebKitGTK!) for: **CE-Net Mesh Digital Twin**, **Kindly Messaging**, **Marketplace (Open-Source Priority + Account Voting/Ideas)**, **Qwen4 Studio**, **Trading Lab**, and **Settings**. |
| **Fast Rust Browser** | **`Verso` (Servo engine)** + **`Blitz`** (Dioxus pure-Rust HTML/CSS/Vello) | Native Rust web engine for `ce://site/*` capability apps & fast AI browsing. |

---

## 3. Verbatim Local-Qwen4 Autonomy Win/Lose Benchmark
- **Harness Stack (on Lenovo Laptop 1, ZERO hand-solving by cloud AIs):**
  1. Local `Qwen4-35B-A3B` (`llama-server :19653`)
  2. Local OpenRouter-compatible bridge (`ai.llm.openrouter-bridge :19777/api/v1`)
  3. **`opencode`** configured against `ce-net-mesh/ce-net/qwen4-35b-a3b` with **unrestricted terminal execution** (`permission: allow` / no sandbox restrictions so the agent can execute any system command needed)
  4. Wrapped in **`tmux`** → registered as an **`ai.agents`** session → accessible inside **Kindly** (`ce-chat`)
- **Exact Verbatim Test Prompt Sent Through Kindly (NO extra hints beyond core prompt):**
  > `build a set adn host it over ce-slca bluetooth and let the mac device leif access it and use it with an ice cce:// capbiltiy domain`
- **Strict Win Condition:** Local Qwen4 autonomously builds a website, hosts it over `ce-scale` Bluetooth, exposes a clean `ce://` capability domain, and Leif's MacBook actually loads & uses the site over Bluetooth + `ce://`.
- **Strict Lose / Recursive-Improve Condition:** Any failure logs the exact trace; engineers improve the underlying OS/tools/capabilities/core prompt (never solving the test task manually) and re-run the verbatim test until local Qwen4 wins end-to-end!
